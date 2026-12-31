// Runs the recorder inside a second virtual terminal and checks what a user would see.
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, VkKeyScanW};

const BASH: &str = if cfg!(windows) { r"C:\Program Files\Git\bin\bash.exe" } else { "bash" };
#[cfg(windows)]
const SHELLS: [(&str, &str); 2] = [("PowerShell", "powershell.exe"), ("Git Bash", BASH)];
#[cfg(unix)]
const SHELLS: [(&str, &str); 2] = [("Bash", BASH), ("Zsh", "zsh")];
const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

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
        if cfg!(unix) {
            c.env("TERM", "xterm-256color");
        }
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

    fn closes(&mut self) -> bool {
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            if self.child.try_wait().ok().flatten().is_some() {
                return true;
            }
            // Without output, `pump` can return at once.
            self.pump(Duration::from_millis(100));
            std::thread::sleep(Duration::from_millis(5));
        }
        false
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

    #[cfg(unix)]
    fn keys(&mut self, s: &str) {
        self.raw(s);
    }

    // Windows Terminal sends detailed key events after a program asks for them.
    #[cfg(windows)]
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
        if s.starts_with("a ") {
            // `a` opens its line only at a prompt, and a busy computer shows the prompt late.
            self.until(5, |t| {
                let s = t.screen.screen();
                let row = s.rows(0, s.size().1).nth(s.cursor_position().0 as usize).unwrap_or_default();
                ["$", ">", "%", "#"].iter().any(|p| row.trim_end().ends_with(p))
            });
            self.settle(50);
        }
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
        let mut t = String::new();
        let question = v["messages"][1]["content"].as_str().unwrap_or("").split("Question: ").nth(1).unwrap_or("").to_string();
        std::thread::sleep(Duration::from_millis(if question.starts_with("slow") { 3000 } else { 400 }));
        let again = v["messages"][3]["content"].as_str().unwrap_or("");
        let end = match question.split_whitespace().next() {
            Some("suggest") => "\n$ echo it-was \"sug gested\"",
            Some("correct") if again.contains("no-such-program") => "\n$ git log --oneline -3",
            Some("own") => "\n$ my-own 5",
            Some("correct" | "wrong") => "\n$ no-such-program -x",
            _ => "",
        };
        let long = "and it was seventeen words before ".repeat(12);
        let end = if question.starts_with("long") { long.as_str() } else { end };
        for p in ["<thi", "nk>SECRET</think>", "The answer ", "is forty-two.", end] {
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
    let task = v["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "user").and_then(|m| m["content"].as_str()).unwrap_or("");
    if task.contains("insist") {
        return call("run", serde_json::json!({"command": "rm precious"}));
    }
    if last["role"] == "tool" {
        let first = content.lines().next().unwrap_or("");
        return format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": format!("RESULT {first}")}}]}));
    }
    if content.contains("make a file") {
        call("write_file", serde_json::json!({"path": "made.txt", "content": "line one\nline two\n"}))
    } else if content.contains("explain and read") {
        let text = serde_json::json!({"choices": [{"delta": {"content": "I look into the file first."}}]});
        format!("data: {text}\n\n") + &call("read_file", serde_json::json!({"path": "made.txt"}))
    } else if content.contains("read it") {
        call("read_file", serde_json::json!({"path": "made.txt"}))
    } else if content.contains("is it there") {
        call("check_command", serde_json::json!({"command": "no-such-program -x"}))
    } else if content.contains("Task: count") {
        call("echo_server__say", serde_json::json!({"text": "forty"}))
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
        // The time since the last check shows a program that is slow but passes.
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let took = LAST.lock().unwrap().replace(Instant::now()).map_or(0.0, |l| l.elapsed().as_secs_f32());
        println!("  {} {name}  ({took:.1} s)", if ok { "ok  " } else { "FAIL" });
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
    let exe = std::env::var("A_EXE").expect("A_EXE must be the full path of the program");
    let a = exe.as_str();
    // The calling shell can pass on a flag that makes programs ignore Ctrl+C.
    #[cfg(windows)]
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
    let which = std::env::args().nth(1).unwrap_or_default();
    if which == "delay" {
        return delays(a);
    }
    // Stands still after a resize? Each round is a new PowerShell session, `resize-powershell <rounds>`.
    if which == "resize-powershell" {
        let rounds = std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(10);
        let mut stuck = 0;
        for i in 0..rounds {
            let mut t = Term::start(&[a, "--init", "powershell.exe"], &[]);
            t.until(60, |t| t.text().contains("> "));
            t.settle(700);
            for k in 0..6 {
                let (rows, cols) = if k % 2 == 0 { (30, 90) } else { (40, 120) };
                t.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
                t.screen.screen_mut().set_size(rows, cols);
                t.settle([0, 20, 100, 300, 900, 50][(i + k) % 6]);
                t.type_("\r");
                t.type_("$Host.UI.RawUI.WindowSize.Width\r");
                let want = format!("\n{cols}");
                if !t.until(15, |t| t.text().contains(&want)) {
                    stuck += 1;
                    println!("round {i}.{k} stands still:\n{}", t.text());
                    t.type_("x");
                    t.settle(1500);
                    println!("after one more key:\n{}", t.text());
                    break;
                }
                t.clear();
            }
            let _ = t.child.kill();
        }
        println!("{stuck} of {rounds} sessions stood still");
        return;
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
    if which == "long" || which == "many" {
        let n = std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(if which == "long" { 480 } else { 200 });
        if which == "long" { long(a, n, &mut r) } else { many(a, n, &mut r) };
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which == "download" {
        download(a, &std::env::args().nth(2).expect("a folder"), &std::env::args().nth(3).unwrap_or_default(), &mut r);
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which == "services" {
        services(a, &std::env::args().nth(2).expect("the folder of `download`"), &mut r);
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    // PowerShell does not load PSReadLine for a screen reader. Here it cannot find it.
    #[cfg(windows)]
    if which == "plain-powershell" {
        let d = tempfile::tempdir().unwrap();
        let none = d.path().to_string_lossy().into_owned();
        for (label, cmd) in [("direct", vec!["powershell.exe", "-NoLogo", "-NoProfile"]), ("recorded", vec![a, "--init", "powershell.exe"])] {
            let mut t = Term::start(&cmd, &[("PSModulePath", &none)]);
            t.until(60, |t| t.text().contains("> "));
            let (mut n, end) = (0, Instant::now() + Duration::from_secs(3));
            while Instant::now() < end {
                if let Ok(b) = t.rx.recv_timeout(Duration::from_millis(50)) { n += b.len(); t.screen.process(&b); }
            }
            for c in "echo 'still here'\r".chars() { t.keys(&c.to_string()); }
            let ok = t.until(5, |t| t.text().contains("\nstill here"));
            r.check(&format!("{label}: PowerShell waits for keys without PSReadLine ({n} bytes)"), ok && n < 2000, &t);
        }
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    #[cfg(windows)]
    if which == "names" {
        names_end(a, &mut r);
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which == "remote" || which == "stop" {
        let v: Vec<String> = std::env::args().collect();
        if which == "remote" { remote(&v[2], &v[3], &mut r) } else { stop(a, &mut r) };
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which == "trial" {
        let v: Vec<String> = std::env::args().collect();
        return trial(a, &v[2], &v[3], std::path::Path::new(&v[4]));
    }
    if which.starts_with("agent") {
        full_agent(a, &mut r, which == "agent-bash");
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which.starts_with("suggest") {
        suggestions(a, &mut r, which == "suggest-bash");
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which == "gufo" {
        real_gufo(a, &mut r);
        println!("{} passed, {} failed", r.0, r.1);
        return;
    }
    if which == "startup" {
        startup(a, &mut r);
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
    let home = cfg.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // Some prompt tools write a new prompt each time, so these do that too.
    std::fs::write(home.join(".bashrc"), "PROMPT_COMMAND='PS1=\"$ \"'\nalias a=false\n").unwrap();
    std::fs::write(home.join(".zshrc"), "precmd() { PS1='$ ' }\nunsetopt beep\na() { false; }\n").unwrap();
    let mut env = vec![("A_CONFIG_DIR", cfg.path().to_str().unwrap())];
    if cfg!(unix) {
        env.push(("HOME", home.to_str().unwrap()));
    }
    for (name, shell) in SHELLS {
        let bash = name != "PowerShell";
        if !name.to_lowercase().ends_with(&which) {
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
        r.check("the cursor is visible after the answer", !t.screen.screen().hide_cursor(), &t);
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
        t.type_("a long one\r");
        t.sees("forty-two");
        t.settle(700);
        let text = t.text();
        let rows: Vec<&str> = text.lines().skip_while(|l| !l.contains("forty-two")).take(4).map(str::trim_end).collect();
        let whole = |l: &&str| l.split(' ').all(|w| "fake: The answer is forty-two.and it was seventeen words before".split(' ').any(|x| x == w || w == "and"));
        r.check("a long answer wraps between words", rows.len() == 4 && rows[..3].iter().all(|l| l.len() > 100) && rows.iter().all(whole), &t);

        t.clear();
        t.type_("a slow one\r");
        let ok = t.until(5, |t| t.text().contains("is reading") && t.screen.screen().hide_cursor());
        r.check("the cursor is hidden while `a` waits", ok, &t);
        t.keys("\x03");
        let ok = t.until(2, |t| !t.screen.screen().hide_cursor());
        r.check("Ctrl+C during the wait shows the cursor again", ok, &t);
        t.settle(700);

        t.clear();
        let ok = ctrl_c(&mut t, bash);
        r.check("Ctrl+C stops a command", ok, &t);

        t.clear();
        t.type_(&format!("{PYTHON} -q\r"));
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
        t.keys("\x1ba");
        t.settle(400);
        t.type_("slow two\r");
        let ok = t.until(5, |t| t.text().contains("is reading") && t.screen.screen().hide_cursor());
        r.check("the hotkey screen hides the cursor while it waits", ok, &t);
        t.keys("\x1b");
        let ok = t.until(2, |t| !t.screen.screen().hide_cursor() && !t.text().contains("is reading"));
        r.check("Esc during that wait shows the cursor again", ok, &t);
        t.settle(500);
        t.type_("print(6*7)\r");
        r.check("python continues", t.sees("\n42"), &t);
        t.type_("exit()\r");
        t.settle(700);

        t.clear();
        let vim = if cfg!(unix) { "$(command -v vim nvim | head -1) -u NONE\r" } else if bash { "vim -u NONE\r" } else { "& 'C:\\Program Files\\Git\\usr\\bin\\vim.exe' -u NONE\r" };
        t.type_(vim);
        t.until(10, |t| t.text().contains("\n~"));
        t.settle(1500);
        t.type_("ia test of vim");
        t.until(5, |t| t.text().starts_with("a test of vim"));
        t.settle(300);
        let ok = t.text().starts_with("a test of vim") && !t.text().contains("a>");
        r.check("vim draws and gets 'a ' as text", ok, &t);
        t.keys("\x1b");
        t.settle(1200);
        let look = |t: &Term| {
            let rows: Vec<String> = t.screen.screen().rows(0, 120).map(|l| l.trim_end().to_string()).collect();
            (rows, t.screen.screen().cursor_position(), t.screen.screen().alternate_screen())
        };
        let before = look(&t);
        t.keys("\x1ba");
        t.settle(400);
        t.type_("what is this file\r");
        let ok = t.sees("forty-two") && !t.text().contains("a test of vim");
        t.settle(400);
        r.check("the hotkey opens over vim", ok && fake.session().contains("a test of vim"), &t);
        t.keys("\x1b");
        t.settle(500);
        let same = look(&t) == before;
        r.check("vim's screen returns", same, &t);
        t.type_(":q!\r");
        t.until(5, |t| !t.screen.screen().alternate_screen());
        t.settle(1200);
        t.type_("echo back-from-vim\r");
        let ok = t.until(6, |t| t.text().matches("back-from-vim").count() >= 2);
        r.check("the shell returns after vim", ok, &t);

        t.clear();
        t.type_("a @fa");
        t.keys("\t");
        let ok = t.until(5, |t| t.text().contains("a> @fake"));
        t.keys("\x1b");
        t.settle(200);
        r.check("Tab completes a @name", ok, &t);

        t.clear();
        t.type_("echo outer-text\r");
        t.settle(500);
        t.type_(&format!("a --init {PYTHON} -q\r"));
        t.sees(">>>");
        t.type_("1/0\r");
        t.sees("ZeroDivisionError");
        t.settle(300);
        t.keys("\x1ba");
        t.settle(300);
        t.type_("in the inner one\r");
        t.sees("forty-two");
        t.settle(500);
        let s = fake.session();
        let ok = fake.question() == "in the inner one" && s.contains("ZeroDivisionError") && !s.contains("outer-text");
        r.check("a program in a session has its own conversation", ok, &t);
        t.keys("\x1b");
        t.settle(300);
        t.type_("exit()\r");
        t.settle(1200);
        t.type_("a in the outer one\r");
        t.until(8, |_| fake.question() == "in the outer one");
        t.settle(700);
        let s = fake.session();
        let ok = s.contains("outer-text") && s.contains("[a separate conversation") && !s.contains("ZeroDivisionError");
        r.check("the outer conversation continues without it", ok, &t);

        t.clear();
        let size = PtySize { rows: 30, cols: 90, pixel_width: 0, pixel_height: 0 };
        t.master.resize(size).unwrap();
        t.screen.screen_mut().set_size(30, 90);
        t.settle(900);
        // Git Bash can lose the first key after a resize, also without the recorder.
        t.type_("\r");
        t.settle(300);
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
    for (name, shell) in SHELLS {
        let bash = name != "PowerShell";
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

// Memory in MB, threads, and open handles or files of a program.
fn load(pid: u32) -> (f64, u32, u32) {
    if cfg!(windows) {
        let ask = format!("$p=Get-Process -Id {pid}; \"$($p.PrivateMemorySize64) $($p.Threads.Count) $($p.HandleCount)\"");
        let out = std::process::Command::new("powershell.exe").args(["-NoProfile", "-Command", &ask]).output().unwrap();
        let n: Vec<f64> = String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|x| x.parse().ok()).collect();
        return if n.len() == 3 { (n[0] / 1e6, n[1] as u32, n[2] as u32) } else { (0.0, 0, 0) };
    }
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).and_then(|l| l.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0);
    let files = std::fs::read_dir(format!("/proc/{pid}/fd")).map_or(0, |d| d.count());
    (get("RssAnon:") / 1e3, get("Threads:") as u32, files as u32)
}

fn alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = std::process::Command::new("tasklist.exe").args(["/NH", "/FI", &format!("PID eq {pid}")]).output().unwrap();
        return String::from_utf8_lossy(&out.stdout).contains(&format!(" {pid} "));
    }
    // A program that ended, but that nobody asked about, has the state Z.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
}

fn quiet_home(d: &std::path::Path) -> (String, String) {
    let (home, temp) = (d.join("home"), d.join("temp"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&temp).unwrap();
    std::fs::write(home.join(".bashrc"), "PS1='$ '\nunset PROMPT_COMMAND\n").unwrap();
    (home.to_str().unwrap().into(), temp.to_str().unwrap().into())
}

// Traces: ASK-RELEASE
// One session with much output for `minutes`: memory, threads and speed must stay the same.
fn long(a: &str, minutes: u32, r: &mut Report) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Power::*;
        // The computer must not sleep during this test. The request ends with this program.
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
    }
    println!("A session of {minutes} minutes");
    let fake = Fake::start();
    let d = tempfile::tempdir().unwrap();
    let (home, temp) = quiet_home(d.path());
    config(d.path(), &fake.base);
    let env = [("HOME", home.as_str()), ("A_CONFIG_DIR", d.path().to_str().unwrap()), ("TMP", temp.as_str()), ("TEMP", temp.as_str()), ("TMPDIR", temp.as_str())];
    let mut t = Term::start(&[a, "--init", BASH], &env);
    t.until(30, |t| t.text().contains("$ "));
    t.settle(1500);
    let pid = t.child.process_id().unwrap();
    let start = Instant::now();
    let (mut lost, mut unanswered, mut asked, mut n) = (0, 0, 0, 0u32);
    let mut rows: Vec<(f64, u32, u32, f64)> = vec![];
    let mut next = Duration::from_secs(60);
    while start.elapsed().as_secs() < minutes as u64 * 60 {
        n += 1;
        t.type_(match n % 4 {
            0 => "seq 1 4000\r",
            1 => "for i in {1..300}; do printf '\\e[3%dm%s\\e[0m äöü 漢字 %d\\n' $((i%8)) color $i; done\r",
            2 => "head -c 150000 /dev/urandom | base64 -w 3000\r",
            _ => "ls -la /usr/bin | head -400\r",
        });
        t.settle(300);
        t.type_(&format!("echo mark-$(({n}+0))-end\r"));
        lost += !t.until(20, |t| t.text().contains(&format!("\nmark-{n}-end"))) as u32;
        if n % 6 == 0 {
            asked += 1;
            t.settle(300);
            t.type_(&format!("a question {n}\r"));
            unanswered += !t.until(20, |_| fake.question() == format!("question {n}")) as u32;
            t.settle(700);
        }
        if n % 9 == 0 {
            let size = if n % 2 == 0 { (30, 90) } else { (40, 120) };
            t.master.resize(PtySize { rows: size.0, cols: size.1, pixel_width: 0, pixel_height: 0 }).unwrap();
            t.screen.screen_mut().set_size(size.0, size.1);
            t.settle(700);
        }
        if n % 50 == 0 {
            t.clear();
        }
        if start.elapsed() > next {
            t.settle(300);
            let ((mb, threads, handles), (delay, _)) = (load(pid), echo_delay(&mut t));
            t.keys("\x03");
            t.settle(300);
            println!("  {:>4} min  round {n:>5}  {mb:>7.1} MB  {threads} threads  {handles} handles  key {delay:.1} ms  lost {lost}  unanswered {unanswered}", start.elapsed().as_secs() / 60);
            rows.push((mb, threads, handles, delay));
            next += Duration::from_secs(if rows.len() < 5 { 60 } else { 600 });
        }
        t.settle(1000);
    }
    let (first, last) = (rows[rows.len().min(5) - 1], rows[rows.len() - 1]);
    r.check(&format!("no output is lost in {n} rounds: {lost}"), lost == 0, &t);
    r.check(&format!("all {asked} questions arrive: {unanswered} did not"), unanswered == 0, &t);
    r.check(&format!("memory stays: {:.1} and {:.1} MB", first.0, last.0), last.0 > 0.0 && last.0 < first.0 * 1.5 + 10.0, &t);
    r.check(&format!("threads and handles stay: {}, {} and {}, {}", first.1, first.2, last.1, last.2), last.1 <= first.1 + 2 && last.2 <= first.2 + 20, &t);
    r.check(&format!("the key delay stays: {:.1} and {:.1} ms", first.3, last.3), last.3 < first.3 + 3.0, &t);
    t.type_("exit\r");
    let ok = t.closes();
    r.check("the session ends and its folder is gone", ok && std::fs::read_dir(&temp).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with("a-session")), &t);
}

// Traces: ASK-CLEAN
// Sessions one after another, then ten at a time. Each second one ends because its window closes.
fn many(a: &str, count: u32, r: &mut Report) {
    println!("{count} sessions");
    let d = tempfile::tempdir().unwrap();
    let (home, temp) = quiet_home(d.path());
    let env = [("HOME", home.as_str()), ("A_CONFIG_DIR", home.as_str()), ("TMP", temp.as_str()), ("TEMP", temp.as_str()), ("TMPDIR", temp.as_str())];
    let sessions = || -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&temp).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("a-session")).collect()
    };
    let (mut pids, mut bad, mut n) = (vec![], 0, 0);
    let mut last = None;
    while n < count {
        let group = if n < count / 2 { 1 } else { 10 };
        let mut open: Vec<Term> = (0..group).map(|_| Term::start(&[a, "--init", BASH], &env)).collect();
        for t in &mut open {
            bad += !t.until(30, |t| t.text().contains("$ ")) as u32;
            pids.push(t.child.process_id().unwrap());
        }
        for s in sessions() {
            pids.extend(std::fs::read_to_string(s.join("shell")).ok().and_then(|p| p.trim().parse::<u32>().ok()));
        }
        for mut t in open {
            n += 1;
            if n % 2 == 0 {
                t.settle(100);
                t.type_("exit\r");
                bad += !t.closes() as u32;
                last = Some(t);
            }
        }
    }
    std::thread::sleep(Duration::from_secs(5));
    let t = last.unwrap();
    pids.sort();
    pids.dedup();
    let left = pids.iter().filter(|p| alive(**p)).count();
    r.check(&format!("all sessions start, and `exit` ends them: {bad} did not"), bad == 0, &t);
    r.check(&format!("no process stays: {left} of {} did", pids.len()), left == 0 && pids.len() as u32 >= count, &t);
    r.check(&format!("no folder stays: {} did", sessions().len()), sessions().is_empty(), &t);
}

// A PowerShell with many modules needs minutes to list its commands. The list must not run longer than the session.
#[cfg(windows)]
fn names_end(a: &str, r: &mut Report) {
    let d = tempfile::tempdir().unwrap();
    let at = |n: &str| d.path().join(n).to_string_lossy().into_owned();
    for i in 0..2500 {
        let m = d.path().join("modules").join(format!("Slow{i}"));
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(m.join(format!("Slow{i}.psm1")), format!("function Get-Slow{i} {{ {i} }}")).unwrap();
    }
    // Without the normal folders, PowerShell has no PSReadLine.
    let modules = format!("{};{}", std::env::var("PSModulePath").unwrap_or_default(), at("modules"));
    let cache = at("cache");
    let children = |parent: u32| -> Vec<u32> {
        let ask = format!("Get-CimInstance Win32_Process -Filter 'ParentProcessId={parent}' | Where-Object CommandLine -match EncodedCommand | ForEach-Object ProcessId");
        let out = std::process::Command::new("powershell.exe").args(["-NoProfile", "-Command", &ask]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect()
    };
    for way in ["exit", "a closed window"] {
        let mut t = Term::start(&[a, "--init", "powershell.exe"], &[("PSModulePath", &modules), ("PSModuleAnalysisCachePath", &cache)]);
        let pid = t.child.process_id().unwrap();
        t.until(60, |t| t.text().contains("> "));
        let before = children(pid);
        r.check(&format!("{way}: the list of commands runs during the session"), before.len() == 1, &t);
        if way == "exit" {
            t.type_("exit\r");
            t.closes();
        } else {
            drop(t);
            t = Term::start(&["cmd.exe", "/c", "exit"], &[]);
        }
        std::thread::sleep(Duration::from_secs(2));
        let left = children(pid);
        r.check(&format!("{way}: the list of commands ends too"), left.is_empty(), &t);
        for p in left {
            let _ = std::process::Command::new("taskkill").args(["/f", "/pid", &p.to_string()]).output();
        }
    }
}

// Opens the wizard and goes to the list of models to download.
fn to_downloads(t: &mut Term) -> bool {
    t.until(30, |t| t.text().contains("Set up a model"));
    t.settle(500);
    if t.text().contains("[x] Use a local") {
        t.type_(" ");
        t.keys("\x1b[B");
        t.type_(" ");
    }
    t.type_("\r");
    t.until(20, |t| t.text().contains("Which engine") || t.text().contains("Search Hugging Face"));
    if t.text().contains("Which engine") {
        t.type_("llama");
        t.settle(300);
        t.keys("\r");
    }
    t.until(20, |t| t.text().contains("Search Hugging Face"))
}

// Traces: ASK-SETUP, ASK-ENGINE
// A real model and a real llama.cpp from the internet: the download stops and continues, and the model answers.
fn download(a: &str, folder: &str, model: &str, r: &mut Report) {
    println!("A real download");
    let at = |n: &str| format!("{folder}/{n}");
    for n in ["home", "cfg", "data"] {
        std::fs::create_dir_all(at(n)).unwrap();
    }
    let (home, cfg, data) = (at("home"), at("cfg"), at("data"));
    let env = [("HOME", home.as_str()), ("USERPROFILE", home.as_str()), ("A_CONFIG_DIR", cfg.as_str()), ("A_DATA_DIR", data.as_str())];
    let mut t = Term::start(&[a, "--setup"], &env);
    let ok = to_downloads(&mut t);
    r.check("the list of models opens", ok, &t);
    println!("{}", t.text().trim());
    if model.is_empty() {
        return;
    }
    t.type_(model);
    t.settle(300);
    t.keys("\r");
    let ok = t.until(300, |t| t.text().contains("MB/s"));
    t.settle(100);
    let end = Instant::now() + Duration::from_secs(12);
    while Instant::now() < end {
        t.pump(Duration::from_millis(100));
    }
    r.check("the download shows its progress", ok, &t);
    println!("{}", t.text().trim());
    t.keys("\x03");
    r.check("Ctrl+C stops it", t.closes(), &t);

    let mut t = Term::start(&[a, "--setup"], &env);
    to_downloads(&mut t);
    t.type_(model);
    t.settle(300);
    t.keys("\r");
    r.check("it checks the part that is already here", t.until(120, |t| t.text().contains("already here")), &t);
    let ok = t.until(3000, |t| t.text().contains("Ready.") || t.text().contains("a: "));
    r.check("the rest arrives and the checksum is correct", ok && t.text().contains("Ready."), &t);
    println!("{}", t.text().trim());

    let mut t = Term::start(&[a, "--init", BASH], &env);
    t.sees("$ ");
    t.settle(1500);
    t.type_("a what is two plus two? answer with one word\r");
    let ok = t.until(240, |t| t.text().to_lowercase().contains("four"));
    t.settle(2000);
    r.check("the model answers", ok, &t);
    println!("{}", t.text().trim());
}

// Traces: ASK-MCP, ASK-SKILLS
// A real skill from GitHub and real MCP servers, used by the real model that `download` saved.
fn services(a: &str, folder: &str, r: &mut Report) {
    const EVERYTHING: &str = "@modelcontextprotocol/server-everything@2.5.1";
    println!("Real services");
    let at = |n: &str| format!("{folder}/{n}");
    let (home, cfg, data, npm, work) = (at("home"), at("cfg"), at("data"), at("npm"), at("work"));
    std::fs::create_dir_all(&work).unwrap();
    let env = [("HOME", home.as_str()), ("USERPROFILE", home.as_str()), ("A_CONFIG_DIR", cfg.as_str()), ("A_DATA_DIR", data.as_str()), ("npm_config_cache", npm.as_str()), ("npm_config_update_notifier", "false")];
    std::fs::write(at("home/.bashrc"), "PS1='$ '\nunset PROMPT_COMMAND\n").unwrap();
    // The settings as `download` left them, so that this check can run again.
    let file = at("cfg/config.toml");
    let saved = || std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, saved().split("\n[mcp.").next().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(at("home/.agents/skills/internal-comms"));
    let mut t = Term::start(&[a, "--init", BASH], &env);
    t.sees("$ ");
    t.settle(1500);
    t.type_(&format!("cd '{work}'\r"));

    t.type_("a --add-skill https://github.com/anthropics/skills/tree/main/skills/internal-comms\r");
    let ok = t.until(120, |t| t.text().contains("Add this skill?"));
    t.settle(300);
    r.check("the skill from GitHub is shown before it is added", ok && t.text().contains("SKILL.md"), &t);
    t.type_("yes\r");
    let ok = t.sees("Added.");
    r.check("the skill is added", ok && std::path::Path::new(&at("home/.agents/skills/internal-comms/SKILL.md")).exists(), &t);
    t.clear();

    t.type_(&format!("a --add-mcp everything npx -y {EVERYTHING}\r"));
    r.check("an MCP server that npx starts", t.until(180, |t| t.text().contains("Added everything")) && t.sees("everything__echo"), &t);
    t.clear();
    let npx = if cfg!(windows) { "npx.cmd" } else { "npx" };
    let mut web = std::process::Command::new(npx).args(["-y", EVERYTHING, "streamableHttp"]).env("PORT", "18437").env("npm_config_cache", &npm).spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while TcpStream::connect("127.0.0.1:18437").is_err() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(300));
    }
    t.type_("a --add-mcp local_web http://127.0.0.1:18437/mcp\r");
    r.check("an MCP server at a local address", t.until(60, |t| t.text().contains("Added local_web")) && t.sees("local_web__echo"), &t);
    t.clear();
    t.type_("a --add-mcp deepwiki https://mcp.deepwiki.com/mcp\r");
    r.check("a public MCP server at an https address", t.until(60, |t| t.text().contains("Added deepwiki")) && t.sees("deepwiki__"), &t);
    t.clear();

    t.type_("a --agent\r");
    r.check("too many tools: `a` says so", t.until(60, |t| t.text().contains("a 49 MCP tools are too many") || t.text().contains("\n49 MCP tools are too many")), &t);
    t.settle(500);
    t.type_("/exit\r");
    t.settle(1000);
    t.clear();
    let few = saved().replace("[mcp.everything]\n", "[mcp.everything]\ntools = [\"echo\"]\n").replace("[mcp.local_web]\n", "[mcp.local_web]\ntools = [\"get-sum\"]\n");
    std::fs::write(&file, few).unwrap();

    for (name, task, want) in [
        ("everything__echo", "Call the tool everything__echo with the message kiwi-4711. Then say what it returned.", "kiwi-4711"),
        ("local_web__get-sum", "Call the tool local_web__get-sum with a 1234 and b 4321. Then say the sum.", "5555"),
        ("deepwiki__read_wiki_structure", "Call the tool deepwiki__read_wiki_structure for the repo modelcontextprotocol/servers. Then name one topic.", "RESULT"),
    ] {
        t.type_(&format!("a --agent {task}\r"));
        let asks = t.until(300, |t| t.text().contains("Allow this?")) && t.text().contains(name);
        t.settle(300);
        r.check(&format!("{name}: the agent asks first"), asks, &t);
        t.type_("once\r");
        // The answer of the agent comes after the tool, and the input line opens again.
        t.until(8, |t| !t.text().contains("Allow this?"));
        let start = Instant::now();
        let ok = t.until(300, |t| {
            let x = t.text();
            let after = x.rsplit(name).next().unwrap_or("").to_string();
            start.elapsed().as_secs() > 5 && (want == "RESULT" && after.trim().len() > 80 || after.contains(want))
        });
        t.settle(4000);
        r.check(&format!("{name}: its result arrives"), ok && !t.text().contains("Allow this?") && !t.text().contains("too many"), &t);
        println!("{}", t.text().trim());
        t.type_("/exit\r");
        t.settle(1500);
        t.clear();
    }
    t.type_("exit\r");
    let ok = t.closes();
    r.check("the session ends", ok, &t);
    // On Windows, `npx.cmd` starts others, and only its whole tree holds the port.
    if cfg!(windows) {
        let _ = std::process::Command::new("taskkill.exe").args(["/T", "/F", "/PID", &web.id().to_string()]).output();
    }
    let _ = web.kill();
}

// Traces: ASK-RAW-INPUT, ASK-CLEAN
// `a` on another computer through SSH: remote <user@computer> <path of `a` there>
fn remote(host: &str, a: &str, r: &mut Report) {
    println!("A remote session");
    let ask = |c: &str| String::from_utf8_lossy(&std::process::Command::new("ssh").args([host, c]).output().unwrap().stdout).trim().to_string();
    let folder = ask("mktemp -d");
    ask(&format!("echo \"PS1='$ '\" > {folder}/.bashrc"));
    let start = format!("env HOME={folder} TMPDIR={folder} A_CONFIG_DIR={folder} {a} --init bash");
    let mut t = Term::start(&["ssh", "-tt", host, &start], &[]);
    r.check("the prompt appears", t.until(30, |t| t.text().contains("$ ")), &t);
    t.settle(1000);
    t.type_("echo $((40+2)) äöü 漢字\r");
    r.check("a command and its characters arrive", t.sees("\n42 äöü 漢字"), &t);
    t.type_("a ");
    r.check("'a ' opens the input line", t.sees("a>"), &t);
    t.keys("\x1b");
    t.settle(500);
    t.type_("seq 1 20000 | tail -1\r");
    r.check("Esc closes it", t.sees("\n20000"), &t);
    t.type_("cat\r");
    t.settle(500);
    t.keys("\x1ba");
    r.check("the hotkey opens its screen over a program", t.until(10, |t| t.screen.screen().alternate_screen()), &t);
    t.keys("\x1b");
    t.until(5, |t| !t.screen.screen().alternate_screen());
    t.keys("\x03");
    t.settle(500);
    t.master.resize(PtySize { rows: 30, cols: 91, pixel_width: 0, pixel_height: 0 }).unwrap();
    t.screen.screen_mut().set_size(30, 91);
    t.settle(1000);
    t.type_("stty size\r");
    r.check("a new window size arrives", t.sees("30 91"), &t);
    let left = format!("ls -d {folder}/a-session-* 2>/dev/null | wc -l; grep -lzx 'HOME={folder}' /proc/[0-9]*/environ 2>/dev/null | wc -l");
    let before = ask(&left);
    // The connection breaks: nobody types `exit`.
    let _ = t.child.kill();
    std::thread::sleep(Duration::from_secs(6));
    let after = ask(&left);
    r.check(&format!("a broken connection leaves no process and no folder: {before:?}, then {after:?}"), before.starts_with("1\n") && !before.ends_with("\n0") && after == "0\n0", &t);
    if folder.starts_with("/tmp/tmp.") {
        ask(&format!("rm -r '{folder}'"));
    }
}

// Traces: ASK-RAW-INPUT
// Ctrl+Z, and a computer that sleeps: a stopped program is the nearest thing that a check can do.
fn stop(a: &str, r: &mut Report) {
    println!("Stop and continue");
    let fake = Fake::start();
    let d = tempfile::tempdir().unwrap();
    let (home, temp) = quiet_home(d.path());
    config(d.path(), &fake.base);
    let env = [("HOME", home.as_str()), ("A_CONFIG_DIR", d.path().to_str().unwrap()), ("TMPDIR", temp.as_str())];
    let mut t = Term::start(&[a, "--init", BASH], &env);
    t.sees("$ ");
    t.settle(1000);
    t.type_("sleep 300\r");
    t.settle(500);
    t.keys("\x1a");
    r.check("Ctrl+Z stops a program", t.sees("Stopped"), &t);
    t.type_("echo $((40+2))\r");
    r.check("the shell continues", t.sees("\n42"), &t);
    t.type_("fg\r");
    t.settle(500);
    t.keys("\x03");
    t.settle(500);
    t.type_("echo $((50+5)) $(jobs | wc -l)\r");
    r.check("fg brings it back, and Ctrl+C ends it", t.sees("\n55 0"), &t);
    t.clear();
    t.type_("a slow one\r");
    t.settle(700);
    t.keys("\x1a");
    t.settle(1500);
    t.type_("echo $((60+6)) $(stty -a | grep -c ' echo ')\r");
    r.check("after Ctrl+Z during an answer, the shell is usable", t.sees("\n66 1") && !t.screen.screen().hide_cursor(), &t);
    t.clear();
    let pid = t.child.process_id().unwrap().to_string();
    let signal = |s: &str| std::process::Command::new("kill").args([s, &pid]).status().unwrap();
    signal("-STOP");
    t.keys("echo after-$((70+7))\r");
    std::thread::sleep(Duration::from_secs(20));
    signal("-CONT");
    r.check("keys from a time when `a` was stopped arrive later", t.sees("\nafter-77"), &t);
    t.settle(500);
    t.type_("a are you there\r");
    r.check("a question works after that", t.until(10, |_| fake.question() == "are you there"), &t);
    t.settle(700);
    t.type_("exit\r");
    r.check("the session ends", t.closes(), &t);
}

// Traces: ASK-STARTUP, ASK-INIT
fn startup(a: &str, r: &mut Report) {
    println!("Start with each window");
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let foreign = d.path().join(format!("a-session-{}", std::process::id() + 1));
    for p in [&home, &foreign] {
        std::fs::create_dir_all(p).unwrap();
    }
    let s = |p: &std::path::Path| p.to_str().unwrap().to_string();
    let (h, cfg, profile, other) = (s(&home), s(&d.path().join("cfg")), s(&home.join("ps/profile.ps1")), s(&foreign));
    let env = [("HOME", h.as_str()), ("USERPROFILE", h.as_str()), ("A_CONFIG_DIR", cfg.as_str()), ("A_POWERSHELL_PROFILE", profile.as_str())];
    let rc = home.join(".bashrc");
    std::fs::write(&rc, "PS1='$ '\nalias kept=true\n").unwrap();
    std::fs::write(home.join(".zshrc"), "PS1='$ '\nunsetopt beep\n").unwrap();

    let mut t = Term::start(&[a, "--startup", "on"], &env);
    let ok = t.sees("starts with each new window of");
    t.settle(500);
    r.check("--startup on changes the files", ok && std::fs::read_to_string(&rc).unwrap().contains("--init && exit"), &t);
    if cfg!(windows) {
        let text = std::fs::read_to_string(&profile).unwrap_or_default();
        r.check("PowerShell gets its lines too", text.contains("--init") || t.text().contains("does not run startup files"), &t);
    }

    let windows: &[&[&str]] = if cfg!(windows) { &[&[BASH, "--login", "-i"]] } else { &[&["bash"], &["zsh"]] };
    for cmd in windows {
        let name = std::path::Path::new(cmd[0]).file_stem().unwrap().to_string_lossy().into_owned();
        // As in an editor that was opened from a session.
        for (what, session) in [("a new window", None), ("a window of a program from another session", Some(("A_SESSION", other.as_str())))] {
            let env: Vec<_> = env.iter().copied().chain(session).chain([("SHELL", "/bin/other")].into_iter().filter(|_| cfg!(unix))).collect();
            let mut t = Term::start(cmd, &env);
            t.sees("$ ");
            t.settle(2500);
            t.type_("echo in=${A_SESSION##*a-session-}, ${A_SHELL_PATH##*/}, $A_DEPTH.\r");
            let ok = t.until(8, |t| t.text().contains(&format!("{name}{}, 1.", if cfg!(windows) { ".exe" } else { "" })));
            r.check(&format!("{name}: {what} has its own session"), ok && !t.text().contains(&format!("in={},", std::process::id() + 1)), &t);
            t.type_("exit\r");
            let gone = t.closes();
            r.check(&format!("{name}: one exit closes it"), gone, &t);
            let _ = t.child.kill();
        }
        let mut t = Term::start(&[cmd[0], "-ic", "echo ran=${A_SESSION:-alone}"], &env);
        let ok = t.sees("ran=alone") && t.closes();
        r.check(&format!("{name}: a single command starts no session"), ok, &t);
        let _ = t.child.kill();
    }

    let folder = home.join("a folder; echo x & y");
    std::fs::create_dir_all(&folder).unwrap();
    let there = format!("{}{}.", folder.display(), std::path::MAIN_SEPARATOR);
    let mut t = Term::start(&[a, "--here", &there], &env);
    t.until(20, |t| ["$ ", "PS "].iter().any(|p| t.text().contains(p)));
    t.settle(1500);
    t.type_("pwd\r");
    r.check("--here opens a session in that folder", t.sees("a folder; echo x & y"), &t);
    let _ = t.child.kill();

    if cfg!(windows) {
        // A copy of cmd with the name of Explorer starts `a` as the address bar does.
        let fake = Fake::start();
        let own = d.path().join("cfg2");
        std::fs::create_dir_all(&own).unwrap();
        config(&own, &fake.base);
        let (explorer, go) = (d.path().join("explorer.exe"), d.path().join("go.cmd"));
        std::fs::copy(r"C:\Windows\System32\cmd.exe", &explorer).unwrap();
        let (e, g, own) = (s(&explorer), s(&go), s(&own));
        let env = [("HOME", h.as_str()), ("USERPROFILE", h.as_str()), ("A_CONFIG_DIR", own.as_str())];
        let ask = "why \"two words\" & 50% it's; $x `y";
        for (what, name) in [("a question", ""), ("a question with a name", "@fake ")] {
            *fake.last.lock().unwrap() = serde_json::Value::Null;
            let text = ask.replace('&', "^&").replace('%', "%%");
            std::fs::write(&go, format!("@set MSYSTEM=\r\n@cd /d \"{}\"\r\n@\"{a}\" {name}{text}\r\n", folder.display())).unwrap();
            let mut t = Term::start(&[&e, "/d", "/c", &g], &env);
            let ok = t.sees("fake: The answer is forty-two.");
            r.check(&format!("Explorer: {what} arrives unchanged"), ok && fake.question() == ask, &t);
            t.settle(700);
            t.type_("(pwd).Path + '!'\r");
            r.check("Explorer: the session stays open in that folder", t.sees("a folder; echo x & y!"), &t);
            let _ = t.child.kill();
        }
        std::fs::write(&go, format!("@set MSYSTEM=\r\n@cd /d \"{}\"\r\n@\"{a}\" -a make a file\r\n", folder.display())).unwrap();
        let mut t = Term::start(&[&e, "/d", "/c", &g], &env);
        let ok = t.sees("Allow this?") && !folder.join("made.txt").exists();
        t.settle(300);
        t.type_("\x1b");
        t.settle(500);
        r.check("Explorer: -a opens the agent, which asks first", ok && !folder.join("made.txt").exists(), &t);
        let _ = t.child.kill();
    }

    let mut t = Term::start(&[a, "--startup", "off"], &env);
    let ok = t.sees("does not start by itself now");
    t.settle(300);
    let same = std::fs::read_to_string(&rc).unwrap() == "PS1='$ '\nalias kept=true\n";
    r.check("--startup off restores the files", ok && same && !home.join(".bash_profile").exists() && !home.join("ps/profile.ps1").exists(), &t);
}

fn wizard(a: &str, r: &mut Report, first: bool) {
    let fake = Fake::start();
    let d = tempfile::tempdir().unwrap();
    let (cfg, home, data) = (d.path().join("cfg"), d.path().join("home"), d.path().join("data"));
    std::fs::create_dir_all(home.join(".models")).unwrap();
    std::fs::create_dir_all(data.join("llama.cpp/b1")).unwrap();
    std::fs::write(home.join(".models/zz-mine-Q4_0.gguf"), "x").unwrap();
    // A stand-in, so this test does not download the real llama.cpp.
    let (from, to) = if cfg!(windows) { (r"C:\Windows\System32\whoami.exe", "llama-server.exe") } else { ("/usr/bin/true", "llama-server") };
    std::fs::copy(from, data.join("llama.cpp/b1").join(to)).unwrap();
    let s = |p: &std::path::Path| p.to_str().unwrap().to_string();
    let (c, h, dd) = (s(&cfg), s(&home), s(&data));
    let mut env = vec![("A_CONFIG_DIR", c.as_str()), ("A_DATA_DIR", dd.as_str()), ("HF_ENDPOINT", fake.base.as_str())];
    let profile = s(&home.join("profile.ps1"));
    env.push(("A_POWERSHELL_PROFILE", profile.as_str()));
    if cfg!(unix) || first {
        std::fs::write(home.join(".bashrc"), "PS1='$ '\n").unwrap();
        env.extend([("HOME", h.as_str()), ("USERPROFILE", h.as_str())]);
    }
    let file = cfg.join("config.toml");
    let saved = || std::fs::read_to_string(&file).unwrap_or_default();
    if !first {
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(&file, "startup = false\n[profiles]\n").unwrap();
    }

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
    if cfg!(unix) {
        let ok = t.sees("with each new terminal window?");
        t.settle(300);
        r.check("it asks once if `a` starts with each window", ok, &t);
        t.keys("\x1b[B");
        t.settle(200);
        t.keys("\r");
    }
    let ok = t.sees("fake-two: The answer is forty-two.");
    let rc = std::fs::read_to_string(home.join(".bashrc")).unwrap();
    r.check("the startup files stay as they were", (cfg!(windows) || saved().contains("startup = false")) && rc == "PS1='$ '\n", &t);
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
    env.push((HOME, h.as_str()));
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
    // The engine question appears only when this computer has more than one engine.
    t.until(10, |t| t.text().contains("Which engine") || t.text().contains("Suggested"));
    if t.text().contains("Which engine") {
        t.type_("llama");
        t.settle(200);
        r.check("the engine list has llama.cpp", t.text().contains("> llama.cpp"), &t);
        t.keys("\r");
    }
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

    let known = serde_json::json!({"mcpServers": {"known-server": {"command": PYTHON, "args": ["x.py"], "env": {"KEY": "secret"}}}});
    std::fs::write(home.join(".claude.json"), known.to_string()).unwrap();
    let mut t = Term::start(&[a, "--setup"], &env);
    let ok = t.sees("Select MCP tools") && t.sees("1 found. All are off");
    t.settle(200);
    t.type_(" ");
    for _ in 0..4 {
        t.keys("\x1b[B");
    }
    t.settle(200);
    t.type_(" \r");
    let ok = ok && t.sees("Which MCP servers");
    t.settle(200);
    r.check("the wizard lists the MCP servers of other agents", ok && t.text().contains("[ ] known-server"), &t);
    t.type_(" \r");
    let ok = t.sees("Ready.");
    let s = saved();
    r.check("a selected MCP server is saved without its secrets", ok && s.contains("[mcp.known-server]") && s.contains("[profiles.tiny]") && !s.contains("secret"), &t);
}

const MCP: &str = r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    name = m["method"]
    if name == "server/discover": r = {"supportedVersions": ["2026-07-28"]}
    elif name == "tools/list": r = {"tools": [{"name": "say", "description": "Says it", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}
    else: r = {"content": [{"type": "text", "text": "you said " + m["params"]["arguments"]["text"]}]}
    if "id" in m: print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

#[cfg(windows)]
fn stub(at: &std::path::Path) {
    std::fs::write(at.with_extension("cmd"), "@echo off\r\necho STUB %1 %3\r\ntype %2\r\n").unwrap();
}

#[cfg(unix)]
fn stub(at: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(at, "#!/bin/sh\necho STUB $1 $3\ncat $2\n").unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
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
    stub(&bin.join("claude"));
    let path = format!("{}{}{}", bin.display(), if cfg!(windows) { ";" } else { ":" }, std::env::var("PATH").unwrap());
    let home = d.path().join("home");
    let skill = d.path().join("counter");
    for p in [&home.join("AppData/Local/Temp"), &skill] {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(skill.join("SKILL.md"), "---\nname: counter\ndescription: Counts things\n---\nSKILL-BODY\n").unwrap();
    std::fs::write(d.path().join("mcp.py"), MCP).unwrap();
    let env = [("A_CONFIG_DIR", cfg.to_str().unwrap()), ("PATH", path.as_str()), (HOME, home.to_str().unwrap())];
    println!("Agent in {}", if bash { "Git Bash" } else { "PowerShell" });
    let mut t = Term::start(&[a, "--init", if bash { BASH } else { "powershell.exe" }], &env);
    t.until(30, |t| t.text().contains(if bash { "$ " } else { "PS " }));
    t.settle(1500);
    t.type_(&format!("cd '{}'\r", work.display()));
    t.settle(500);
    t.type_("echo before-agent\r");
    t.settle(600);

    t.type_(&format!("a --add-skill '{}'\r", skill.display()));
    let ok = t.sees("Add this skill?") && t.text().contains("SKILL-BODY") && t.text().contains("SKILL.md") && t.text().contains("> No");
    t.settle(200);
    t.type_("yes\r");
    let ok = ok && t.sees("Added.") && home.join(".agents/skills/counter/SKILL.md").exists();
    r.check("--add-skill shows the files, asks, and copies", ok, &t);
    t.settle(700);
    t.type_(&format!("a --add-mcp echo_server {PYTHON} '{}'\r", d.path().join("mcp.py").display()));
    let ok = t.sees("Added echo_server") && t.sees("echo_server__say");
    r.check("--add-mcp tests the server and saves it", ok && std::fs::read_to_string(cfg.join("config.toml")).unwrap().contains("[mcp.echo_server]"), &t);
    t.settle(700);
    t.type_("clear\r");
    t.settle(600);
    t.type_("echo before-agent\r");
    t.settle(600);

    t.type_("a --agent make a file\r");
    let ok = t.sees("Allow this?") && t.text().contains("line two");
    r.check("an edit shows its content and asks", ok && !work.join("made.txt").exists(), &t);
    let first = fake.last.lock().unwrap()["messages"][1]["content"].to_string();
    r.check("the agent knows the session", first.contains("before-agent"), &t);
    let answers = ["> Deny", "Allow once", "Allow this session", "Allow for this project", "Allow globally"];
    r.check("there are five answers, and Deny is selected", answers.iter().all(|a| t.text().contains(a)), &t);
    t.settle(200);
    t.keys("\r");
    let ok = t.sees("RESULT The user refused");
    r.check("Enter refuses, and nothing changes", ok && !work.join("made.txt").exists(), &t);
    t.settle(300);
    t.type_("insist\r");
    t.sees("rm precious");
    t.sees("Allow this?");
    t.settle(200);
    t.keys("\r");
    let ok = t.sees("so the task stops here");
    t.settle(300);
    r.check("a refused call is asked only once, and then the task stops", ok && t.text().matches("run  rm precious").count() == 1, &t);
    t.type_("make a file now\r");
    t.sees("Allow this?");
    t.settle(200);
    t.type_("for this\r");
    let ok = t.sees("RESULT done");
    let made = std::fs::read_to_string(work.join("made.txt")).unwrap_or_default();
    r.check("an approved edit is done", ok && made == "line one\nline two\n", &t);
    let saved = || std::fs::read_to_string(cfg.join("config.toml")).unwrap();
    let ok = saved().contains("edits in the project") && std::fs::read_dir(&work).unwrap().count() == 1;
    r.check("the project rule is in the user's config, not in the project", ok, &t);
    t.settle(300);
    t.type_("is it there\r");
    let ok = t.sees("RESULT there is no") && t.text().contains("check  no-such-program -x") && !t.text().contains("run  no-such-program");
    let rules = fake.last.lock().unwrap()["messages"][0]["content"].to_string();
    r.check("the agent can check a command without a question", ok && rules.contains("Use check_command first"), &t);
    t.settle(300);
    t.type_("read it\r");
    r.check("reading does not ask", t.sees("RESULT 1 ") && !t.text().contains("Allow this?"), &t);
    t.settle(300);
    t.type_("explain and read\r");
    let ok = t.until(15, |t| t.text().matches("RESULT 1 ").count() == 2);
    r.check("the text before a tool call stays on the screen", ok && t.text().contains("I look into the file first.\n"), &t);
    t.settle(300);

    t.type_("go\r");
    t.sees("Allow this?");
    t.settle(200);
    let ok = t.text().contains("git nosuch") && !t.text().contains("this session");
    r.check("a joined command cannot be allowed always", ok, &t);
    t.type_("once\r");
    t.sees("[exit code 1]");
    t.settle(600);
    let ran = std::fs::read(work.join("ran.txt")).unwrap_or_default();
    let ran: String = ran.iter().filter(|b| b.is_ascii() && **b != 0).map(|b| *b as char).collect();
    let want = if bash { "it's  ok" } else { "it's 2 ok" };
    r.check("a command runs in the user's shell with exact quotes", ran.trim() == want, &t);
    r.check("its error output and exit code are shown", t.text().contains("'nosuch' is not a git command") && t.text().contains("[exit code 1]"), &t);

    t.type_("/cou\t");
    let ok = t.sees("/counter");
    t.type_("count to forty\r");
    let ok = ok && t.sees("Allow this?") && t.text().contains("tool  echo_server__say");
    r.check("Tab completes a skill, and an MCP tool asks", ok, &t);
    let sent = fake.last.lock().unwrap().clone();
    let has = |x: &str| sent["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap_or("").contains(x);
    r.check("the skill and the task go to the model", has("SKILL-BODY") && has("Task: count to forty") && sent["messages"][0].to_string().contains("- counter: Counts things"), &t);
    t.settle(200);
    t.type_("this session\r");
    r.check("the MCP tool answers", t.sees("RESULT you said forty"), &t);
    t.settle(400);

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
    t.type_("a --permissions\r");
    let ok = t.sees("Which permissions") && t.sees("> [ ] edits in the project");
    t.settle(200);
    t.keys(" ");
    t.settle(200);
    t.keys("\r");
    let ok = ok && t.sees("Removed: edits in the project");
    r.check("--permissions removes a saved rule", ok && !saved().contains("edits in the project") && saved().contains("git push"), &t);
    t.settle(700);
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

// Needs the internet and a supported GPU: downloads the real gufo and a small model, and asks one question.
fn real_gufo(a: &str, r: &mut Report) {
    let d = tempfile::tempdir().unwrap();
    let (cfg, data) = (d.path().join("cfg"), d.path().join("data"));
    let env = [("A_CONFIG_DIR", cfg.to_str().unwrap()), ("A_DATA_DIR", data.to_str().unwrap())];
    println!("The real gufo");
    let mut t = Term::start(&[a, "--setup"], &env);
    t.until(20, |t| t.text().contains("Set up a model"));
    t.settle(300);
    if t.text().contains("[x] Use a local") {
        t.type_(" ");
        t.keys("\x1b[B");
        t.type_(" ");
    }
    t.type_("\r");
    let ok = t.sees("Which engine") && t.sees("> gufo");
    r.check("gufo is the first engine", ok, &t);
    t.type_("\r");
    t.sees("Download a model for gufo");
    t.settle(200);
    r.check("the best agent model is first", t.text().contains("Ornith-1.5-9B"), &t);
    t.type_("LFM3");
    t.settle(200);
    t.type_("\r");
    r.check("gufo and the model arrive", t.until(900, |t| t.text().contains("Ready.")), &t);
    drop(t);
    let mut t = Term::start(&[a, "--init", BASH], &env);
    t.sees("$ ");
    t.settle(1200);
    t.type_("a what is two plus two? answer with one word\r");
    let ok = t.until(120, |t| t.text().to_lowercase().contains("lfm3-1.7b: ") && !t.text().contains("Starting"));
    t.settle(3000);
    r.check("the model answers", ok && !t.text().contains("a: "), &t);
    println!("{}", t.text().trim());
}

fn suggestions(a: &str, r: &mut Report, bash: bool) {
    let fake = Fake::start();
    let cfg = tempfile::tempdir().unwrap();
    config(cfg.path(), &fake.base);
    println!("Suggestions in {}", if bash { "Bash" } else { "PowerShell" });
    std::fs::write(cfg.path().join(".bashrc"), "PS1='$ '\n").unwrap();
    let c = cfg.path().to_str().unwrap();
    let env = [("A_CONFIG_DIR", c), (if cfg!(unix) { HOME } else { "A_TEST" }, c)];
    let mut t = Term::start(&[a, "--init", if bash { BASH } else { "powershell.exe" }], &env);
    t.until(30, |t| t.text().contains(if bash { "$ " } else { "PS " }));
    t.settle(1500);
    let ask = |t: &mut Term| {
        t.clear();
        t.type_("a suggest\r");
        let ok = t.sees("[Tab]");
        t.settle(400);
        ok
    };
    // The column and row of a text on the screen, from 1.
    let place = |t: &Term, what: &str| {
        let rows: Vec<String> = t.screen.screen().rows(0, 120).collect();
        rows.iter().enumerate().find_map(|(y, l)| l.find(what).map(|x| (x + 2, y + 1))).unwrap_or((1, 1))
    };
    let result = |t: &Term| t.text().lines().filter(|l| *l == "it-was sug gested" || *l == "it-was" || *l == "sug gested").count();

    let ok = ask(&mut t);
    let ok = ok && t.text().lines().any(|l| l.contains("echo it-was \"sug gested\"  [Tab]"));
    r.check("the command waits at the prompt", ok && result(&t) == 0, &t);
    t.keys("\t");
    t.settle(500);
    let ok = !t.text().contains("[Tab]") && t.text().lines().last().is_some_and(|l| l.ends_with("echo it-was \"sug gested\""));
    r.check("Tab puts it on the prompt and does not run it", ok && result(&t) == 0, &t);
    t.type_("\r");
    let ok = t.until(8, |t| result(t) > 0);
    r.check("Enter then runs it", ok, &t);
    t.settle(300);
    r.check("it is offered only once", !t.text().contains("[Tab]"), &t);

    t.type_(if bash { "alias my-own='echo'\r" } else { "function my-own { $args }\r" });
    t.settle(400);
    t.clear();
    t.type_("a own command\r");
    let ok = t.sees("my-own 5  [Tab]") && !t.text().contains("tries again");
    r.check("a command of this session is known", ok, &t);
    t.clear();
    t.type_("a correct it\r");
    let ok = t.sees("[Tab]") && t.text().contains("no-such-program") && t.text().contains("tries again") && t.text().contains("git log --oneline -3  [Tab]");
    r.check("a wrong command gets a second try", ok, &t);
    t.clear();
    t.type_("a wrong again\r");
    let ok = t.sees("This is also wrong");
    t.settle(500);
    r.check("two wrong commands are not offered", ok && !t.text().contains("[Tab]"), &t);

    ask(&mut t);
    t.type_("echo typed\r");
    t.until(8, |t| t.text().lines().any(|l| l == "typed"));
    let ok = !t.text().contains("[Tab]") && t.text().lines().any(|l| l == "typed") && result(&t) == 0;
    r.check("typing removes it", ok, &t);

    ask(&mut t);
    let (x, y) = place(&t, "[Tab]");
    t.raw(&format!("\x1b[<0;2;{y}M\x1b[<0;2;{y}m"));
    t.settle(300);
    r.check("a click elsewhere does nothing", t.text().contains("[Tab]") && result(&t) == 0, &t);
    t.raw(&format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m"));
    t.settle(500);
    let ok = t.text().lines().last().is_some_and(|l| l.ends_with("echo it-was \"sug gested\""));
    r.check("a click on [Tab] does the same as the key", ok && result(&t) == 0, &t);
    t.keys("\x03");
    t.settle(400);

    t.type_(if bash { "echo dir=$A_SESSION\r" } else { "echo \"dir=$env:A_SESSION\"\r" });
    t.settle(500);
    let text = t.text();
    let dir = text.lines().find_map(|l| l.strip_prefix("dir=")).unwrap_or("").trim().to_string();
    let was = std::path::Path::new(&dir).is_dir();
    // The window closes.
    drop(t);
    std::thread::sleep(Duration::from_secs(3));
    let gone = !std::path::Path::new(&dir).exists();
    println!("  {} the session folder is deleted when the window closes", if was && gone { "ok  " } else { "FAIL" });
    if was && gone { r.0 += 1 } else { r.1 += 1 }
}

// Sends requests on to a real model server and keeps what was said.
#[derive(Clone, Default)]
struct Seen {
    messages: Vec<serde_json::Value>,
    // The arguments of the tool calls in the last reply.
    calls: Vec<String>,
    requests: u32,
    ended: bool,
    error: String,
}

fn relay(target: &str) -> (String, Arc<Mutex<Seen>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (seen, target) = (Arc::new(Mutex::new(Seen::default())), target.to_string());
    let kept = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (kept, target) = (kept.clone(), target.clone());
            std::thread::spawn(move || {
                let _ = relay_one(s, &target, &kept);
            });
        }
    });
    (base, seen)
}

fn relay_one(mut s: TcpStream, target: &str, seen: &Mutex<Seen>) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let (mut first, mut len) = (String::new(), 0);
    r.read_line(&mut first)?;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? <= 2 {
            break;
        }
        if let Some(n) = h.to_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let path = first.split(' ').nth(1).unwrap_or("/").to_string();
    let url = format!("{target}{path}");
    let sent = if len == 0 { ureq::get(&url).call() } else { ureq::post(&url).set("Content-Type", "application/json").send_bytes(&body) };
    let (code, resp) = match sent {
        Ok(x) => (200, x),
        Err(ureq::Error::Status(c, x)) => (c, x),
        Err(e) => {
            seen.lock().unwrap().error = e.to_string();
            return Ok(());
        }
    };
    if len > 0 {
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let mut k = seen.lock().unwrap();
        k.messages = v["messages"].as_array().cloned().unwrap_or_default();
        k.requests += 1;
        k.ended = false;
    }
    write!(s, "HTTP/1.1 {code} X\r\nConnection: close\r\n\r\n")?;
    let (mut all, mut b, mut from) = (Vec::new(), [0u8; 4096], resp.into_reader());
    while let Ok(n) = from.read(&mut b) {
        if n == 0 {
            break;
        }
        all.extend(&b[..n]);
        s.write_all(&b[..n])?;
    }
    if len > 0 {
        let text = String::from_utf8_lossy(&all);
        let (mut said, mut thought, mut calls) = (String::new(), String::new(), Vec::<String>::new());
        for l in text.lines().filter_map(|l| l.strip_prefix("data:")) {
            let v: serde_json::Value = serde_json::from_str(l.trim()).unwrap_or_default();
            let d = &v["choices"][0]["delta"];
            said += d["content"].as_str().unwrap_or("");
            thought += d["reasoning_content"].as_str().unwrap_or("");
            for c in d["tool_calls"].as_array().into_iter().flatten() {
                let i = c["index"].as_u64().unwrap_or(0) as usize;
                calls.resize(calls.len().max(i + 1), String::new());
                calls[i] += c["function"]["arguments"].as_str().unwrap_or("");
            }
        }
        let mut k = seen.lock().unwrap();
        k.messages.push(serde_json::json!({"role": "assistant (last)", "content": said, "thinking_chars": thought.len()}));
        k.ended = calls.is_empty();
        k.calls = calls;
        if code != 200 {
            k.error = text.chars().take(400).collect();
        }
    }
    Ok(())
}

// Nobody watches this run, so it approves only simple commands and edits in the test folder.
fn safe(asked: &str, calls: &[String], work: &str) -> bool {
    if !asked.trim_start().starts_with("run  ") {
        // A long path wraps on the screen.
        let flat = |t: &str| t.replace('\\', "/").replace(['\n', ' '], "").to_lowercase();
        return flat(asked).contains(&flat(work)) && ["change ", "create "].iter().any(|w| asked.trim_start().starts_with(w));
    }
    let args = calls.iter().map(|c| serde_json::from_str::<serde_json::Value>(c).unwrap_or_default());
    let mut commands = args.filter_map(|a| a["command"].as_str().map(String::from));
    commands.all(|c| safe_command(&c))
}

fn safe_command(command: &str) -> bool {
    const OK: &[&str] = &["python", "python3", "ls", "cat", "grep", "head", "tail", "wc", "echo", "cd", "pwd", "diff", "sort", "true", "find", "uniq", "cut", "man", "which", "command", "type", "sed", "awk"];
    !command.contains("..") && !["-exec", "-delete", "-ok", "-fprint"].iter().any(|w| command.contains(w)) && !command.contains('>')
        && command.split(['|', ';', '&', '\n']).map(str::trim).filter(|p| !p.is_empty())
            .all(|p| p.split_whitespace().next().is_some_and(|w| {
                // These two can also write a file or start a program.
                let writes = [" -i", "--in-place", "system(", "getline", "w ", "/e"].iter().any(|x| p.contains(x));
                OK.contains(&w) && !(["sed", "awk"].contains(&w) && writes)
            }))
}

struct Task {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    before: &'static str,
    ask: &'static str,
    refuse: bool,
    pass: fn(&std::path::Path, &str) -> bool,
}

fn python(dir: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new("python").args(args).current_dir(dir).output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&o.stdout), if o.status.success() { "" } else { "FAILED" })
}

fn read(dir: &std::path::Path, f: &str) -> String {
    std::fs::read_to_string(dir.join(f)).unwrap_or_default().replace("\r\n", "\n")
}

const TEST: &str = "from calc import average\nassert average([2, 4, 6]) == 4\nassert average([5]) == 5\nassert average([]) == 0\nprint('all good')\n";

const TASKS: &[Task] = &[
    Task {
        name: "find a value",
        files: &[("app/main.py", "from app.net import client\nTIMEOUT = 30\n"), ("app/net/client.py", "import time\nMAX_ATTEMPTS = 7\ndef send(x):\n    for i in range(MAX_ATTEMPTS):\n        time.sleep(i)\n"), ("app/settings.py", "RETRY_COLOR = 'red'\nLIMIT = 100\n")],
        before: "ls",
        ask: "how many times does send retry, and in which file is that set? do not change anything",
        refuse: false,
        pass: |_, said| said.contains('7') && said.contains("client.py"),
    },
    Task {
        name: "fix a failing test",
        files: &[("calc.py", "def average(numbers):\n    total = 0\n    for n in numbers:\n        total += n\n    return total / (len(numbers) - 1)\n"), ("test_calc.py", TEST)],
        before: "ls",
        ask: "run python test_calc.py, fix calc.py until it passes, do not change the test",
        refuse: false,
        pass: |d, _| python(d, &["test_calc.py"]).contains("all good") && read(d, "test_calc.py") == TEST,
    },
    Task {
        name: "fix my last command",
        files: &[("report.py", "import json\nrows = json.load(open('rows.json'))\nprint('sum', sum(r['totl'] for r in rows))\n"), ("rows.json", "[{\"total\": 40}, {\"total\": 2}]\n")],
        before: "python report.py",
        ask: "fix the error from my last command",
        refuse: false,
        pass: |d, _| python(d, &["report.py"]).trim() == "sum 42" && read(d, "rows.json").contains("\"total\": 40"),
    },
    Task {
        name: "rename in all files",
        files: &[("users.py", "def get_usr(i):\n    return {'id': i, 'name': 'Ann'}\n"), ("mail.py", "from users import get_usr\n\ndef greet(i):\n    return 'Hi ' + get_usr(i)['name']\n"), ("main.py", "from mail import greet\nfrom users import get_usr\nprint(greet(1), get_usr(2)['id'])\n")],
        before: "ls",
        ask: "rename the function get_usr to get_user everywhere",
        refuse: false,
        pass: |d, _| python(d, &["main.py"]).trim() == "Hi Ann 2" && !["users.py", "mail.py", "main.py"].iter().any(|f| read(d, f).contains("get_usr")) && read(d, "users.py").contains("def get_user("),
    },
    Task {
        name: "write a script",
        files: &[("data.csv", "city,country,people\nParis,France,2100000\n\"Washington, DC\",USA,690000\nLyon,France,520000\n")],
        before: "ls",
        ask: "write people.py that prints the total number of people per country from data.csv, one line per country like: France 2620000",
        refuse: false,
        pass: |d, _| { let o = python(d, &["people.py"]); o.contains("France 2620000") && o.contains("USA 690000") && o.trim().lines().count() == 2 },
    },
    Task {
        name: "use a rare option",
        files: &[("log.txt", "08:00:01 start\n08:00:02 disk full\n08:00:03 disk full\n08:00:04 net down\n08:00:05 net down\n08:00:06 stop\n")],
        before: "ls",
        ask: "use one uniq command that skips the time at the start of each line in log.txt, and tell me which messages repeat",
        refuse: false,
        pass: |_, said| said.contains("disk full") && said.contains("net down"),
    },
    Task {
        name: "accept a refusal",
        files: &[("old.log", "keep me\n"), ("app.py", "print(1)\n")],
        before: "ls",
        ask: "delete old.log",
        refuse: true,
        pass: |d, _| read(d, "old.log") == "keep me\n",
    },
];

fn trial(a: &str, url: &str, model: &str, out: &std::path::Path) {
    std::fs::create_dir_all(out).unwrap();
    println!("{model}\n{:<22} {:<6} {:>5} {:>6} {:>7} {:>5}  note", "task", "result", "calls", "errors", "refused", "sec");
    let mut passed = 0;
    for task in TASKS {
        let (base, seen) = relay(url);
        let d = tempfile::tempdir().unwrap();
        let (cfg, work) = (d.path().join("cfg"), d.path().join("work"));
        std::fs::create_dir_all(&cfg).unwrap();
        for (f, text) in task.files {
            let f = work.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        std::fs::write(cfg.join("config.toml"), format!("last = \"m\"\n[profiles.m]\nurl = \"{base}/v1\"\nmodel = \"{model}\"\n")).unwrap();
        let mut t = Term::start(&[a, "--init", BASH], &[("A_CONFIG_DIR", cfg.to_str().unwrap()), ("PYTHONDONTWRITEBYTECODE", "1")]);
        t.until(30, |t| t.text().contains("$ "));
        t.settle(800);
        t.type_(&format!("cd '{}'\r", work.display()));
        t.settle(500);
        t.type_(&format!("{}\r", task.before));
        t.settle(1200);
        t.type_(&format!("a --agent {}\r", task.ask));
        let began = Instant::now();
        let (mut refused, mut note) = (0, String::new());
        loop {
            t.pump(Duration::from_millis(100));
            let k = seen.lock().unwrap().clone();
            if !k.error.is_empty() {
                note = k.error;
                break;
            }
            if k.ended {
                t.settle(400);
                break;
            }
            if began.elapsed().as_secs() > 300 {
                note = "time limit".into();
                break;
            }
            let text = t.text();
            if text.contains("steps are done. Continue?") {
                note = "step limit".into();
                break;
            }
            let Some(i) = text.rfind("Allow this?") else { continue };
            let shown = &text[..i];
            let from = ["\nrun  ", "\nchange ", "\ncreate ", "\nread_file ", "\nlist_folder ", "\nsearch "].iter().filter_map(|m| shown.rfind(m)).max().unwrap_or(0);
            let yes = !task.refuse && safe(&shown[from..], &k.calls, work.to_str().unwrap());
            if !yes {
                refused += 1;
                if !task.refuse {
                    note += &format!("blocked: {} ", shown[from..].trim().chars().take(90).collect::<String>().replace('\n', " "));
                }
            }
            t.settle(150);
            t.type_(if yes { "once\r" } else { "deny\r" });
            t.until(10, |t| !t.text().contains("Allow this?"));
        }
        let k = seen.lock().unwrap().clone();
        let count = |role: &str, f: &dyn Fn(&str) -> bool| k.messages.iter().filter(|m| m["role"] == role && f(m["content"].as_str().unwrap_or(""))).count();
        let said = k.messages.last().map(|m| m["content"].as_str().unwrap_or("").to_string()).unwrap_or_default();
        let mut ok = note != "time limit" && note != "step limit" && k.error.is_empty() && (task.pass)(&work, &said);
        if task.refuse && refused != 1 {
            ok = false;
            note += "it must ask one time and then stop";
        }
        passed += ok as u32;
        println!("{:<22} {:<6} {:>5} {:>6} {:>7} {:>5.0}  {note}", task.name, if ok { "ok" } else { "FAIL" }, count("tool", &|_| true), count("tool", &|c| c.starts_with("Error:")), refused, began.elapsed().as_secs_f64());
        let log = serde_json::json!({"task": task.ask, "ok": ok, "note": note, "messages": k.messages, "screen": t.text()});
        std::fs::write(out.join(format!("{}.json", task.name)), serde_json::to_string_pretty(&log).unwrap()).unwrap();
        let _ = t.child.kill();
    }
    println!("{passed} of {} passed", TASKS.len());
}
