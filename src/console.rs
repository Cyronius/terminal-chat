#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
pub use unix::*;

#[cfg(unix)]
mod unix {
    use anyhow::Result;
    use crossterm::terminal;
    use std::io::{IsTerminal, Read, Write};

    #[cfg(target_os = "linux")]
    fn process(id: u32) -> Option<(u32, String)> {
        let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
        // The name is in brackets and can have spaces and brackets itself.
        let (start, rest) = stat.rsplit_once(')')?;
        let name = start.split_once('(')?.1;
        Some((rest.split_whitespace().nth(1)?.parse().ok()?, name.to_string()))
    }

    #[cfg(not(target_os = "linux"))]
    fn process(id: u32) -> Option<(u32, String)> {
        let out = std::process::Command::new("ps").args(["-o", "ppid=,comm=", "-p", &id.to_string()]).output().ok()?;
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let (parent, name) = line.split_once(char::is_whitespace)?;
        Some((parent.parse().ok()?, name.trim().rsplit('/').next()?.trim_start_matches('-').to_string()))
    }

    // The programs that started this one, nearest first.
    pub fn parents() -> Vec<(u32, String)> {
        let mut found = vec![];
        let mut next = std::os::unix::process::parent_id();
        while let Some((parent, name)) = process(next).filter(|_| next > 0 && found.len() < 32) {
            found.push((next, name));
            next = parent;
        }
        found
    }

    pub fn is_running(id: u32) -> bool {
        // An error other than "no such process" means that it belongs to somebody else.
        unsafe { libc::kill(id as i32, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
    }

    pub fn same_terminal(shell: u32) -> bool {
        unsafe { libc::getsid(0) == shell as i32 }
    }

    pub fn delete_on_close(dir: &std::path::Path) {
        use signal_hook::consts::{SIGHUP, SIGTERM};
        let dir = dir.to_path_buf();
        let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGHUP, SIGTERM]) else { return };
        std::thread::spawn(move || {
            if signals.forever().next().is_some() {
                let _ = std::fs::remove_dir_all(&dir);
                let _ = terminal::disable_raw_mode();
                std::process::exit(1);
            }
        });
    }

    pub fn on_interrupt() {
        use signal_hook::consts::{SIGINT, SIGQUIT, SIGTSTP};
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            for s in [SIGINT, SIGQUIT, SIGTSTP] {
                let _ = unsafe { signal_hook::low_level::register(s, move || crate::ui::interrupted(s)) };
            }
        });
    }

    pub fn from_explorer() -> Option<String> {
        None
    }

    pub fn is_terminal() -> bool {
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    pub fn size() -> (u16, u16) {
        terminal::size().map_or((24, 80), |(cols, rows)| (rows, cols))
    }

    pub struct Raw;

    impl Raw {
        pub fn enter() -> Result<Raw> {
            terminal::enable_raw_mode()?;
            Ok(Raw)
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            let _ = terminal::disable_raw_mode();
        }
    }

    pub fn read_input() -> Option<Vec<u8>> {
        let mut buf = [0u8; 4096];
        let n = std::io::stdin().read(&mut buf).ok().filter(|n| *n > 0)?;
        Some(buf[..n].to_vec())
    }

    pub fn write(b: &[u8]) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(b).and_then(|_| out.flush());
    }
}

#[cfg(windows)]
mod windows {
    use anyhow::{bail, Result};
    use windows_sys::Win32::System::Console::*;

    fn input() -> *mut core::ffi::c_void {
        unsafe { GetStdHandle(STD_INPUT_HANDLE) }
    }

