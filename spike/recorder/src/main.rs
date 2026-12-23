// Step 1 test: a recorder that wraps a shell. Throwaway code, 2026-12-22.
mod console;
mod keys;
mod marks;
mod shells;

use anyhow::Result;
use keys::{Decoder, Key};
use marks::{Mark, Piece, Splitter};
use portable_pty::{native_pty_system, PtySize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

const DIR_VAR: &str = "A_SPIKE_DIR";

enum Event {
    In(Vec<u8>),
    Out(Vec<u8>),
    Resize(u16, u16),
    Exit,
}

struct Entry {
    cmd: String,
    exit: Option<i32>,
    output: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let inside = std::env::var_os(DIR_VAR).map(PathBuf::from).filter(|d| d.is_dir());
    let init = args.first().map(String::as_str) == Some("--init");
    let code = match (inside, init) {
        (Some(_), true) => 1,
        (Some(dir), false) => answer(&dir, &args),
        (None, true) => init_session(&args[1..]),
        (None, false) if args.is_empty() => init_session(&[]),
        (None, false) => {
            eprintln!("spike: not inside a recorder. Run a --init first.");
            1
        }
    };
    std::process::exit(code);
}

fn init_session(program: &[String]) -> i32 {
    if !console::is_terminal() {
        return 1;
    }
    match run(program) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("a: the recorder could not start: {e:#}");
            1
        }
    }
}

fn answer(dir: &std::path::Path, args: &[String]) -> i32 {
    // PowerShell 5.1 damages double quotes in arguments, so the recorder's copy wins.
    let pending = dir.join("question");
    let question = std::fs::read_to_string(&pending).unwrap_or_else(|_| args.join(" "));
    let _ = std::fs::remove_file(&pending);
    let context = std::fs::read_to_string(dir.join("context")).unwrap_or_default();
    println!("spike: no model yet. This is what a model would get.");
    println!("question: [{question}]");
    print!("{context}");
    0
}

fn describe(e: Option<&Entry>) -> String {
    let Some(e) = e else { return "last command: none\n".into() };
    let lines: Vec<&str> = e.output.lines().collect();
    let exit = e.exit.map_or("still running".into(), |c| c.to_string());
    let mut s = format!("last command: [{}]\nexit: {exit}\noutput lines: {}\n", e.cmd, lines.len());
    for l in lines.iter().rev().take(6).rev() {
        s.push_str(&format!("  | {l}\n"));
    }
    s
}

enum Mode {
    Pass,
    Line(String),
    Panel { text: String, answered: bool, held: Vec<u8> },
}

struct Recorder {
    pty: Box<dyn Write + Send>,
    shell: shells::Kind,
    dir: PathBuf,
    screen: vt100::Parser,
    capture: Option<(String, vt100::Parser)>,
    last: Option<Entry>,
    // Text typed since the prompt appeared. None means there is no known prompt.
    typed: Option<String>,
    mode: Mode,
}

impl Recorder {
    fn show(&mut self, b: &[u8]) {
        console::write(b);
    }

    fn send(&mut self, b: &[u8]) {
        let _ = self.pty.write_all(b);
        let _ = self.pty.flush();
    }

    fn output(&mut self, pieces: Vec<Piece>) {
        let mut visible = Vec::new();
        for p in pieces {
            match p {
                Piece::Text(t) => {
                    self.screen.process(&t);
                    if let Some((_, c)) = &mut self.capture {
                        c.process(&t);
                    }
                    visible.extend_from_slice(&t);
                }
                Piece::Mark(m) => self.mark(m),
            }
        }
        match &mut self.mode {
            Mode::Pass => self.show(&visible),
            Mode::Panel { held, .. } => held.extend_from_slice(&visible),
            Mode::Line(_) => {
                self.show(b"\x1b8\x1b[K");
                self.show(&visible);
                self.show(b"\x1b7");
                self.draw_line();
            }
        }
    }

    fn mark(&mut self, m: Mark) {
        match m {
            Mark::PromptEnd => self.typed = Some(String::new()),
            Mark::OutputStart(cmd) => {
                self.typed = None;
                let (rows, cols) = self.screen.screen().size();
                let (r, c) = self.screen.screen().cursor_position();
                let mut p = vt100::Parser::new(rows, cols, 5000);
                p.process(format!("\x1b[{};{}H", r + 1, c + 1).as_bytes());
                self.capture = Some((cmd, p));
            }
            Mark::CommandDone(code) => {
                if let Some((cmd, mut p)) = self.capture.take() {
                    self.last = Some(Entry { cmd, exit: Some(code), output: full_text(&mut p) });
                }
            }
        }
    }

