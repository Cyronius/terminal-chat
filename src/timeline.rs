use std::path::PathBuf;

const MAX_OUTPUT: usize = 3000;
const MAX_TOTAL: usize = 10_000;
const MAX_ENTRIES: usize = 60;
const MAX_SAVED: usize = 1_000_000;

pub struct Entry {
    pub cmd: String,
    pub exit: Option<i32>,
    pub output: String,
}

#[derive(Default)]
pub struct Timeline {
    // The number is the name of the file with the complete output.
    entries: Vec<(usize, Entry)>,
    next: usize,
    // Where the agent can find complete outputs.
    folder: Option<PathBuf>,
}

pub fn is_clear(cmd: &str) -> bool {
    matches!(cmd.trim().to_lowercase().as_str(), "cls" | "clear" | "clear-host")
}

impl Timeline {
    pub fn new(folder: PathBuf) -> Timeline {
        Timeline { folder: Some(folder), ..Default::default() }
    }

    pub fn add(&mut self, e: Entry) {
        if is_clear(&e.cmd) {
            self.entries.clear();
            if let Some(f) = &self.folder {
                let _ = std::fs::remove_dir_all(f);
            }
            return;
        }
        if e.cmd.trim().is_empty() {
            return;
        }
        self.next += 1;
        if let Some(f) = self.folder.as_ref().filter(|_| e.output.len() > MAX_OUTPUT / 2) {
            let _ = std::fs::create_dir_all(f);
            let _ = std::fs::write(f.join(self.next.to_string()), shorten(&e.output, MAX_SAVED));
        }
        self.entries.push((self.next, Entry { output: condense(&e.output, MAX_OUTPUT), ..e }));
        if self.entries.len() > MAX_ENTRIES {
            let (n, _) = self.entries.remove(0);
            if let Some(f) = &self.folder {
                let _ = std::fs::remove_file(f.join(n.to_string()));
            }
        }
    }

    // Old outputs go first. The commands stay, because they are short and show what the user did.
    pub fn render(&self, running: Option<&Entry>) -> String {
        let live = running.map(|e| Entry { cmd: e.cmd.clone(), exit: None, output: condense(&e.output, MAX_OUTPUT) });
        let all: Vec<(usize, &Entry)> = self.entries.iter().map(|(n, e)| (*n, e)).chain(live.iter().map(|e| (0, e))).collect();
        let mut room = MAX_TOTAL;
        let mut parts = Vec::new();
        for (i, (n, e)) in all.iter().enumerate().rev() {
            let again = all[i + 1..].iter().any(|(_, later)| later.cmd.trim() == e.cmd.trim());
            let lines = e.output.lines().count();
            let output = match e.output.len() {
                0 => String::new(),
                _ if again && lines > 3 => format!("[output #{n} removed, because the same command ran again later]"),
                // The newest output always stays.
                len if len <= room || i + 1 == all.len() => e.output.clone(),
                _ => format!("[output #{n} removed: {lines} lines]"),
            };
            room = room.saturating_sub(output.len() + e.cmd.len());
            let end = e.exit.map_or("[still running]".to_string(), |c| format!("[exit code {c}]"));
            let gap = if output.is_empty() { "" } else { "\n" };
            parts.push(format!("$ {}\n{output}{gap}{end}\n\n", shorten(&e.cmd, MAX_OUTPUT)));
        }
        parts.reverse();
        parts.concat()
    }
}

// Shortens output only when it is too long: similar lines first, then the middle, but not its errors.
pub fn condense(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    let text = squeeze(text);
    if text.len() <= max {
        return text;
    }
    let (head, tail) = (max / 4, max / 2);
    let start = cut(&text, head, false);
    let end = cut(&text, text.len() - tail, true);
    let middle = &text[start..end];
    let mut errors = String::new();
    for l in middle.lines().filter(|l| is_error(l)) {
        let l = shorten(l.trim_end(), 300);
        if errors.len() + l.len() > max / 4 {
            break;
        }
        errors += &format!("{l}\n");
    }
    let what = if errors.is_empty() { "removed" } else { "removed, except these errors" };
    format!("{}\n[... {} characters {what} ...]\n{errors}{}", text[..start].trim_end(), middle.len(), text[end..].trim_start_matches('\n'))
}

// A place near `at`, at the end of a line if there is one close.
fn cut(text: &str, mut at: usize, up: bool) -> usize {
    while !text.is_char_boundary(at) {
        at = if up { at + 1 } else { at - 1 };
    }
    let near = |n: usize| n < 300;
    if up {
        text[at..].find('\n').filter(|n| near(*n)).map_or(at, |n| at + n + 1)
    } else {
        text[..at].rfind('\n').filter(|n| near(at - n)).map_or(at, |n| n + 1)
    }
}

