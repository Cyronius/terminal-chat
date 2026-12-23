// Runs the recorder inside a second virtual terminal and checks what a user would see.
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, VkKeyScanW};

const BASH: &str = r"C:\Program Files\Git\bin\bash.exe";

struct Term {
    screen: vt100::Parser,
    win32: bool,
    rx: Receiver<Vec<u8>>,
    tx: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
}

impl Term {
    fn start(cmd: &[&str]) -> Term {
        let size = PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).unwrap();
        let mut c = CommandBuilder::new(cmd[0]);
        c.args(&cmd[1..]);
        c.cwd(std::env::temp_dir());
        c.env_remove("A_SPIKE_DIR");
        let child = pair.slave.spawn_command(c).unwrap();
        let mut r = pair.master.try_clone_reader().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut b = [0u8; 65536];
            while let Ok(n) = r.read(&mut b) {
                if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let w = pair.master.take_writer().unwrap();
        Term { win32: false, screen: vt100::Parser::new(40, 120, 0), rx, tx: w, child, master: pair.master }
    }

    fn pump(&mut self, wait: Duration) -> bool {
        let Ok(b) = self.rx.recv_timeout(wait) else { return false };
        self.screen.process(&b);
        self.win32 |= b.windows(8).any(|w| w == b"\x1b[?9001h");
        if b.windows(4).any(|w| w == b"\x1b[6n") {
            let (r, c) = self.screen.screen().cursor_position();
            self.raw(&format!("\x1b[{};{}R", r + 1, c + 1));
        }
        true
    }

    // Windows Terminal sends detailed key events after a program asks for them.
    fn keys(&mut self, s: &str) {
        if !self.win32 {
            return self.raw(s);
        }
        let (alt, text) = match s.strip_prefix('\x1b') {
            Some(rest) if !rest.is_empty() => (2, rest),
            _ => (0, s),
        };
        for u in text.encode_utf16() {
            let k = unsafe { VkKeyScanW(u) } as u16;
            let (vk, shift, ctrl) = (k & 0xff, k & 0x100 != 0, k & 0x200 != 0);
            let sc = unsafe { MapVirtualKeyW(vk as u32, 0) };
            let state = alt | if shift { 0x10 } else { 0 } | if ctrl && u >= 32 || u == 3 { 8 } else { 0 };
            let (vk, sc) = if u == 3 { (67, 46) } else { (vk, sc) };
            self.raw(&format!("\x1b[{vk};{sc};{u};1;{state};1_\x1b[{vk};{sc};{u};0;{state};1_"));
        }
    }

    fn raw(&mut self, s: &str) {
        self.tx.write_all(s.as_bytes()).unwrap();
        self.tx.flush().unwrap();
    }

    // One key at a time, as a person types.
    fn type_(&mut self, s: &str) {
        for c in s.chars() {
            self.keys(&c.to_string());
            self.settle(25);
        }
    }

    fn settle(&mut self, ms: u64) {
        while self.pump(Duration::from_millis(ms)) {}
    }

    fn text(&self) -> String {
        self.screen.screen().contents()
    }

    fn until(&mut self, secs: u64, f: impl Fn(&Term) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if f(self) {
                return true;
            }
            self.pump(Duration::from_millis(50));
        }
        f(self)
    }

    fn sees(&mut self, s: &str) -> bool {
        self.until(15, |t| t.text().contains(s))
    }

    fn clear(&mut self) {
        self.type_("clear\r");
        self.settle(700);
    }
}

fn median(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(|a, b| a.total_cmp(b));
    (v[v.len() / 2], v[v.len() * 95 / 100])
}

fn echo_delay(t: &mut Term) -> (f64, f64) {
    let mut times = Vec::new();
    for i in 0..60 {
        let col = t.screen.screen().cursor_position().1;
        let start = Instant::now();
        let key = if i % 2 == 0 { "88;45;120" } else { "89;21;121" };
        t.raw(&format!("\x1b[{key};1;0;1_"));
        while t.screen.screen().cursor_position().1 == col && start.elapsed().as_secs() < 2 {
            t.pump(Duration::from_millis(5));
        }
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        t.settle(20);
        t.raw(&format!("\x1b[{key};0;0;1_"));
        t.settle(20);
    }
    median(times)
}