    fn context(&mut self) -> String {
        match &mut self.capture {
            Some((cmd, p)) => {
                let e = Entry { cmd: cmd.clone(), exit: None, output: full_text(p) };
                describe(Some(&e))
            }
            None => describe(self.last.as_ref()),
        }
    }

    fn draw_line(&mut self) {
        let Mode::Line(text) = &self.mode else { return };
        let cols = self.screen.screen().size().1 as usize;
        let col = self.screen.screen().cursor_position().1 as usize;
        let room = cols.saturating_sub(col + 4).max(1);
        let skip = text.chars().count().saturating_sub(room);
        let tail: String = text.chars().skip(skip).collect();
        self.show(format!("\x1b8\x1b[K\x1b[36ma>\x1b[0m {tail}").as_bytes());
    }

    fn draw_panel(&mut self) {
        let Mode::Panel { text, .. } = &self.mode else { return };
        let s = format!("\x1b[2J\x1b[H\x1b[36ma\x1b[0m  Enter: ask   Esc: go back\r\n\r\n> {text}");
        self.show(s.as_bytes());
    }

    fn input(&mut self, keys: Vec<(Key, Vec<u8>)>) {
        let mut forward = Vec::new();
        for (key, raw) in keys {
            match &mut self.mode {
                Mode::Pass => {
                    let at_start = self.typed.as_deref() == Some("");
                    if key == Key::Char(' ') && self.typed.as_deref() == Some("a") {
                        forward.push(0x7f);
                        self.send(&std::mem::take(&mut forward));
                        self.open_line();
                    } else if key == Key::Alt('a') && at_start {
                        self.send(&std::mem::take(&mut forward));
                        self.open_line();
                    } else if key == Key::Alt('a') && !self.screen.screen().alternate_screen() {
                        self.send(&std::mem::take(&mut forward));
                        self.mode = Mode::Panel { text: String::new(), answered: false, held: vec![] };
                        self.show(b"\x1b[?1049h");
                        self.draw_panel();
                    } else {
                        self.track(&key);
                        forward.extend_from_slice(&raw);
                    }
                }
                Mode::Line(text) => match key {
                    Key::Char(c) => {
                        text.push(c);
                        self.draw_line();
                    }
                    Key::Backspace if !text.is_empty() => {
                        text.pop();
                        self.draw_line();
                    }
                    Key::Enter => {
                        let q = std::mem::take(text);
                        self.close_line();
                        self.submit(&q);
                    }
                    Key::Esc | Key::Backspace | Key::Ctrl('c') => self.close_line(),
                    Key::Reply => forward.extend_from_slice(&raw),
                    _ => {}
                },
                Mode::Panel { text, answered, .. } => match key {
                    Key::Esc | Key::Ctrl('c') => self.close_panel(),
                    Key::Char(c) if !*answered => {
                        text.push(c);
                        self.draw_panel();
                    }
                    Key::Backspace if !*answered => {
                        text.pop();
                        self.draw_panel();
                    }
                    Key::Enter if !*answered => {
                        *answered = true;
                        let q = text.clone();
                        let ctx = self.context().replace('\n', "\r\n");
                        self.show(format!("\r\n\r\nquestion: [{q}]\r\n{ctx}").as_bytes());
                    }
                    Key::Reply => forward.extend_from_slice(&raw),
                    _ => {}
                },
            }
        }
        if !forward.is_empty() {
            self.send(&forward);
        }
    }

    fn track(&mut self, key: &Key) {
        let Some(t) = &mut self.typed else { return };
        match key {
            Key::Char(c) => t.push(*c),
            Key::Backspace => {
                t.pop();
            }
            Key::Enter => self.typed = None,
            Key::Ignore | Key::Reply => {}
            // Unknown edits: stop guessing until the next prompt.
            _ => self.typed = None,
        }
    }

    fn open_line(&mut self) {
        self.typed = Some(String::new());
        self.mode = Mode::Line(String::new());
        self.show(b"\x1b7");
        self.draw_line();
    }

    fn close_line(&mut self) {
        self.mode = Mode::Pass;
        self.show(b"\x1b8\x1b[K");
    }

