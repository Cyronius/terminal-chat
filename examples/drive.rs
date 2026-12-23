// Runs the recorder inside a second virtual terminal and checks what a user would see.
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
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
    fn start(cmd: &[&str], env: &[(&str, &str)]) -> Term {
        let size = PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).unwrap();
        let mut c = CommandBuilder::new(cmd[0]);
        c.args(&cmd[1..]);
        c.cwd(std::env::temp_dir());
        c.env_remove("A_SESSION");
        for (k, v) in env {
            c.env(k, v);
        }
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
        if s == "\x1b[B" {
            return self.raw("\x1b[40;80;0;1;256;1_\x1b[40;80;0;0;256;1_");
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

// A fake model server and a fake Hugging Face on one port.
struct Fake {
    base: String,
    last: Arc<Mutex<serde_json::Value>>,
}

const FILE: &[u8] = &[7u8; 3_000_000];

impl Fake {
    fn start() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let last = Arc::new(Mutex::new(serde_json::Value::Null));
        let seen = last.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let seen = seen.clone();
                std::thread::spawn(move || serve(s, seen));
            }
        });
        Fake { base, last }
    }

    fn question(&self) -> String {
        let v = self.last.lock().unwrap();
        let t = v["messages"][1]["content"].as_str().unwrap_or("");
        let t = t.split("\n\nQuestion: ").nth(1).unwrap_or("");
        t.rsplit_once("\n\n").map_or("", |x| x.0).to_string()
    }

    fn session(&self) -> String {
        let v = self.last.lock().unwrap();
        let t = v["messages"][1]["content"].as_str().unwrap_or("").to_string();
        let t = t.split_once("<session>\n").map_or("", |x| x.1).to_string();
        t.split("</session>").next().unwrap_or("").to_string()
    }
}