fn is_error(line: &str) -> bool {
    let l = line.to_lowercase();
    ["error", "fail", "exception", "panicked", "fatal", "cannot", "can't", "not found", "denied", "traceback", "undefined"].iter().any(|w| l.contains(w))
}

// "Downloaded 10%" and "Downloaded 11%" are the same line with other numbers.
fn squeeze(text: &str) -> String {
    let shape = |l: &str| -> String { l.chars().filter(|c| !c.is_ascii_digit() && !"#=>.-|/\\ \u{2588}\u{2591}".contains(*c)).collect() };
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let kind = shape(lines[i]);
        let same = lines[i..].iter().take_while(|l| shape(l) == kind).count();
        if same > 4 && !is_error(lines[i]) {
            out.extend([lines[i].to_string(), format!("[... {} similar lines ...]", same - 2), lines[i + same - 1].to_string()]);
        } else {
            out.extend(lines[i..i + same].iter().map(|l| l.to_string()));
        }
        i += same;
    }
    out.join("\n")
}

// Keeps the start and more of the end, because errors are usually last.
pub fn shorten(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut head = max / 3;
    while !s.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = s.len() - (max - max / 3);
    while !s.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}\n[... {} characters removed ...]\n{}", &s[..head], tail - head, &s[tail..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(cmd: &str, output: &str) -> Entry {
        Entry { cmd: cmd.into(), exit: Some(0), output: output.into() }
    }

    // Traces: ASK-CLEAR
    #[test]
    fn clear_forgets_earlier_commands() {
        for clear in ["clear", "cls", " Clear-Host "] {
            let mut t = Timeline::default();
            t.add(entry("cmd1", "one"));
            t.add(entry(clear, ""));
            t.add(entry("cmd2", "two"));
            assert_eq!(t.render(None), "$ cmd2\ntwo\n[exit code 0]\n\n");
        }
    }

    // Traces: ASK-LIMIT
    #[test]
    fn long_output_keeps_start_and_end() {
        let mut t = Timeline::default();
        t.add(entry("build", &format!("START{}é{}END", "x".repeat(5000), "é".repeat(5000))));
        let s = t.render(None);
        assert!(s.contains("START") && s.contains("END") && s.contains("characters removed"));
        assert!(s.len() < MAX_OUTPUT + 200);
    }

    // Traces: ASK-LIMIT
    #[test]
    fn oldest_entries_go_first() {
        let mut t = Timeline::default();
        for i in 0..20 {
            t.add(entry(&format!("cmd{i}"), &"x".repeat(1500)));
        }
        let s = t.render(None);
        assert!(s.contains("$ cmd0\n[output #1 removed: 1 lines]\n[exit code 0]") && s.contains(&format!("$ cmd19\n{}", "x".repeat(1500))));
        assert!(s.len() < MAX_TOTAL + 1500);
    }

    // Traces: ASK-COMPACT
    #[test]
    fn progress_and_repeats_go_before_errors() {
        let progress: String = (0..400).map(|i| format!("Downloaded {i} of 400 [{}>]\n", "=".repeat(i / 10))).collect();
        assert_eq!(condense("a\nb", 10), "a\nb");
        let s = condense(&format!("start\n{progress}done"), 3000);
        assert_eq!(s.lines().collect::<Vec<_>>()[..3], ["start", "Downloaded 0 of 400 [>]", "[... 398 similar lines ...]"]);
        assert!(s.ends_with("done"));
        let words = |i: usize| format!("{}{}\n", char::from(b'a' + (i % 26) as u8), " word".repeat(8));
        let long: String = (0..400).map(|i| if i == 200 { "error[E0502]: cannot borrow\n".into() } else { words(i) }).collect();
        let s = condense(&long, 3000);
        assert!(s.contains("except these errors") && s.contains("error[E0502]: cannot borrow") && s.len() < 3200, "{}", s.len());
        assert!(condense(&"\u{e9}".repeat(9000), 1000).len() < 1100);
    }

    // Traces: ASK-COMPACT
    #[test]
    fn a_later_run_replaces_an_earlier_one() {
        let mut t = Timeline::default();
        let four = "1\n2\n3\n4";
        t.add(entry("cargo test", four));
        t.add(entry("cargo test ", &format!("{four}\nok")));
        let s = t.render(None);
        assert!(s.contains("[output #1 removed, because the same command ran again later]") && s.contains("4\nok\n"), "{s}");
    }

    // Traces: ASK-COMPACT, ASK-CLEAR
    #[test]
    fn complete_outputs_are_saved_until_clear() {
        let d = tempfile::tempdir().unwrap();
        let folder = d.path().join("outputs");
        let mut t = Timeline::new(folder.clone());
        let long = format!("{}middle{}", "a b\n".repeat(2000), "c d\n".repeat(2000));
        t.add(entry("x", &long));
        assert_eq!(std::fs::read_to_string(folder.join("1")).unwrap(), long);
        t.add(entry("clear", ""));
        assert!(!folder.exists());
    }
}
