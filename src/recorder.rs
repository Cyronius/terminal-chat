use crate::keys::{Decoder, Key};
use crate::marks::{Mark, Piece, Splitter};
use crate::timeline::{Entry, Timeline};
use crate::{console, shells, SESSION};
use anyhow::Result;
use portable_pty::{native_pty_system, PtySize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::Duration;

enum Event {
    In(Vec<u8>),
    Out(Vec<u8>),
    Resize(u16, u16),
    Panel(Vec<u8>),
    Exit,
}

enum Mode {
    Pass,
    Line(String),
    Panel { text: String, held: Vec<u8>, answer: Option<std::process::Child> },
}

struct Recorder {
    pty: Box<dyn Write + Send>,
    shell: shells::Kind,
    dir: PathBuf,
    screen: vt100::Parser,
    capture: Option<(String, vt100::Parser)>,
    timeline: Timeline,
    first_question: Option<String>,
    events: Sender<Event>,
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
        let mut at_prompt = false;
        for p in pieces {
            match p {
                Piece::Text(t) => {
                    self.screen.process(&t);
                    if let Some((_, c)) = &mut self.capture {
                        c.process(&t);
                    }
                    visible.extend_from_slice(&t);
                }
                Piece::Mark(m) => {
                    at_prompt = m == Mark::PromptEnd;
                    self.mark(m);
                }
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
        if at_prompt {
            if let Some(q) = self.first_question.take() {
                self.submit(&q);
            }
        }
    }

    fn mark(&mut self, m: Mark) {
        match m {
            Mark::PromptEnd => {
                let _ = std::fs::remove_file(self.dir.join("question"));
                self.typed = Some(String::new());
            }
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
                    // An agent leaves a short summary, which replaces everything it printed.
                    let file = self.dir.join("summary");
                    let output = std::fs::read_to_string(&file).unwrap_or_else(|_| full_text(&mut p));
                    let _ = std::fs::remove_file(file);
                    self.timeline.add(Entry { cmd, exit: Some(code), output });
                    let _ = std::fs::write(self.dir.join("context"), self.timeline.render(None));
                }
            }
        }
    }

    // Only the answer uses this screen, so a second `a` process can print it.
    fn panel_answer(&mut self, question: &str) {
        let running = self.capture.as_mut().map(|(cmd, p)| Entry { cmd: cmd.clone(), exit: None, output: full_text(p) });
        let _ = std::fs::write(self.dir.join("context"), self.timeline.render(running.as_ref()));
        let _ = std::fs::write(self.dir.join("question"), question);
        let child = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .env(SESSION, &self.dir)
                .env("A_ANIMATE", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        });
        let mut child = match child {
            Ok(c) => c,
            Err(e) => return self.show(format!("cannot start: {e}").as_bytes()),
        };
        let pipes: [Option<Box<dyn Read + Send>>; 2] =
            [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
        for mut pipe in pipes.into_iter().flatten() {
            let events = self.events.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut buf) {
                    let text: Vec<u8> = buf[..n].iter().flat_map(|b| if *b == b'\n' { vec![b'\r', b'\n'] } else { vec![*b] }).collect();
                    if n == 0 || events.send(Event::Panel(text)).is_err() {
                        break;
                    }
                }
            });
        }
        if let Mode::Panel { answer, .. } = &mut self.mode {
            *answer = Some(child);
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
                        self.mode = Mode::Panel { text: String::new(), held: vec![], answer: None };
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
                Mode::Panel { text, answer, .. } => match key {
                    Key::Esc | Key::Ctrl('c') => self.close_panel(),
                    Key::Char(c) if answer.is_none() => {
                        text.push(c);
                        self.draw_panel();
                    }
                    Key::Backspace if answer.is_none() => {
                        text.pop();
                        self.draw_panel();
                    }
                    Key::Enter if answer.is_none() => {
                        let q = text.clone();
                        self.show(b"\r\n\r\n");
                        self.panel_answer(&q);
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
        if let Mode::Panel { held, answer, .. } = old {
            self.show(&held);
            if let Some(mut child) = answer {
                let _ = child.kill();
            }
        }
    }

    // The shell runs the question as a normal command, so its idea of the cursor stays correct.
    fn submit(&mut self, question: &str) {
        if question.split(' ').next() == Some("--init") {
            self.typed = None;
            return self.send(format!("a {question}\r").as_bytes());
        }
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

pub fn run(program: &[String], question: Option<String>) -> Result<()> {
    let dir = std::env::temp_dir().join(format!("a-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let result = run_in(program, question, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_in(program: &[String], question: Option<String>, dir: &std::path::Path) -> Result<()> {
    let (rows, cols) = console::size();
    let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;
    let (shell, mut cmd) = shells::command(program, dir)?;
    cmd.env(SESSION, dir);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let writer = pair.master.take_writer()?;

    let _raw = console::Raw::enter()?;
    let (tx, rx) = channel();
    let events = tx.clone();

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
        timeline: Timeline::default(),
        first_question: question,
        events,
        typed: None,
        mode: Mode::Pass,
    };
    let mut splitter = Splitter::default();
    let mut decoder = Decoder::default();
    let mut exiting = false;
    loop {
        // After the shell exits, wait for its last output.
        let esc = decoder.lone_esc();
        let wait = Duration::from_millis(if esc { 30 } else if exiting { 100 } else { 3_600_000 });
        match rx.recv_timeout(wait) {
            Ok(Event::Out(b)) => {
                rec.output(splitter.push(&b));
            }
            Ok(Event::In(b)) => {
                rec.input(decoder.push(&b));
            }
            Ok(Event::Resize(r, c)) => {
                rec.screen.screen_mut().set_size(r, c);
                pair.master.resize(PtySize { rows: r, cols: c, pixel_width: 0, pixel_height: 0 })?;
            }
            Ok(Event::Panel(b)) => {
                if matches!(rec.mode, Mode::Panel { answer: Some(_), .. }) {
                    rec.show(&b);
                }
            }
            Ok(Event::Exit) => exiting = true,
            Err(RecvTimeoutError::Timeout) if esc => rec.input(decoder.take_esc()),
            Err(RecvTimeoutError::Timeout) if exiting => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}
