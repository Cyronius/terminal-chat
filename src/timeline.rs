const MAX_OUTPUT: usize = 3000;
const MAX_TOTAL: usize = 10_000;

pub struct Entry {
    pub cmd: String,
    pub exit: Option<i32>,
    pub output: String,
}

#[derive(Default)]
pub struct Timeline {
    entries: Vec<Entry>,
}

pub fn is_clear(cmd: &str) -> bool {
    matches!(cmd.trim().to_lowercase().as_str(), "cls" | "clear" | "clear-host")
}

impl Timeline {
    pub fn add(&mut self, e: Entry) {
        if is_clear(&e.cmd) {
            self.entries.clear();
        } else if !e.cmd.trim().is_empty() {
            self.entries.push(Entry { output: shorten(&e.output, MAX_OUTPUT), ..e });
        }
        let mut total = 0;
        let keep = self.entries.iter().rev().take_while(|e| {
            total += e.output.len() + e.cmd.len();
            total <= MAX_TOTAL
        });
        // The newest entry always stays, also when it is too large alone.
        let keep = keep.count().max(1).min(self.entries.len());
        self.entries.drain(..self.entries.len() - keep);
    }

    pub fn render(&self, running: Option<&Entry>) -> String {
        let mut s = String::new();
        for e in self.entries.iter().chain(running) {
            s.push_str(&format!("$ {}\n", shorten(&e.cmd, MAX_OUTPUT)));
            let out = shorten(&e.output, MAX_OUTPUT);
            if !out.is_empty() {
                s.push_str(&out);
                s.push('\n');
            }
            match e.exit {
                Some(c) => s.push_str(&format!("[exit code {c}]\n\n")),
                None => s.push_str("[still running]\n\n"),
            }
        }
        s
    }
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
        assert!(!s.contains("$ cmd0\n") && s.contains("$ cmd19\n"));
        assert!(s.len() < MAX_TOTAL + 500);
    }
}
