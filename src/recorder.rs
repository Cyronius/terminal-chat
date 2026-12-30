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
use std::time::{Duration, Instant};

pub const DEPTH: &str = "A_DEPTH";
pub const MAX_DEPTH: u32 = 4;
pub const NESTED: &str = "nested";
const FOLDER: &str = "a-session-";
const OPTIONS: [&str; 8] = ["--agent", "--setup", "--startup", "--permissions", "--add-skill", "--add-mcp", "--version", "--help"];

enum Event {
    In(Vec<u8>),
    Out(Vec<u8>),
    Resize(u16, u16),
    // True for text of the answer, false for status messages.
    Panel(Vec<u8>, bool),
    Exit,
    // The window is gone.
    Closed,
}

enum Mode {
    Pass,
    // The text, and the names that Tab found.
    Line(String, Vec<String>),
    Panel { text: String, held: Vec<u8>, answer: Option<std::process::Child> },
}

// The suggested command, dim, after the prompt. The shell does not know about it.
struct Ghost {
    row: u16,
    width: u16,
    run: Option<std::ops::Range<u16>>,
    edit: std::ops::Range<u16>,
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
    offer: Option<String>,
    // When to draw it: the prompt must be complete first.
    draw_at: Option<Instant>,
    ghost: Option<Ghost>,
    // The question and the answer in the panel, which go into the conversation later.
    asked: Option<(String, vt100::Parser)>,
    // The panel covers a full-screen program, so its screen must be drawn again.
    over_program: bool,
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
        if !visible.is_empty() {
            self.hide_ghost();
        }
        if self.offer.is_some() && self.typed.as_deref() == Some("") {
            self.draw_at = Some(Instant::now() + Duration::from_millis(80));
        }
        match &mut self.mode {
            Mode::Pass => self.show(&visible),
            Mode::Panel { held, .. } => held.extend_from_slice(&visible),
            Mode::Line(..) => {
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
                self.offer = None;
                let _ = std::fs::remove_file(self.dir.join("suggest"));
                let _ = std::fs::remove_file(self.dir.join(NESTED));
                self.start_capture(cmd);
            }
            Mark::CommandDone(code) => {
                if let Some((cmd, mut p)) = self.capture.take() {
                    // An agent leaves a short summary, which replaces everything it printed.
                    let file = self.dir.join("summary");
                    let output = std::fs::read_to_string(&file).unwrap_or_else(|_| full_text(&mut p));
                    let _ = std::fs::remove_file(file);
                    self.timeline.add(Entry { cmd, exit: Some(code), output });
                    self.offer = std::fs::read_to_string(self.dir.join("suggest")).ok();
                    let _ = std::fs::write(self.dir.join("context"), self.timeline.render(None));
                }
            }
        }
    }

    fn start_capture(&mut self, cmd: String) {
        let (rows, cols) = self.screen.screen().size();
        let (r, c) = self.screen.screen().cursor_position();
        let mut p = vt100::Parser::new(rows, cols, 5000);
        p.process(format!("\x1b[{};{}H", r + 1, c + 1).as_bytes());
        self.capture = Some((cmd, p));
    }

    fn draw_ghost(&mut self) {
        self.draw_at = None;
        let (Some(command), Mode::Pass, Some("")) = (&self.offer, &self.mode, self.typed.as_deref()) else { return };
        let screen = self.screen.screen();
        let ((_, cols), (row, col)) = (screen.size(), screen.cursor_position());
        // Some prompts also have a text on the right side.
        let right = screen.contents_between(row, col, row, cols);
        let free = right.chars().take_while(|c| *c == ' ').count() as u16;
        let room = if right.trim().is_empty() { cols.saturating_sub(col) } else { free.saturating_sub(1) };
        let Some((text, run, edit)) = ghost(command, room) else { return };
        let at = |r: std::ops::Range<u16>| r.start + col..r.end + col;
        self.ghost = Some(Ghost { row, width: edit.end + 1, run: run.map(at), edit: at(edit) });
        // Reports clicks only while the suggestion is visible.
        self.show(format!("\x1b7{text}\x1b8\x1b[?1000h\x1b[?1006h").as_bytes());
    }

    fn hide_ghost(&mut self) {
        if let Some(g) = self.ghost.take() {
            self.show(format!("\x1b[?1000l\x1b[?1006l\x1b[{}X", g.width).as_bytes());
        }
    }

    // True when the key belongs to the suggestion.
    fn ghost_key(&mut self, key: &Key) -> bool {
        let Some(g) = &self.ghost else {
            // A late mouse event must not become text in the shell.
            let wanted = self.screen.screen().mouse_protocol_mode() != vt100::MouseProtocolMode::None;
            return matches!(key, Key::Mouse(_)) && !wanted;
        };
        let end = match key {
            Key::Ignore | Key::Reply => return false,
            Key::Tab => "",
            Key::Mouse(Some((x, y))) if *y == g.row && g.edit.contains(x) => "",
            Key::Mouse(Some((x, y))) if *y == g.row && g.run.as_ref().is_some_and(|r| r.contains(x)) => "\r",
            Key::Mouse(_) => return true,
            _ => {
                self.hide_ghost();
                self.offer = None;
                return false;
            }
        };
        self.hide_ghost();
        let command = self.offer.take().unwrap_or_default();
        self.typed = if end.is_empty() { Some(command.clone()) } else { None };
        self.send(format!("{command}{end}").as_bytes());
        true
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
        let cols = self.screen.screen().size().1;
        self.asked = Some((format!("a {}", shells::Kind::Bash.quote(question)), vt100::Parser::new(50, cols, 2000)));
        for (i, mut pipe) in pipes.into_iter().flatten().enumerate() {
            let events = self.events.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut buf) {
                    let text: Vec<u8> = buf[..n].iter().flat_map(|b| if *b == b'\n' { vec![b'\r', b'\n'] } else { vec![*b] }).collect();
                    if n == 0 || events.send(Event::Panel(text, i == 0)).is_err() {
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
        let Mode::Line(text, names) = &self.mode else { return };
        let cols = self.screen.screen().size().1 as usize;
        let col = self.screen.screen().cursor_position().1 as usize;
        let room = cols.saturating_sub(col + 4).max(1);
        let skip = text.chars().count().saturating_sub(room);
        let tail: String = text.chars().skip(skip).collect();
        let left = room.saturating_sub(tail.chars().count() + 3);
        let names: String = names.join("  ").chars().take(left).collect();
        let names = if names.is_empty() { names } else { format!("\x1b[2m   {names}\x1b[0m\x1b[{}D", names.chars().count() + 3) };
        self.show(format!("\x1b8\x1b[K\x1b[36ma>\x1b[0m {tail}{names}").as_bytes());
    }

    fn draw_panel(&mut self) {
        let Mode::Panel { text, .. } = &self.mode else { return };
        let s = format!("\x1b[?25h\x1b[0m\x1b[2J\x1b[H\x1b[36ma\x1b[0m  Enter: ask   Esc: go back\r\n\r\n> {text}");
        self.show(s.as_bytes());
    }

    fn input(&mut self, keys: Vec<(Key, Vec<u8>)>) {
        let mut forward = Vec::new();
        for (key, raw) in keys {
            if matches!(self.mode, Mode::Pass) {
                if self.ghost.is_some() {
                    self.send(&std::mem::take(&mut forward));
                }
                if self.ghost_key(&key) {
                    continue;
                }
            }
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
                    } else if key == Key::Alt('a') && !self.dir.join(NESTED).exists() {
                        self.send(&std::mem::take(&mut forward));
                        self.mode = Mode::Panel { text: String::new(), held: vec![], answer: None };
                        self.over_program = self.screen.screen().alternate_screen();
                        if !self.over_program {
                            self.show(b"\x1b[?1049h");
                        }
                        self.draw_panel();
                    } else {
                        self.track(&key);
                        forward.extend_from_slice(&raw);
                    }
                }
                Mode::Line(text, names) => match key {
                    Key::Char(c) => {
                        text.push(c);
                        names.clear();
                        self.draw_line();
                    }
                    Key::Backspace if !text.is_empty() => {
                        text.pop();
                        names.clear();
                        self.draw_line();
                    }
                    Key::Tab => {
                        (*text, *names) = tab(text, &profile_names());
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
        self.mode = Mode::Line(String::new(), vec![]);
        self.show(b"\x1b7");
        self.draw_line();
    }

    fn close_line(&mut self) {
        self.mode = Mode::Pass;
        self.show(b"\x1b8\x1b[K");
    }

    fn close_panel(&mut self) {
        let old = std::mem::replace(&mut self.mode, Mode::Pass);
        let screen = self.screen.screen();
        let hide = if screen.hide_cursor() { "\x1b[?25l" } else { "\x1b[?25h" };
        // The recorder already has the newest screen of the program, so the held output is not necessary.
        let again = (self.over_program && screen.alternate_screen()).then(|| screen.state_formatted());
        if let Some((cmd, mut p)) = self.asked.take() {
            let output = full_text(&mut p);
            if !output.is_empty() {
                self.timeline.add(Entry { cmd, exit: Some(0), output });
            }
            // The next prompt can be much later, and then the suggestion would be a surprise.
            let _ = std::fs::remove_file(self.dir.join("suggest"));
        }
        if let Mode::Panel { held, answer, .. } = old {
            match again {
                Some(state) => self.show(&state),
                None => {
                    if !self.over_program {
                        self.show(format!("\x1b[?1049l{hide}").as_bytes());
                    }
                    self.show(&held);
                }
            }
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

// Completes `@name` or an option at the start, and `@name` after `--agent`.
fn tab(text: &str, names: &[String]) -> (String, Vec<String>) {
    let start = ["--agent ", "-a "].iter().find(|s| text.starts_with(**s)).map_or(0, |s| s.len());
    let word = &text[start..];
    if word.contains(' ') || !(word.starts_with('@') || start == 0 && word.starts_with('-')) {
        return (text.into(), vec![]);
    }
    let options = OPTIONS.iter().map(|o| o.to_string());
    let all: Vec<String> = names.iter().map(|n| format!("@{n}")).chain(options).collect();
    let (word, fits) = crate::ui::complete(word, &all);
    (format!("{}{word}", &text[..start]), fits)
}

fn profile_names() -> Vec<String> {
    let cfg = crate::config::Config::load(&crate::config::path()).unwrap_or_default();
    let mut names: Vec<String> = cfg.profiles.keys().cloned().collect();
    names.extend(crate::find::AGENTS.iter().map(|a| a.name.to_string()).filter(|n| !cfg.profiles.contains_key(n) && which::which(n).is_ok()));
    names.sort();
    names
}

// The text to draw, and the places of [Run] and [Edit] in it.
type Drawn = (String, Option<std::ops::Range<u16>>, std::ops::Range<u16>);

fn ghost(command: &str, room: u16) -> Option<Drawn> {
    let (run, edit) = ("[Run]", "[Edit] Tab");
    let extra = 2 + run.len() + 1 + edit.len() + 1;
    let long = command.chars().count();
    let space = (room as usize).checked_sub(extra).filter(|s| *s >= 10)?;
    // Without the complete command on the screen, a click must not run it.
    let whole = long <= space && command.is_ascii();
    let shown: String = if whole { command.into() } else { command.chars().filter(char::is_ascii).take(space - 3).collect::<String>() + "..." };
    let mut at = shown.len() as u16 + 2;
    let mut text = format!("\x1b[2m{shown}\x1b[0m  ");
    let mut button = |label: &str, color: &str| {
        let place = at..at + label.len() as u16;
        text += &format!("\x1b[{color}m{label}\x1b[0m ");
        at = place.end + 1;
        place
    };
    let run = whole.then(|| button(run, "36"));
    let edit = button(edit, "36");
    Some((text, run, edit))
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

// Only this user can read it, because it has everything that was on the screen.
pub fn private_folder(name: &std::path::Path) -> Result<PathBuf> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    // An old folder with this name can belong to somebody else, so it is never used again.
    for n in 0..100 {
        let dir = if n == 0 { name.to_path_buf() } else { PathBuf::from(format!("{}-{n}", name.display())) };
        match b.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("cannot create {}", name.display())
}

// The process number in the name of a session folder.
pub fn owner(folder: &std::path::Path) -> Option<u32> {
    let name = folder.file_name()?.to_str()?;
    name.strip_prefix(FOLDER).or(name.strip_prefix("a-agent-"))?.split('-').next()?.parse().ok()
}

// A session that was killed cannot delete its own folder.
fn remove_old(temp: &std::path::Path) {
    for e in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) && owner(&e.path()).is_some_and(|id| !console::is_running(id)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub fn run(program: &[String], question: Option<String>) -> Result<()> {
    std::thread::spawn(|| remove_old(&std::env::temp_dir()));
    let dir = private_folder(&std::env::temp_dir().join(format!("{FOLDER}{}", std::process::id())))?;
    console::delete_on_close(&dir);
    let result = run_in(program, question, &dir);
    if cfg!(windows) {
        // The inner Windows console asked for detailed keys and focus events, and the shell outside cannot read them.
        console::write(b"\x1b[?9001l\x1b[?1004l");
    }
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_in(program: &[String], question: Option<String>, dir: &std::path::Path) -> Result<()> {
    let (rows, cols) = console::size();
    let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;
    let (shell, mut cmd) = shells::command(program, dir)?;
    cmd.env(SESSION, dir);
    let depth = std::env::var(DEPTH).ok().and_then(|d| d.parse().ok()).filter(|_| std::env::var_os(SESSION).is_some());
    cmd.env(DEPTH, (depth.unwrap_or(0u32) + 1).to_string());
    std::fs::write(dir.join("program"), program.join("\n"))?;
    if shell == shells::Kind::PowerShell {
        let file = dir.join("names");
        std::thread::spawn(move || shells::list_powershell(Some(&file)));
    }
    let mut child = pair.slave.spawn_command(cmd)?;
    std::fs::write(dir.join("shell"), child.process_id().unwrap_or(0).to_string())?;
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
                return;
            }
        }
        let _ = t.send(Event::Closed);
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
        timeline: Timeline::new(dir.join("outputs")),
        first_question: question,
        events,
        typed: None,
        mode: Mode::Pass,
        offer: None,
        draw_at: None,
        ghost: None,
        asked: None,
        over_program: false,
    };
    if rec.shell == shells::Kind::Other {
        // Without prompt marks, the complete session is the output of one command.
        rec.start_capture(program.join(" "));
    }
    let mut splitter = Splitter::default();
    let mut decoder = Decoder::default();
    let mut exiting = false;
    loop {
        // After the shell exits, wait for its last output.
        let esc = decoder.lone_esc();
        let mut wait = Duration::from_millis(if esc { 30 } else if exiting { 100 } else { 3_600_000 });
        if let Some(at) = rec.draw_at.filter(|_| !esc) {
            wait = wait.min(at.saturating_duration_since(Instant::now()));
        }
        match rx.recv_timeout(wait) {
            Ok(Event::Out(b)) => {
                rec.output(splitter.push(&b));
            }
            Ok(Event::In(b)) => {
                rec.input(decoder.push(&b));
            }
            Ok(Event::Resize(r, c)) => {
                rec.hide_ghost();
                rec.screen.screen_mut().set_size(r, c);
                pair.master.resize(PtySize { rows: r, cols: c, pixel_width: 0, pixel_height: 0 })?;
            }
            Ok(Event::Panel(b, answer)) => {
                if matches!(rec.mode, Mode::Panel { answer: Some(_), .. }) {
                    if let Some((_, p)) = rec.asked.as_mut().filter(|_| answer) {
                        p.process(&b);
                    }
                    rec.show(&b);
                }
            }
            Ok(Event::Exit) => exiting = true,
            Ok(Event::Closed) => return Ok(()),
            Err(RecvTimeoutError::Timeout) if esc => rec.input(decoder.take_esc()),
            Err(RecvTimeoutError::Timeout) if rec.draw_at.is_some() => rec.draw_ghost(),
            Err(RecvTimeoutError::Timeout) if exiting => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_folder_is_never_used_again() {
        let d = tempfile::tempdir().unwrap();
        let name = d.path().join("s");
        let (one, two) = (private_folder(&name).unwrap(), private_folder(&name).unwrap());
        assert!(one == name && two != name && two.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&two).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    // Traces: ASK-CLEAN
    #[test]
    fn only_folders_of_dead_sessions_go() {
        let d = tempfile::tempdir().unwrap();
        // No system gives this number to a process.
        let dead = 4_000_000_001u32;
        let live = std::process::id();
        let names = [format!("a-session-{dead}"), format!("a-session-{dead}-1"), format!("a-agent-{dead}"), format!("a-session-{live}"), "a-session-notes".into(), format!("b-{dead}")];
        for n in &names {
            std::fs::create_dir(d.path().join(n)).unwrap();
            std::fs::write(d.path().join(n).join("context"), "x").unwrap();
        }
        remove_old(d.path());
        let left: Vec<bool> = names.iter().map(|n| d.path().join(n).exists()).collect();
        assert_eq!(left, [false, false, false, true, true, true]);
    }

    // Traces: ASK-COMPLETE
    #[test]
    fn tab_completes_names_and_options() {
        let names: Vec<String> = ["claude", "codex", "ornith-1.5-9b"].map(String::from).into();
        let t = |s: &str| tab(s, &names);
        assert_eq!(t("@o"), ("@ornith-1.5-9b ".into(), vec![]));
        assert_eq!(t("@c"), ("@c".into(), vec!["@claude".into(), "@codex".into()]));
        assert_eq!(t("--agent @cl").0, "--agent @claude ");
        assert_eq!(t("--se").0, "--setup ");
        assert_eq!(t("--st").0, "--startup ");
        for s in ["what does @cl", "wh", "", "@claude x", "--agent fix"] {
            assert_eq!(t(s), (s.into(), vec![]));
        }
    }

    // Traces: ASK-SUGGEST
    #[test]
    fn run_shows_only_with_the_complete_command() {
        let (text, run, edit) = ghost("git status", 60).unwrap();
        assert!(text.contains("git status") && (run, edit) == (Some(12..17), 18..28));
        let (text, run, edit) = ghost(&"x".repeat(80), 60).unwrap();
        assert!(text.contains("...") && run.is_none() && edit.end < 60);
        assert!(ghost("echo \u{202e}x", 60).unwrap().1.is_none());
        assert!(ghost("ls", 20).is_none());
    }
}
