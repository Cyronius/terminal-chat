use anyhow::{bail, Result};
use windows_sys::Win32::System::Console::*;

fn input() -> *mut core::ffi::c_void {
    unsafe { GetStdHandle(STD_INPUT_HANDLE) }
}

fn output() -> *mut core::ffi::c_void {
    unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }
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
