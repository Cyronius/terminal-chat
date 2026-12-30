use anyhow::Result;
use crossterm::event::{poll, read, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use std::io::{stdout, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const BRAND: &str = "\x1b[1;36ma\x1b[0m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const ACCENT: &str = "\x1b[36m";
const OFF: &str = "\x1b[0m";

pub struct Row {
    pub heading: &'static str,
    pub text: String,
    pub note: String,
}

pub fn row(heading: &'static str, text: impl Into<String>, note: impl Into<String>) -> Row {
    Row { heading, text: text.into(), note: note.into() }
}

pub struct List<'a> {
    title: &'a str,
    rows: &'a [Row],
    marks: Option<Vec<bool>>,
    filter: String,
    at: usize,
}

impl<'a> List<'a> {
    fn shown(&self) -> Vec<usize> {
        let words: Vec<String> = self.filter.to_lowercase().split_whitespace().map(String::from).collect();
        let hit = |r: &Row| {
            let t = format!("{} {} {}", r.heading, r.text, r.note).to_lowercase();
            words.iter().all(|w| t.contains(w))
        };
        (0..self.rows.len()).filter(|i| hit(&self.rows[*i])).collect()
    }

    fn frame(&self, width: usize, height: usize) -> Vec<String> {
        let shown = self.shown();
        let mut lines = vec![format!("{BRAND} {BOLD}{}{OFF}", self.title), String::new()];
        let room = height.saturating_sub(8).clamp(3, 16);
        let first = self.at.saturating_sub(room - 1).min(shown.len().saturating_sub(room));
        let wide = shown.iter().map(|i| visible(&self.rows[*i].text)).max().unwrap_or(0).min(width / 2);
        let mut heading = "";
        for (n, i) in shown.iter().enumerate().skip(first).take(room) {
            let r = &self.rows[*i];
            if r.heading != heading {
                heading = r.heading;
                lines.push(format!("  {DIM}{heading}{OFF}"));
            }
            let here = n == self.at;
            let mark = match &self.marks {
                Some(m) if m[*i] => "[x] ",
                Some(_) => "[ ] ",
                None => "",
            };
            let text = clip(&r.text, wide);
            let pad = " ".repeat(wide.saturating_sub(visible(&text)));
            let (arrow, color) = if here { (">", ACCENT) } else { (" ", "") };
            lines.push(format!("{color}{arrow} {mark}{text}{OFF}{pad}  {DIM}{}{OFF}", r.note));
        }
        if shown.is_empty() {
            lines.push(format!("  {DIM}nothing matches{OFF}"));
        } else if shown.len() > room {
            lines.push(format!("  {DIM}{} of {}{OFF}", self.at + 1, shown.len()));
        }
        lines.push(String::new());
        let keys = match (&self.marks, self.filter.is_empty()) {
            (Some(_), _) => "Up/Down: move   Space: select   Enter: continue   Esc: back".to_string(),
            (None, true) => "Up/Down: move   Type: filter   Enter: choose   Esc: back".to_string(),
            (None, false) => format!("Filter: {}{OFF}{DIM}   Enter: choose   Esc: remove the filter", self.filter),
        };
        lines.push(format!("{DIM}{keys}{OFF}"));
        lines.iter().map(|l| clip(l, width.saturating_sub(1))).collect()
    }

    // Some(Some(..)) is an answer, Some(None) means back, None means go on.
    fn key(&mut self, k: KeyEvent) -> Option<Option<Vec<usize>>> {
        let shown = self.shown();
        match k.code {
            KeyCode::Up => self.at = self.at.checked_sub(1).unwrap_or(shown.len().saturating_sub(1)),
            KeyCode::Down => self.at = if self.at + 1 < shown.len() { self.at + 1 } else { 0 },
            KeyCode::PageUp => self.at = self.at.saturating_sub(10),
            KeyCode::PageDown => self.at = (self.at + 10).min(shown.len().saturating_sub(1)),
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Some(None),
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.at = 0;
            }
            KeyCode::Esc => return Some(None),
            KeyCode::Enter => {
                let here = *shown.get(self.at)?;
                let picked: Vec<usize> = match &self.marks {
                    Some(m) => (0..m.len()).filter(|i| m[*i]).collect(),
                    None => vec![here],
                };
                return Some(Some(if picked.is_empty() { vec![here] } else { picked }));
            }
            KeyCode::Char(' ') if self.marks.is_some() => {
                let here = *shown.get(self.at)?;
                if let Some(m) = &mut self.marks {
                    m[here] = !m[here];
                }
            }
            KeyCode::Char(c) if self.marks.is_none() => {
                self.filter.push(c);
                self.at = 0;
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.at = 0;
            }
            _ => {}
        }
        None
    }
}

struct Raw;

impl Raw {
    fn enter() -> Result<Raw> {
        terminal::enable_raw_mode()?;
        #[cfg(unix)]
        unsafe {
            // Raw mode also stops "\n" from going to the start of the line, and other code prints lines.
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(1, &mut t) == 0 {
                t.c_oflag |= libc::OPOST | libc::ONLCR;
                libc::tcsetattr(1, libc::TCSANOW, &t);
            }
        }
        Ok(Raw)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

// Looks for Esc or Ctrl+C while something else runs.
pub struct Watch {
    pub stop: Arc<AtomicBool>,
    end: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    _raw: Raw,
}

impl Watch {
    pub fn start() -> Result<Watch> {
        let _raw = Raw::enter()?;
        let (stop, end) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (s, e) = (stop.clone(), end.clone());
        let thread = std::thread::spawn(move || {
            while !e.load(Ordering::Relaxed) {
                if !poll(Duration::from_millis(40)).unwrap_or(false) {
                    continue;
                }
                if let Ok(Event::Key(k)) = read() {
                    let ctrl_c = k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
                    if k.kind != KeyEventKind::Release && (k.code == KeyCode::Esc || ctrl_c) {
                        s.store(true, Ordering::Relaxed);
                    }
                }
            }
        });
        Ok(Watch { stop, end, thread: Some(thread), _raw })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn choose(title: &str, rows: &[Row], start: usize) -> Result<Option<usize>> {
    let list = List { title, rows, marks: None, filter: String::new(), at: start };
    Ok(show(list)?.map(|v| v[0]))
}

pub fn check(title: &str, rows: &[Row], marks: Vec<bool>) -> Result<Option<Vec<usize>>> {
    let at = marks.iter().position(|m| *m).unwrap_or(0);
    show(List { title, rows, marks: Some(marks), filter: String::new(), at })
}

fn show(mut list: List) -> Result<Option<Vec<usize>>> {
    let _raw = Raw::enter()?;
    hide_cursor();
    let mut out = stdout();
    let mut drawn = 0;
    loop {
        let (w, h) = terminal::size()?;
        let lines = list.frame(w as usize, h as usize);
        write!(out, "{}{}", erase(drawn), lines.join("\r\n"))?;
        out.flush()?;
        drawn = lines.len();
        let answer = match read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => list.key(k),
            _ => None,
        };
        if let Some(a) = answer {
            write!(out, "{}", erase(drawn))?;
            out.flush()?;
            return Ok(a);
        }
    }
}

fn erase(lines: usize) -> String {
    match lines {
        0 => String::new(),
        1 => "\r\x1b[J".into(),
        n => format!("\r\x1b[{}A\x1b[J", n - 1),
    }
}

pub fn line(prompt: &str, hidden: bool) -> Result<Option<String>> {
    line_with(prompt, hidden, &[])
}

// The names that start with `text`, and the text that all of them share.
pub fn complete(text: &str, names: &[String]) -> (String, Vec<String>) {
    let fits: Vec<String> = names.iter().filter(|n| n.starts_with(text)).cloned().collect();
    let Some(first) = fits.first() else { return (text.into(), fits) };
    if fits.len() == 1 {
        return (format!("{first} "), Vec::new());
    }
    let same = |n: usize| first.is_char_boundary(n) && fits.iter().all(|f| f.starts_with(&first[..n]));
    let n = (text.len()..=first.len()).rev().find(|n| same(*n)).unwrap_or(text.len());
    (first[..n].into(), fits)
}

// Tab completes one of `names` at the start of the line.
pub fn line_with(prompt: &str, hidden: bool, names: &[String]) -> Result<Option<String>> {
    let _raw = Raw::enter()?;
    show_cursor();
    let mut out = stdout();
    let mut text = String::new();
    let mut fits = Vec::new();
    loop {
        let shown = if hidden { "*".repeat(text.chars().count()) } else { text.clone() };
        let gap = if prompt.is_empty() { "" } else { " " };
        let room = (terminal::size()?.0 as usize).saturating_sub(visible(prompt) + 5).max(1);
        let skip = shown.chars().count().saturating_sub(room);
        let tail: String = shown.chars().skip(skip).collect();
        let room = room.saturating_sub(tail.chars().count() + 3);
        let choices = clip(&fits.join("  "), room);
        let back = if choices.is_empty() { String::new() } else { format!("   {DIM}{choices}{OFF}\x1b[{}D", visible(&choices) + 3) };
        write!(out, "\r\x1b[K{BRAND} {prompt}{gap}{tail}{back}")?;
        out.flush()?;
        let Event::Key(k) = read()? else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
        fits.clear();
        match k.code {
            KeyCode::Esc => break,
            KeyCode::Char('c' | 'd') if ctrl => break,
            KeyCode::Enter => {
                write!(out, "\r\n")?;
                return Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty()));
            }
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Tab if !text.is_empty() => (text, fits) = complete(&text, names),
            KeyCode::Char(c) if !ctrl => text.push(c),
            _ => {}
        }
    }
    write!(out, "\r\x1b[K")?;
    Ok(None)
}

pub fn hint(text: &str) {
    println!("{DIM}{text}{OFF}");
}

pub fn say(text: &str) {
    println!("{BRAND} {text}");
}

// The brand `a` tries on its accents while `a` waits. The usual terminal fonts have all of these.
const LETTERS: &str = "aàầâấáảẩẫãẵẳắăằǎäåāaąạậặaα";
const TICK: Duration = Duration::from_millis(100);
const TICKS_PER_LETTER: usize = 2;

static HIDDEN: AtomicBool = AtomicBool::new(false);

fn cursor(code: &str) {
    if stdout().is_terminal() {
        print!("{code}");
        let _ = stdout().flush();
    } else {
        eprint!("{code}");
    }
}

// The cursor stays hidden until somebody can type again, also while the answer arrives.
fn hide_cursor() {
    if !HIDDEN.swap(true, Ordering::Relaxed) {
        crate::console::on_interrupt();
        cursor("\x1b[?25l");
    }
}

pub fn show_cursor() {
    if HIDDEN.swap(false, Ordering::Relaxed) {
        cursor("\x1b[?25h");
    }
}

// Ctrl+C ends the program without the normal exit.
#[cfg(windows)]
pub fn interrupted() {
    if HIDDEN.load(Ordering::Relaxed) {
        cursor("\x1b[?25h");
    }
}

// A signal handler must not print in the normal way, because a lock can be busy.
#[cfg(unix)]
pub fn interrupted(signal: i32) {
    let send = |code: &[u8]| unsafe {
        if HIDDEN.load(Ordering::Relaxed) {
            libc::write(if libc::isatty(1) == 1 { 1 } else { 2 }, code.as_ptr().cast(), code.len());
        }
    };
    send(b"\x1b[?25h");
    let _ = signal_hook::low_level::emulate_default_handler(signal);
    // Only Ctrl+Z comes back here, after `fg`.
    send(b"\x1b[?25l");
}

static STATUS: Mutex<Option<String>> = Mutex::new(None);

pub fn status(text: &str) {
    static START: Once = Once::new();
    // The hotkey screen reads a pipe, so it must ask for the animation.
    if !std::io::stderr().is_terminal() && std::env::var_os("A_ANIMATE").is_none() {
        return;
    }
    hide_cursor();
    *STATUS.lock().unwrap() = Some(text.to_string());
    START.call_once(|| {
        std::thread::spawn(|| {
            let mut shown = None;
            for letter in LETTERS.chars().flat_map(|c| [c; TICKS_PER_LETTER]).cycle() {
                // Holding the lock prevents a late frame after end_status().
                let status = STATUS.lock().unwrap();
                let next = status.clone().map(|text| (letter, text));
                if let Some((letter, text)) = next.as_ref().filter(|_| next != shown) {
                    eprint!("\r{} {DIM}{text}{OFF}\x1b[K", BRAND.replace('a', &letter.to_string()));
                    let _ = std::io::stderr().flush();
                }
                drop(status);
                shown = next;
                std::thread::sleep(TICK);
            }
        });
    });
}

pub fn end_status() {
    if STATUS.lock().unwrap().take().is_some() {
        eprint!("\r\x1b[K");
        let _ = std::io::stderr().flush();
    }
}

// Moves a word that does not fit to the next line. Text arrives in pieces, so a part of the word can already show.
pub struct Wrap {
    width: usize,
    col: usize,
    line: String,
    word: String,
    fence: bool,
}

impl Wrap {
    // The cursor is at `col`. Text for a file or another program stays as it is.
    pub fn new(col: usize) -> Wrap {
        let shows = stdout().is_terminal() || std::env::var_os("A_ANIMATE").is_some();
        let cols = terminal::size().ok().filter(|_| shows).map_or(0, |s| s.0 as usize);
        Wrap::with(cols, col)
    }

    fn with(cols: usize, col: usize) -> Wrap {
        // The last column stays empty, because terminals disagree about the cursor there.
        Wrap { width: cols.saturating_sub(1), col, line: String::new(), word: String::new(), fence: false }
    }

    // A line break in a command, code or a table would change it.
    fn fixed(&self) -> bool {
        self.fence || ["$ ", "    ", "\t", "|", "```"].iter().any(|s| self.line.starts_with(s))
    }

    pub fn push(&mut self, text: &str) -> String {
        if self.width < 10 {
            return text.into();
        }
        let mut out = String::new();
        for c in text.chars() {
            if c == '\n' {
                self.fence ^= self.line.trim_start().starts_with("```");
                self.line.clear();
                self.word.clear();
                self.col = 0;
                out.push(c);
                continue;
            }
            let n = if c == '\t' { 8 - self.col % 8 } else { c.width().unwrap_or(0) };
            self.line.push(c);
            let word = self.word.width();
            if self.col + n > self.width && !self.fixed() {
                if c.is_whitespace() {
                    self.word.clear();
                    self.col = self.width;
                    continue;
                }
                // The terminal itself breaks a word that is longer than a line.
                if word + n <= self.width {
                    if word > 0 {
                        out += &format!("\x1b[{word}D\x1b[K");
                    }
                    out.push('\n');
                    out += &self.word;
                    self.col = word;
                }
            }
            self.col = if self.col + n > self.width + 1 { n } else { self.col + n };
            // Chinese and Japanese text has no spaces and can break after each letter.
            if c.is_whitespace() || n == 2 {
                self.word.clear();
            } else {
                self.word.push(c);
            }
            out.push(c);
        }
        out
    }
}

fn visible(s: &str) -> usize {
    clip_at(s, usize::MAX).1
}

fn clip(s: &str, width: usize) -> String {
    clip_at(s, width).0
}

// Counts only what shows on the screen, so color codes do not use width.
fn clip_at(s: &str, width: usize) -> (String, usize) {
    let (mut out, mut n, mut code) = (String::new(), 0, false);
    for c in s.chars() {
        if c == '\x1b' {
            code = true;
        }
        if code {
            out.push(c);
            code = c != 'm';
        } else if n < width {
            out.push(c);
            n += 1;
        }
    }
    (out, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(l: &mut List, codes: &[KeyCode]) -> Option<Option<Vec<usize>>> {
        codes.iter().map(|c| l.key(KeyEvent::new(*c, KeyModifiers::NONE))).last().flatten()
    }

    fn rows() -> Vec<Row> {
        ["alpha", "beta", "gamma"].iter().map(|t| row("H", *t, "note")).collect()
    }

    #[test]
    fn filter_then_enter_gives_the_original_index() {
        let rows = rows();
        let mut l = List { title: "t", rows: &rows, marks: None, filter: String::new(), at: 0 };
        let r = press(&mut l, &[KeyCode::Char('g'), KeyCode::Char('a'), KeyCode::Char('m'), KeyCode::Enter]);
        assert_eq!(r, Some(Some(vec![2])));
    }

    #[test]
    fn enter_with_nothing_checked_takes_the_current_row() {
        let rows = rows();
        let mut l = List { title: "t", rows: &rows, marks: Some(vec![false; 3]), filter: String::new(), at: 0 };
        assert_eq!(press(&mut l, &[KeyCode::Down, KeyCode::Enter]), Some(Some(vec![1])));
        let r = press(&mut l, &[KeyCode::Char(' '), KeyCode::Down, KeyCode::Char(' '), KeyCode::Enter]);
        assert_eq!(r, Some(Some(vec![1, 2])));
    }

    // The lines on a screen of 20 columns. A line that only the terminal broke is still one line, with the text in pieces of `size` letters.
    fn wrapped(text: &str, size: usize) -> Vec<String> {
        let mut screen = vt100::Parser::new(12, 20, 0);
        screen.process(b"fake: ");
        let mut wrap = Wrap::with(20, 6);
        for piece in text.chars().collect::<Vec<_>>().chunks(size) {
            screen.process(wrap.push(&piece.iter().collect::<String>()).replace('\n', "\r\n").as_bytes());
        }
        screen.screen().contents().lines().map(|l| l.trim_end().to_string()).collect()
    }

    // Traces: ASK-WRAP
    #[test]
    fn a_word_moves_to_the_next_line() {
        for (text, rows) in [
            ("It says that it can't be used here", &["fake: It says that", "it can't be used", "here"][..]),
            ("exactly 13chr then", &["fake: exactly 13chr", "then"]),
            ("a word\n\nnew line", &["fake: a word", "", "new line"]),
            ("see https://example.com/a/long/path now", &["fake: see", "https://example.com/a/long/path now"]),
            ("ok\n$ git log --oneline -n 3", &["fake: ok", "$ git log --oneline -n 3"]),
            ("ok\n```\nlet number = compute(1);\n```\nand more words after it", &["fake: ok", "```", "let number = compute(1);", "```", "and more words", "after it"]),
            ("\u{4f60}\u{597d}\u{4f60}\u{597d}\u{4f60}\u{597d}\u{4f60}\u{597d}", &["fake: \u{4f60}\u{597d}\u{4f60}\u{597d}\u{4f60}\u{597d}", "\u{4f60}\u{597d}"]),
        ] {
            for size in [1, 3, 100] {
                assert_eq!(wrapped(text, size), rows, "{text:?} in pieces of {size}");
            }
        }
    }

    // Traces: ASK-SKILLS
    #[test]
    fn tab_completes_a_name() {
        let names: Vec<String> = ["/pdf", "/park", "/pane", "/pane-send"].map(String::from).into();
        assert_eq!(complete("/pd", &names), ("/pdf ".into(), vec![]));
        assert_eq!(complete("/pa", &names).0, "/pa");
        assert_eq!(complete("/pan", &names), ("/pane".into(), vec!["/pane".into(), "/pane-send".into()]));
        assert_eq!(complete("/x", &names), ("/x".into(), vec![]));
    }

    #[test]
    fn a_frame_never_wraps_or_leaves_the_screen() {
        let rows: Vec<Row> = (0..50).map(|i| row("H", format!("model {i}"), "x".repeat(200))).collect();
        for at in [0, 25, 49] {
            let l = List { title: "t", rows: &rows, marks: None, filter: String::new(), at };
            let f = l.frame(60, 20);
            assert!(f.len() < 20);
            assert!(f.iter().all(|s| visible(s) < 60));
            assert!(f.iter().any(|s| s.contains(&format!("> model {at}{OFF}"))), "{at}");
        }
    }
}
