#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
pub use unix::*;

#[cfg(unix)]
mod unix {
    use anyhow::Result;
    use crossterm::terminal;
    use std::io::{IsTerminal, Read, Write};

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

    pub fn delete_on_close(dir: &std::path::Path) {
        let _ = SESSION.set(dir.into());
        unsafe { SetConsoleCtrlHandler(Some(closing), 1) };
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