    fn close_panel(&mut self) {
        let old = std::mem::replace(&mut self.mode, Mode::Pass);
        self.show(b"\x1b[?1049l");
        if let Mode::Panel { held, .. } = old {
            self.show(&held);
        }
    }

    // The shell runs the question as a normal command, so its idea of the cursor stays correct.
    fn submit(&mut self, question: &str) {
        if question.split(' ').next() == Some("--init") {
            self.typed = None;
            return self.send(format!("a {question}\r").as_bytes());
        }
        let ctx = self.context();
        let _ = std::fs::write(self.dir.join("context"), ctx);
        let _ = std::fs::write(self.dir.join("question"), question);
        self.typed = None;
        let line = if question.is_empty() { "a".into() } else { format!("a {}", self.shell.quote(question)) };
        self.send(format!("{line}\r").as_bytes());
    }
}

fn full_text(p: &mut vt100::Parser) -> String {
    let (_, cols) = p.screen().size();
    p.screen_mut().set_scrollback(usize::MAX);
    let above = p.screen().scrollback();
    let mut lines = Vec::new();
    for off in (1..=above).rev() {
        p.screen_mut().set_scrollback(off);
        lines.push(p.screen().rows(0, cols).next().unwrap_or_default());
    }
    p.screen_mut().set_scrollback(0);
    lines.extend(p.screen().rows(0, cols));
    let start = lines.iter().position(|l| !l.trim().is_empty()).unwrap_or(lines.len());
    lines[start..].join("\n").trim_end().to_string()
}

fn run(program: &[String]) -> Result<()> {
    let dir = std::env::temp_dir().join(format!("a-spike-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let result = run_in(program, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_in(program: &[String], dir: &std::path::Path) -> Result<()> {
    let (rows, cols) = console::size();
    let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;
    let (shell, mut cmd) = shells::command(program, dir)?;
    cmd.env(DIR_VAR, dir);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let writer = pair.master.take_writer()?;

    let _raw = console::Raw::enter()?;
    let (tx, rx) = channel();

    let t = tx.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 65536];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || t.send(Event::Out(buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    let t = tx.clone();
    std::thread::spawn(move || {
        while let Some(b) = console::read_input() {
            if t.send(Event::In(b)).is_err() {
                break;
            }
        }
    });
    let t = tx.clone();
    std::thread::spawn(move || {
        let mut old = (rows, cols);
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let now = console::size();
            if now != old {
                old = now;
                if t.send(Event::Resize(now.0, now.1)).is_err() {
                    break;
                }
            }
        }
    });
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = tx.send(Event::Exit);
    });

    let mut rec = Recorder {
        pty: writer,
        shell,
        dir: dir.to_path_buf(),
        screen: vt100::Parser::new(rows, cols, 0),
        capture: None,
        last: None,
        typed: None,
        mode: Mode::Pass,
    };
    let mut splitter = Splitter::default();
    let mut decoder = Decoder::default();
    let mut exiting = false;
    let mut trace = std::env::var_os("A_SPIKE_TRACE").and_then(|f| std::fs::File::create(f).ok());
    let began = std::time::Instant::now();
    let log = |f: &mut Option<std::fs::File>, what: &str, b: &[u8]| {
        if let Some(f) = f {
            let _ = writeln!(f, "{:>9} {what} {}", began.elapsed().as_micros(), b.escape_ascii());
        }
    };
    loop {
        // After the shell exits, wait for its last output.
        let esc = decoder.lone_esc();
        let wait = Duration::from_millis(if esc { 30 } else if exiting { 100 } else { 3_600_000 });
        match rx.recv_timeout(wait) {
            Ok(Event::Out(b)) => {
                log(&mut trace, "out", &b);
                rec.output(splitter.push(&b));
            }
            Ok(Event::In(b)) => {
                log(&mut trace, "in ", &b);
                rec.input(decoder.push(&b));
            }
            Ok(Event::Resize(r, c)) => {
                rec.screen.screen_mut().set_size(r, c);
                pair.master.resize(PtySize { rows: r, cols: c, pixel_width: 0, pixel_height: 0 })?;
            }
            Ok(Event::Exit) => exiting = true,
            Err(RecvTimeoutError::Timeout) if esc => rec.input(decoder.take_esc()),
            Err(RecvTimeoutError::Timeout) if exiting => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}