    fn output() -> *mut core::ffi::c_void {
        unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }
    }

    static SESSION: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

    unsafe extern "system" fn closing(event: u32) -> i32 {
        if matches!(event, CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT) {
            if let Some(d) = SESSION.get() {
                let _ = std::fs::remove_dir_all(d);
            }
        }
        0
    }

    // Each process with its parent and program name.
    fn processes() -> std::collections::HashMap<u32, (u32, String)> {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
        let mut all = std::collections::HashMap::new();
        unsafe {
            let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if list == INVALID_HANDLE_VALUE {
                return all;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(list, &mut e);
            while more != 0 {
                let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                all.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..end]).to_lowercase()));
                more = Process32NextW(list, &mut e);
            }
            CloseHandle(list);
        }
        all
    }

    // The programs that started this one, nearest first.
    pub fn parents() -> Vec<(u32, String)> {
        let all = processes();
        let mut found = vec![];
        let mut next = all.get(&std::process::id()).map(|p| p.0);
        // Windows uses process numbers again, so a chain can have a loop.
        while let Some((id, (parent, name))) = next.and_then(|id| all.get_key_value(&id)).filter(|_| found.len() < 32) {
            found.push((*id, name.clone()));
            next = Some(*parent);
        }
        found
    }

    pub fn is_running(id: u32) -> bool {
        let all = processes();
        // An empty list is an error, not an empty computer.
        all.is_empty() || all.contains_key(&id)
    }

    pub fn same_terminal(shell: u32) -> bool {
        let mut ids = [0u32; 256];
        let n = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) } as usize;
        ids[..n.min(ids.len())].contains(&shell)
    }

    pub fn delete_on_close(dir: &std::path::Path) {
        let _ = SESSION.set(dir.into());
        unsafe { SetConsoleCtrlHandler(Some(closing), 1) };
    }

    unsafe extern "system" fn interrupted(_: u32) -> i32 {
        crate::ui::interrupted();
        0
    }

    pub fn on_interrupt() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            SetConsoleCtrlHandler(Some(interrupted), 1);
        });
    }

    // The text after `a` in the address bar of Explorer, with its quotes, which normal arguments lose.
    pub fn from_explorer() -> Option<String> {
        if parents().first()?.1 != "explorer.exe" {
            return None;
        }
        let line = unsafe {
            let start = windows_sys::Win32::System::Environment::GetCommandLineW();
            let len = (0..).take_while(|i| *start.add(*i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(start, len))
        };
        let text = match line.strip_prefix('"') {
            Some(rest) => rest.split_once('"').map_or("", |x| x.1),
            None => line.split_once(char::is_whitespace).map_or("", |x| x.1),
        };
        Some(text.trim().into())
    }

    pub fn is_terminal() -> bool {
        let mut m = 0;
        unsafe { GetConsoleMode(input(), &mut m) != 0 && GetConsoleMode(output(), &mut m) != 0 }
    }

    pub fn size() -> (u16, u16) {
        unsafe {
            let mut i: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(output(), &mut i) == 0 {
                return (24, 80);
            }
            let w = i.srWindow;
            ((w.Bottom - w.Top + 1) as u16, (w.Right - w.Left + 1) as u16)
        }
    }

    pub struct Raw {
        modes: (u32, u32),
        pages: (u32, u32),
    }

    impl Raw {
        pub fn enter() -> Result<Raw> {
            unsafe {
                let mut modes = (0, 0);
                if GetConsoleMode(input(), &mut modes.0) == 0 || GetConsoleMode(output(), &mut modes.1) == 0 {
                    bail!("no console");
                }
                let raw = Raw { modes, pages: (GetConsoleCP(), GetConsoleOutputCP()) };
                SetConsoleCP(65001);
                SetConsoleOutputCP(65001);
                let out = modes.1
                    | ENABLE_PROCESSED_OUTPUT
                    | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                    | DISABLE_NEWLINE_AUTO_RETURN;
                if SetConsoleMode(input(), ENABLE_VIRTUAL_TERMINAL_INPUT) == 0 || SetConsoleMode(output(), out) == 0 {
                    bail!("the console does not support terminal sequences");
                }
                Ok(raw)
            }
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            unsafe {
                SetConsoleMode(input(), self.modes.0);
                SetConsoleMode(output(), self.modes.1);
                SetConsoleCP(self.pages.0);
                SetConsoleOutputCP(self.pages.1);
            }
        }
    }

    // Rust's own stdin treats Ctrl+Z as the end of input, so read the console directly.
    pub fn read_input() -> Option<Vec<u8>> {
        static HIGH: std::sync::Mutex<Option<u16>> = std::sync::Mutex::new(None);
        let mut high = HIGH.lock().unwrap();
        let mut buf = [0u16; 4096];
        let mut n = 0;
        let ok = unsafe {
            ReadConsoleW(input(), buf.as_mut_ptr().cast(), buf.len() as u32, &mut n, std::ptr::null())
        };
        if ok == 0 {
            return None;
        }
        let mut units: Vec<u16> = high.take().into_iter().chain(buf[..n as usize].iter().copied()).collect();
        if units.last().is_some_and(|u| (0xd800..0xdc00).contains(u)) {
            *high = units.pop();
        }
        Some(String::from_utf16_lossy(&units).into_bytes())
    }

    // Rust's own stdout rejects bytes that are not valid UTF-8, and a program may print them.
    pub fn write(mut b: &[u8]) {
        use windows_sys::Win32::Storage::FileSystem::WriteFile;
        while !b.is_empty() {
            let mut n = 0;
            let len = b.len().min(32768) as u32;
            let ok = unsafe { WriteFile(output(), b.as_ptr(), len, &mut n, std::ptr::null_mut()) };
            if ok == 0 || n == 0 {
                return;
            }
            b = &b[n as usize..];
        }
    }
}