struct Report(u32, u32);

impl Report {
    fn check(&mut self, name: &str, ok: bool, t: &Term) {
        println!("  {} {name}", if ok { "ok  " } else { "FAIL" });
        if ok {
            self.0 += 1;
        } else {
            self.1 += 1;
            for l in t.text().trim_end().lines() {
                println!("        | {l}");
            }
        }
    }
}

fn main() {
    let exe = std::env::current_exe().unwrap().with_file_name("a.exe");
    let a = exe.to_str().unwrap();
    // The calling shell can pass on a flag that makes programs ignore Ctrl+C.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
    let which = std::env::args().nth(1).unwrap_or_default();
    if which == "delay" {
        return delays(a);
    }
    if which == "resize" {
        for (label, cmd) in [("direct", vec![BASH]), ("recorded", vec![a, "--init", BASH])] {
            let mut t = Term::start(&cmd);
            t.until(30, |t| t.text().contains("$ "));
            t.settle(1000);
            let mut lost = 0;
            for i in 0..10 {
                let (rows, cols) = if i % 2 == 0 { (30, 90) } else { (40, 120) };
                t.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
                t.screen.screen_mut().set_size(rows, cols);
                t.settle(700);
                t.type_("echo hi\r");
                t.settle(300);
                lost += t.text().contains("command not found") as u32;
                t.type_("clear\r");
                t.settle(300);
            }
            println!("{label}: first key lost after a resize: {lost} of 10");
            let _ = t.child.kill();
        }
        return;
    }
    let mut r = Report(0, 0);
    for (name, shell) in [("PowerShell", "powershell.exe"), ("Git Bash", BASH)] {
        let bash = name == "Git Bash";
        if bash != (which == "bash") {
            continue;
        }
        println!("{name}");
        let mut t = Term::start(&[a, "--init", shell]);
        let prompt = if bash { "$ " } else { "PS " };
        let up = t.until(30, |t| t.text().contains(prompt));
        r.check("the prompt appears", up, &t);
        if !up {
            let _ = t.child.kill();
            continue;
        }
        t.settle(1500);

        t.type_("echo hello-out\r");
        let ok = t.until(10, |t| t.text().matches("hello-out").count() >= 2);
        r.check("a normal command runs", ok, &t);
        t.settle(500);

        t.type_("git nosuchcommand\r");
        t.sees("not a git command");
        t.settle(700);
        t.type_("a why did that fail");
        let ok = t.text().contains("a> why did that fail");
        r.check("'a ' opens the input line", ok, &t);
        t.keys("\r");
        t.sees("output lines");
        t.settle(700);
        let s = t.text();
        r.check("the question arrives", s.contains("question: [why did that fail]"), &t);
        r.check("the last command is known", s.contains("last command: [git nosuchcommand]"), &t);
        r.check("the exit code is known", s.contains("exit: 1"), &t);
        r.check("native output is recorded", s.contains("| git: 'nosuchcommand' is not a git command"), &t);

        t.clear();
        let q = r#"what's "using" port 3000? *.rs | $HOME `x` @y \z %d !"#;
        t.type_(&format!("a {q}\r"));
        t.sees("output lines");
        t.settle(500);
        r.check("special characters arrive unchanged", t.text().contains(&format!("question: [{q}]")), &t);

        t.clear();
        t.type_("a @qwen4 what is life\r");
        t.sees("output lines");
        t.settle(500);
        r.check("@name arrives", t.text().contains("question: [@qwen4 what is life]"), &t);

        t.clear();
        t.type_("echo a b\r");
        t.settle(600);
        let ok = !t.text().contains("a>");
        r.check("'a ' inside a command does nothing", ok, &t);

        t.clear();
        t.type_("a oops");
        t.keys("\x1b");
        t.settle(400);
        t.type_("echo after-cancel\r");
        let ok = t.until(5, |t| t.text().matches("after-cancel").count() >= 2) && !t.text().contains("a>");
        r.check("Esc closes the input line", ok, &t);

        t.clear();
        let list = if bash { "seq 1 300\r" } else { "1..300\r" };
        t.type_(list);
        t.sees("300");
        t.settle(800);
        t.type_("a \r");
        t.settle(1500);
        r.check("output longer than the screen is complete", t.text().contains("output lines: 300"), &t);

        t.clear();
        let ok = ctrl_c(&mut t, bash);
        r.check("Ctrl+C stops a command", ok, &t);

        t.clear();
        t.type_("python -q\r");
        t.sees(">>>");
        t.type_("1/0\r");
        t.sees("ZeroDivisionError");
        t.settle(300);
        let before = t.text();
        t.keys("\x1ba");
        t.settle(400);
        t.type_("why\r");
        t.settle(400);
        let ok = t.text().contains("question: [why]") && t.text().contains("ZeroDivisionError");
        r.check("the hotkey works inside python", ok, &t);
        t.keys("\x1b");
        t.settle(500);
        if t.text() != before {
            println!("        before: {before:?}\n        after:  {:?}", t.text());
        }
        r.check("python's screen returns", t.text().trim_end() == before.trim_end(), &t);
        t.type_("print(6*7)\r");
        r.check("python continues", t.sees("\n42"), &t);
        t.type_("exit()\r");
        t.settle(700);

        t.clear();
        let vim = if bash { "vim -u NONE\r" } else { "& 'C:\\Program Files\\Git\\usr\\bin\\vim.exe' -u NONE\r" };
        t.type_(vim);
        t.settle(1500);
        t.type_("ia test of vim");
        t.settle(300);
        let ok = t.text().starts_with("a test of vim") && !t.text().contains("a>");
        r.check("vim draws and gets 'a ' as text", ok, &t);
        t.keys("\x1b");
        t.settle(1200);
        t.type_(":q!\r");
        t.settle(800);
        t.type_("echo back-from-vim\r");
        let ok = t.until(6, |t| t.text().matches("back-from-vim").count() >= 2);
        r.check("the shell returns after vim", ok, &t);

        t.clear();
        let size = PtySize { rows: 30, cols: 90, pixel_width: 0, pixel_height: 0 };
        t.master.resize(size).unwrap();
        t.screen.screen_mut().set_size(30, 90);
        t.settle(900);
        t.type_(if bash { "tput cols\r" } else { "$Host.UI.RawUI.WindowSize.Width\r" });
        r.check("a window resize arrives", t.sees("\n90"), &t);

        t.clear();
        t.type_("a --init\r");
        t.settle(1200);
        let quiet = !t.text().contains("question") && !t.text().contains("'--init'");
        r.check("'a --init' inside does nothing", quiet, &t);

        t.clear();
        t.type_("exit\r");
        let ok = t.until(8, |t| !t.text().is_empty() && t.rx.recv_timeout(Duration::from_millis(1)).is_err());
        let code = (0..80).find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            t.child.try_wait().ok().flatten()
        });
        r.check("exit closes the recorder with success", ok && code.is_some_and(|c| c.success()), &t);
        let _ = t.child.kill();
    }
    println!("{} passed, {} failed", r.0, r.1);
}

fn ctrl_c(t: &mut Term, bash: bool) -> bool {
    t.type_(if bash { "sleep 30\r" } else { "Start-Sleep 30\r" });
    t.settle(800);
    t.keys("\x03");
    t.settle(700);
    t.type_("echo still-alive\r");
    t.until(5, |t| t.text().matches("still-alive").count() >= 2)
}

fn delays(a: &str) {
    for (name, shell) in [("PowerShell", "powershell.exe"), ("Git Bash", BASH)] {
        let bash = name == "Git Bash";
        for (label, cmd) in [("direct", vec![shell]), ("recorded", vec![a, "--init", shell])] {
            let mut t = Term::start(&cmd);
            t.until(30, |t| t.text().contains(if bash { "$ " } else { "PS " }));
            t.settle(1500);
            let (mid, p95) = echo_delay(&mut t);
            println!("{name} {label}: key delay median {mid:.1} ms, 95% {p95:.1} ms");
            t.keys("\x03");
            t.settle(500);
            println!("{name} {label}: Ctrl+C stops a command: {}", ctrl_c(&mut t, bash));
            let _ = t.child.kill();
        }
    }
}