fn serve(mut s: TcpStream, seen: Arc<Mutex<serde_json::Value>>) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut first = String::new();
    r.read_line(&mut first).unwrap();
    let (mut len, mut key, mut from) = (0usize, false, None);
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let h = h.trim().to_lowercase();
        if h.is_empty() {
            break;
        }
        if let Some(v) = h.strip_prefix("content-length: ") {
            len = v.parse().unwrap();
        }
        key |= h == "authorization: bearer good";
        if let Some(v) = h.strip_prefix("range: bytes=") {
            from = v.trim_end_matches('-').parse::<usize>().ok();
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).unwrap();
    let path = first.split(' ').nth(1).unwrap_or("").to_string();
    let sha = "892f2fe04ec507da2fe21530851fc8c60ae8a0d9b126b61d7168fd5dbb209a1b";
    let mut reply = |code: &str, b: &[u8]| {
        let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
        let _ = s.write_all(b);
    };
    if path.starts_with("/secure") && !key {
        reply("401 Unauthorized", b"no");
    } else if path.ends_with("/v1/models") {
        reply("200 OK", br#"{"data":[{"id":"fake-chat"},{"id":"fake-two"},{"id":"text-embedding-x"}]}"#);
    } else if path.ends_with("/chat/completions") {
        *seen.lock().unwrap() = serde_json::from_slice(&body).unwrap();
        let v = seen.lock().unwrap().clone();
        if v["tools"].is_array() {
            return reply("200 OK", script(&v).as_bytes());
        }
        std::thread::sleep(Duration::from_millis(400));
        let mut t = String::new();
        for p in ["<thi", "nk>SECRET</think>", "The answer ", "is forty-two."] {
            t += &format!("data: {}\n\n", serde_json::json!({"choices": [{"delta": {"content": p}}]}));
        }
        reply("200 OK", (t + "data: [DONE]\n\n").as_bytes());
    } else if path.starts_with("/api/models?") {
        reply("200 OK", br#"[{"id":"me/tiny-GGUF","downloads":9},{"id":"me/tiny-embed","downloads":8}]"#);
    } else if path.starts_with("/api/models/me/tiny-GGUF/tree") {
        let f = |p: &str, n: usize| serde_json::json!({"path": p, "size": n, "lfs": {"oid": sha}});
        reply("200 OK", serde_json::json!([f("tiny-Q8_0.gguf", FILE.len()), f("tiny-Q4_K_M.gguf", FILE.len())]).to_string().as_bytes());
    } else if path.contains("/resolve/main/") {
        match from {
            Some(n) => reply("206 Partial Content", &FILE[n..]),
            None => reply("200 OK", FILE),
        }
    } else {
        reply("404 Not Found", b"?");
    }
}

// Plays a model that uses tools: the task selects the tool, and the result ends the turn.
fn script(v: &serde_json::Value) -> String {
    let last = v["messages"].as_array().unwrap().last().unwrap().clone();
    let content = last["content"].as_str().unwrap_or("");
    let call = |name: &str, args: serde_json::Value| {
        let args = args.to_string();
        let (a, b) = args.split_at(args.len() / 2);
        let piece = |x: serde_json::Value| format!("data: {}\n\n", serde_json::json!({"choices": [{"delta": {"tool_calls": [x]}}]}));
        piece(serde_json::json!({"index": 0, "id": "c1", "function": {"name": name, "arguments": a}}))
            + &piece(serde_json::json!({"index": 0, "function": {"arguments": b}}))
            + "data: [DONE]\n\n"
    };
    if last["role"] == "tool" {
        let first = content.lines().next().unwrap_or("");
        return format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": format!("RESULT {first}")}}]}));
    }
    if content.contains("make a file") {
        call("write_file", serde_json::json!({"path": "made.txt", "content": "line one\nline two\n"}))
    } else if content.contains("read it") {
        call("read_file", serde_json::json!({"path": "made.txt"}))
    } else if content.contains("push") {
        call("run", serde_json::json!({"command": "git push"}))
    } else if content.contains("wait") {
        call("run", serde_json::json!({"command": "sleep 60"}))
    } else {
        call("run", serde_json::json!({"command": "echo \"it's $(1+1) ok\" > ran.txt; git nosuch"}))
    }
}

fn config(dir: &std::path::Path, base: &str) {
    let text = format!("last = \"fake\"\n[profiles.fake]\nurl = \"{base}/v1\"\nmodel = \"fake-chat\"\n");
    std::fs::write(dir.join("config.toml"), text).unwrap();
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
    let exe = std::env::current_exe().unwrap().parent().unwrap().with_file_name("a.exe");
    let a = exe.to_str().unwrap();
    // The calling shell can pass on a flag that makes programs ignore Ctrl+C.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
    let which = std::env::args().nth(1).unwrap_or_default();
    if which == "delay" {
        return delays(a);
    }
    if which == "resize" {
        for (label, cmd) in [("direct", vec![BASH]), ("recorded", vec![a, "--init", BASH])] {
            let mut t = Term::start(&cmd, &[]);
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
    if which.starts_with("agent") {
        full_agent(a, &mut r, which == "agent-bash");
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which.starts_with("wizard") {
        wizard(a, &mut r, which == "wizard");
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    let fake = Fake::start();
    let cfg = tempfile::tempdir().unwrap();
    config(cfg.path(), &fake.base);
    let env = [("A_CONFIG_DIR", cfg.path().to_str().unwrap())];
    for (name, shell) in [("PowerShell", "powershell.exe"), ("Git Bash", BASH)] {
        let bash = name == "Git Bash";
        if bash != (which == "bash") {
            continue;
        }
        println!("{name}");
        let mut t = Term::start(&[a, "--init", shell], &env);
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
        let ok = t.sees("The answer is forty-two.");
        t.settle(700);
        r.check("the answer appears with the model name", ok && t.text().contains("fake: The answer"), &t);
        r.check("thinking and status text are hidden", !t.text().contains("SECRET") && !t.text().contains("is reading"), &t);
        r.check("the question arrives", fake.question() == "why did that fail", &t);
        let s = fake.session();
        r.check("the session has the command, output and exit code", s.contains("$ git nosuchcommand\ngit: 'nosuchcommand' is not a git command") && s.contains("[exit code 1]"), &t);
        r.check("earlier commands are in the session", s.contains("$ echo hello-out\nhello-out\n[exit code 0]"), &t);
        t.type_("a and then what\r");
        t.until(8, |_| fake.question() == "and then what");
        t.settle(800);
        let s = fake.session();
        r.check("the next question sees the last answer", s.contains("why did that fail'\nfake: The answer is forty-two."), &t);

        t.clear();
        let q = r#"what's "using" port 3000? *.rs | $HOME `x` @y \z %d !"#;
        t.type_(&format!("a {q}\r"));
        t.sees("forty-two");
        t.settle(500);
        r.check("special characters arrive unchanged", fake.question() == q, &t);
        r.check("clear removes the earlier session", !fake.session().contains("nosuchcommand"), &t);

        t.clear();
        t.type_("a @nobody what is life\r");
        let ok = t.sees("no model or agent named nobody");
        t.settle(500);
        r.check("an unknown @name sends nothing", ok && fake.question() == q, &t);
        t.type_("a @fake what is life\r");
        t.until(8, |_| fake.question() == "what is life");
        t.settle(900);
        r.check("@name selects a profile", fake.question() == "what is life", &t);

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
        t.sees("forty-two");
        t.settle(500);
        let s = fake.session();
        let ok = s.contains("\n1\n2\n3\n") && s.contains("\n299\n300\n[exit code 0]");
        r.check("output longer than the screen is complete", ok, &t);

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
        t.sees("forty-two");
        t.settle(400);
        let ok = fake.question() == "why" && fake.session().contains("ZeroDivisionError") && fake.session().contains("[still running]");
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
        let quiet = !t.text().contains("a:") && !t.text().contains("'--init'") && !t.text().contains("forty");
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
            let mut t = Term::start(&cmd, &[]);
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

fn wizard(a: &str, r: &mut Report, first: bool) {
    let fake = Fake::start();
    let d = tempfile::tempdir().unwrap();
    let (cfg, home, data) = (d.path().join("cfg"), d.path().join("home"), d.path().join("data"));
    std::fs::create_dir_all(home.join(".models")).unwrap();
    std::fs::create_dir_all(data.join("llama.cpp/b1")).unwrap();
    std::fs::write(home.join(".models/zz-mine-Q4_0.gguf"), "x").unwrap();
    // A stand-in, so this test does not download the real llama.cpp.
    std::fs::copy(r"C:\Windows\System32\whoami.exe", data.join("llama.cpp/b1/llama-server.exe")).unwrap();
    let s = |p: &std::path::Path| p.to_str().unwrap().to_string();
    let (c, h, dd) = (s(&cfg), s(&home), s(&data));
    let env = [("A_CONFIG_DIR", c.as_str()), ("A_DATA_DIR", dd.as_str()), ("HF_ENDPOINT", fake.base.as_str())];
    let file = cfg.join("config.toml");
    let saved = || std::fs::read_to_string(&file).unwrap_or_default();

    if first {
    println!("Wizard, from a question");
    let mut t = Term::start(&[a, "--init", BASH], &env);
    r.check("--init works without a model", t.sees("$ ") && !file.exists(), &t);
    t.settle(1200);
    t.type_("a why is the sky blue\r");
    let ok = t.sees("Your question waits");
    t.settle(300);
    r.check("the first question opens the checklist", ok && t.text().contains("[x] Use a local model"), &t);
    t.keys("\x1b");
    let ok = t.sees("Nothing was sent");
    t.settle(500);
    r.check("Esc saves and sends nothing", ok && !file.exists() && fake.question().is_empty(), &t);

    t.type_("a why is the sky blue\r");
    t.sees("[x] Use a local model");
    t.settle(200);
    t.type_(" ");
    t.keys("\x1b[B");
    t.keys("\x1b[B");
    t.settle(200);
    t.type_(" \r");
    t.sees("Server address:");
    t.type_(&format!("{}/secure/v1\r", fake.base.trim_start_matches("http://")));
    let ok = t.sees("API key");
    r.check("a server that needs a key asks for it", ok, &t);
    t.type_("bad\r");
    r.check("a wrong key asks again", t.sees("did not accept that key"), &t);
    t.settle(200);
    t.type_("good\r");
    let ok = t.sees("Choose a model") && t.sees("fake-two");
    r.check("the server's chat models are listed", ok && !t.text().contains("text-embedding-x"), &t);
    r.check("the key is not on the screen", !t.text().contains("good"), &t);
    t.type_("two\r");
    let ok = t.sees("fake-two: The answer is forty-two.");
    r.check("the original question is answered", ok && fake.question() == "why is the sky blue", &t);
    r.check("the profile is saved as last", saved().contains("last = \"fake-two\""), &t);
    t.settle(700);
    t.type_("a again\r");
    t.until(8, |_| fake.question() == "again");
    r.check("the next question skips the wizard", fake.question() == "again", &t);
    let _ = t.child.kill();
    return;
    }

    println!("Wizard, --setup with a download");
    let mut env = env.to_vec();
    env.push(("USERPROFILE", h.as_str()));
    let part = home.join(".models/me/tiny-GGUF/tiny-Q4_K_M.gguf.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &FILE[..1_000_000]).unwrap();
    let mut t = Term::start(&[a, "--setup"], &env);
    t.sees("Set up a model");
    t.settle(300);
    t.keys("\r");
    t.sees("Choose a local model");
    t.type_("zz-mine");
    r.check("a file in .models is listed", t.sees("> zz-mine-Q4_0"), &t);
    t.keys("\x1b");
    t.settle(200);
    t.keys("\x1b");
    t.sees("[x] Use a local model");
    t.settle(200);
    t.type_(" ");
    t.keys("\x1b[B");
    t.settle(200);
    t.type_(" \r");
    let ok = t.sees("Suggested") && t.sees("Search Hugging Face");
    r.check("the download list opens", ok, &t);
    t.type_("search\r");
    t.sees("Search Hugging Face:");
    t.type_("tiny\r");
    let ok = t.sees("me/tiny-GGUF");
    r.check("search shows results without embedding models", ok && !t.text().contains("tiny-embed"), &t);
    t.keys("\r");
    r.check("the usual size is selected first", t.sees("> tiny-Q4_K_M"), &t);
    t.keys("\r");
    let ok = t.sees("Ready.");
    let got = std::fs::read(home.join(".models/me/tiny-GGUF/tiny-Q4_K_M.gguf")).unwrap_or_default();
    r.check("a stopped download continues and is correct", ok && got == FILE && !part.exists(), &t);
    r.check("the profile is saved", saved().contains("[profiles.tiny]"), &t);
}

fn full_agent(a: &str, r: &mut Report, bash: bool) {
    let fake = Fake::start();
    let d = tempfile::tempdir().unwrap();
    let (cfg, work, bin) = (d.path().join("cfg"), d.path().join("work"), d.path().join("bin"));
    for p in [&cfg, &work, &bin] {
        std::fs::create_dir_all(p).unwrap();
    }
    let text = format!("last = \"fake\"\ndeny = [\"git push\"]\n[profiles.fake]\nurl = \"{}/v1\"\nmodel = \"fake-chat\"\n", fake.base);
    std::fs::write(cfg.join("config.toml"), text).unwrap();
    // A stand-in for Claude Code that shows its arguments and the session file.
    std::fs::write(bin.join("claude.cmd"), "@echo off\r\necho STUB %1 %3\r\ntype %2\r\n").unwrap();
    let path = format!("{};{}", bin.display(), std::env::var("PATH").unwrap());
    let env = [("A_CONFIG_DIR", cfg.to_str().unwrap()), ("PATH", path.as_str())];
    println!("Agent in {}", if bash { "Git Bash" } else { "PowerShell" });
    let mut t = Term::start(&[a, "--init", if bash { BASH } else { "powershell.exe" }], &env);
    t.until(30, |t| t.text().contains(if bash { "$ " } else { "PS " }));
    t.settle(1500);
    t.type_(&format!("cd '{}'\r", work.display()));
    t.settle(500);
    t.type_("echo before-agent\r");
    t.settle(600);

    t.type_("a --agent make a file\r");
    let ok = t.sees("Allow this?") && t.text().contains("line two");
    r.check("an edit shows its content and asks", ok && !work.join("made.txt").exists(), &t);
    let first = fake.last.lock().unwrap()["messages"][1]["content"].to_string();
    r.check("the agent knows the session", first.contains("before-agent"), &t);
    t.type_("no\r");
    let ok = t.sees("RESULT The user refused");
    r.check("a refusal changes nothing", ok && !work.join("made.txt").exists(), &t);
    t.settle(300);
    t.type_("make a file now\r");
    t.sees("Allow this?");
    t.settle(200);
    t.type_("once\r");
    let ok = t.sees("RESULT done");
    let made = std::fs::read_to_string(work.join("made.txt")).unwrap_or_default();
    r.check("an approved edit is done", ok && made == "line one\nline two\n", &t);
    t.settle(300);
    t.type_("read it\r");
    r.check("reading does not ask", t.sees("RESULT 1 ") && !t.text().contains("Allow this?"), &t);
    t.settle(300);

    t.type_("go\r");
    t.sees("Allow this?");
    t.settle(200);
    let ok = t.text().contains("git nosuch") && !t.text().contains("always");
    r.check("a joined command cannot be allowed always", ok, &t);
    t.type_("once\r");
    t.sees("[exit code 1]");
    t.settle(600);
    let ran = std::fs::read(work.join("ran.txt")).unwrap_or_default();
    let ran: String = ran.iter().filter(|b| b.is_ascii() && **b != 0).map(|b| *b as char).collect();
    let want = if bash { "it's  ok" } else { "it's 2 ok" };
    r.check("a command runs in the user's shell with exact quotes", ran.trim() == want, &t);
    r.check("its error output and exit code are shown", t.text().contains("'nosuch' is not a git command") && t.text().contains("[exit code 1]"), &t);

    t.type_("push\r");
    r.check("a denied command never asks", t.sees("the config file denies") && !t.text().contains("Allow this?"), &t);
    t.settle(400);
    t.type_("wait\r");
    t.sees("Allow this?");
    t.settle(200);
    t.type_("once\r");
    t.sees("Esc stops it");
    // The animated A never lets the screen settle here.
    t.until(1, |_| false);
    let began = Instant::now();
    t.keys("\x1b");
    let ok = t.sees("[stopped by the user]");
    r.check("Esc stops a running command", ok && began.elapsed().as_secs() < 8, &t);
    t.settle(600);

    t.type_("/exit\r");
    t.settle(900);
    t.type_("a what did you do\r");
    t.until(10, |_| fake.question() == "what did you do");
    let s = fake.session();
    r.check("after /exit, the session has only a summary", s.contains("Task: wait\n") && !s.contains("Allow this"), &t);
    t.settle(900);
    t.type_("clear\r");
    t.settle(600);
    t.type_("echo for-claude\r");
    t.settle(600);
    t.type_("a -a @claude fix it\r");
    let ok = t.sees("STUB --append-system-prompt-file") && t.sees("$ echo for-claude");
    r.check("claude opens with the session", ok && t.text().contains("fix it"), &t);
    t.settle(700);
    let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| {
        let new = e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().is_ok_and(|x| x.as_secs() < 20));
        new && e.file_name().to_string_lossy().starts_with("a-agent-")
    });
    r.check("the session file is deleted", left.count() == 0, &t);
    let _ = t.child.kill();
}
