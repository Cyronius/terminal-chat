use crate::timeline::shorten;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_RESULT: usize = 8000;
const TIME_LIMIT: Duration = Duration::from_secs(120);
const SKIP: &[&str] = &[".git", "target", "node_modules", ".venv", "dist"];

pub struct Tools {
    pub folder: PathBuf,
    pub deny: Vec<String>,
    allowed: HashSet<String>,
    // The content that the agent saw, so it cannot overwrite somebody else's change.
    seen: HashMap<PathBuf, String>,
}

#[derive(Debug, PartialEq)]
pub enum Permission {
    Allow,
    // The text names what "always" covers. None means that only "once" is possible.
    Ask(Option<String>),
    Deny(String),
}

pub fn definitions() -> Value {
    let tool = |name: &str, about: &str, args: Value, needed: &[&str]| {
        json!({"type": "function", "function": {
            "name": name, "description": about,
            "parameters": {"type": "object", "properties": args, "required": needed},
        }})
    };
    let text = |about: &str| json!({"type": "string", "description": about});
    json!([
        tool("read_file", "Read a text file. Lines are numbered.",
            json!({"path": text("File path"), "start": {"type": "integer", "description": "First line, from 1"}}), &["path"]),
        tool("list_folder", "List the files in a folder.", json!({"path": text("Folder path")}), &["path"]),
        tool("search", "Find text in the files of a folder.",
            json!({"text": text("Exact text to find"), "path": text("Folder path")}), &["text"]),
        tool("edit_file", "Replace text in a file. Read the file first.",
            json!({"path": text("File path"), "old": text("Exact text that occurs once"), "new": text("New text")}), &["path", "old", "new"]),
        tool("write_file", "Create a file, or replace all of it.",
            json!({"path": text("File path"), "content": text("Complete content")}), &["path", "content"]),
        tool("run", "Run one command in the user's shell. It cannot ask for input.",
            json!({"command": text("The command")}), &["command"]),
    ])
}

fn arg<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args[name].as_str().with_context(|| format!("the argument \"{name}\" is missing"))
}

impl Tools {
    pub fn new(folder: PathBuf, deny: Vec<String>) -> Tools {
        let folder = plain(&folder.canonicalize().unwrap_or(folder));
        Tools { folder, deny, allowed: HashSet::new(), seen: HashMap::new() }
    }

    pub fn always(&mut self, what: String) {
        self.allowed.insert(what);
    }

    // Follows links in the part that exists, so a link cannot lead out of the folder unseen.
    fn path(&self, text: &str) -> PathBuf {
        let mut full = PathBuf::new();
        for c in self.folder.join(text).components() {
            match c {
                Component::ParentDir => {
                    full.pop();
                }
                Component::CurDir => {}
                c => full.push(c),
            }
        }
        for a in full.clone().ancestors() {
            if let Ok(real) = a.canonicalize() {
                let rest = full.strip_prefix(a).unwrap_or(Path::new(""));
                let real = plain(&real);
                return if rest.as_os_str().is_empty() { real } else { real.join(rest) };
            }
        }
        full
    }

    fn inside(&self, path: &Path) -> bool {
        path.starts_with(&self.folder)
    }

    pub fn permission(&self, name: &str, args: &Value) -> Permission {
        let path = self.path(args["path"].as_str().unwrap_or("."));
        let what = match name {
            "read_file" | "list_folder" | "search" if self.inside(&path) => return Permission::Allow,
            "edit_file" | "write_file" if self.inside(&path) => Some("edits in this folder".to_string()),
            "run" => {
                let command = args["command"].as_str().unwrap_or("");
                if let Some(rule) = self.deny.iter().find(|r| denied(command, r)) {
                    return Permission::Deny(format!("the config file denies \"{rule}\""));
                }
                family(command)
            }
            _ => None,
        };
        match what {
            Some(w) if self.allowed.contains(&w) => Permission::Allow,
            w => Permission::Ask(w),
        }
    }

    // What the user sees before the decision.
    pub fn preview(&self, name: &str, args: &Value) -> Result<String> {
        let path = self.path(args["path"].as_str().unwrap_or("."));
        Ok(match name {
            "edit_file" | "write_file" => {
                let (old, new) = self.change(name, args)?;
                format!("{} {}\n{}", if old.is_empty() { "create" } else { "change" }, path.display(), diff(&old, &new))
            }
            "run" => format!("run  {}", show(arg(args, "command")?)),
            _ => format!("{name}  {}", path.display()),
        })
    }

    fn change(&self, name: &str, args: &Value) -> Result<(String, String)> {
        let path = self.path(arg(args, "path")?);
        let old = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && name == "write_file" => {
                return Ok((String::new(), arg(args, "content")?.to_string()));
            }
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        match self.seen.get(&path) {
            None => bail!("read {} first", path.display()),
            Some(h) if *h != hash(&old) => bail!("{} changed after you read it. Read it again", path.display()),
            _ => {}
        }
        if name == "write_file" {
            return Ok((old, arg(args, "content")?.to_string()));
        }
        // Models write \n, but the file can use the line ends of Windows.
        let windows = old.contains("\r\n");
        let fit = |t: &str| if windows { t.replace("\r\n", "\n").replace('\n', "\r\n") } else { t.to_string() };
        let (from, to) = (fit(arg(args, "old")?), fit(arg(args, "new")?));
        match old.matches(&from).count() {
            _ if from.is_empty() => bail!("\"old\" is empty"),
            1 => Ok((old.clone(), old.replacen(&from, &to, 1))),
            0 => bail!("\"old\" does not occur in the file"),
            n => bail!("\"old\" occurs {n} times. Include more text around it"),
        }
    }

    pub fn call(&mut self, name: &str, args: &Value, stop: &AtomicBool) -> Result<String> {
        let path = self.path(args["path"].as_str().unwrap_or("."));
        match name {
            "read_file" => {
                let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
                let text = String::from_utf8(bytes).ok().context("this is not a text file")?;
                self.seen.insert(path, hash(&text));
                let start = args["start"].as_u64().unwrap_or(1).max(1) as usize;
                let total = text.lines().count();
                let mut out = String::new();
                for (n, l) in text.lines().enumerate().skip(start - 1) {
                    if out.len() + l.len() > MAX_RESULT && !out.is_empty() {
                        out += &format!("[{total} lines in total. Continue with start={}]", n + 1);
                        break;
                    }
                    out += &format!("{}\t{}\n", n + 1, shorten(l, MAX_RESULT));
                }
                Ok(if out.is_empty() { "(empty)".into() } else { out })
            }
            "list_folder" => {
                let mut names: Vec<String> = std::fs::read_dir(&path)
                    .with_context(|| format!("cannot list {}", path.display()))?
                    .flatten()
                    .map(|e| {
                        let end = if e.path().is_dir() { "/" } else { "" };
                        format!("{}{end}", e.file_name().to_string_lossy())
                    })
                    .collect();
                names.sort();
                Ok(shorten(&names.join("\n"), MAX_RESULT))
            }
            "search" => {
                let mut hits = Vec::new();
                search(&path, arg(args, "text")?, &self.folder, &mut hits, stop);
                Ok(if hits.is_empty() { "nothing found".into() } else { shorten(&hits.join("\n"), MAX_RESULT) })
            }
            "edit_file" | "write_file" => {
                let (_, new) = self.change(name, args)?;
                std::fs::create_dir_all(path.parent().context("no folder")?)?;
                std::fs::write(&path, &new).with_context(|| format!("cannot write {}", path.display()))?;
                self.seen.insert(path, hash(&new));
                Ok("done".into())
            }
            "run" => run(arg(args, "command")?, &self.folder, stop),
            _ => bail!("there is no tool named {name}"),
        }
    }
}

// Windows adds \\?\ to real paths, and programs and people do not expect it.
fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.into(),
        _ => p.into(),
    }
}

fn hash(t: &str) -> String {
    format!("{:x}", Sha256::digest(t.as_bytes()))
}

const JOINERS: &[char] = &[';', '&', '|', '<', '>', '$', '`', '(', ')', '{', '}', '\n', '\r'];

const WITH_SUBCOMMANDS: &[&str] = &["git", "cargo", "npm", "pnpm", "yarn", "dotnet", "docker", "kubectl", "gh", "go", "uv"];

// "git status -s" belongs to "git status". For "rm a.txt", only the same command counts.
fn family(command: &str) -> Option<String> {
    if command.contains(JOINERS) {
        return None;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    match words[..] {
        [] => None,
        [first, second, ..] if WITH_SUBCOMMANDS.contains(&first) && !second.starts_with('-') => Some(format!("{first} {second}")),
        _ => Some(words.join(" ")),
    }
}

fn denied(command: &str, rule: &str) -> bool {
    let words = |t: &str| t.to_lowercase().split_whitespace().map(String::from).collect::<Vec<_>>();
    let rule = words(rule);
    !rule.is_empty() && command.split(JOINERS).any(|part| words(part).starts_with(&rule))
}

// Shows control characters, because they could hide a part of a command.
pub fn show(t: &str) -> String {
    t.chars().map(|c| if c.is_control() && c != '\n' && c != '\t' { '\u{fffd}' } else { c }).collect()
}

pub fn diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let room = a.len().min(b.len()) - same;
    let end = a.iter().rev().zip(b.iter().rev()).take(room).take_while(|(x, y)| x == y).count();
    let first = same.saturating_sub(2);
    let mut out = String::new();
    let mut add = |lines: &[&str], start: usize, sign: &str, color: &str| {
        for (i, l) in lines.iter().enumerate() {
            out += &format!("\x1b[{color}m{:>5} {sign} {}\x1b[0m\n", start + i + 1, show(l));
        }
    };
    add(&a[first..same], first, " ", "2");
    add(&a[same..a.len() - end], same, "-", "31");
    add(&b[same..b.len() - end], same, "+", "32");
    let after = b.len() - end;
    add(&b[after..(after + 2).min(b.len())], after, " ", "2");
    out
}

fn search(dir: &Path, text: &str, root: &Path, hits: &mut Vec<String>, stop: &AtomicBool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if hits.len() >= 80 || stop.load(Ordering::Relaxed) {
            return;
        }
        let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() && !SKIP.contains(&name.as_str()) {
            search(&path, text, root, hits, stop);
        } else if kind.is_file() && e.metadata().is_ok_and(|m| m.len() < 2_000_000) {
            let Ok(content) = std::fs::read_to_string(&path) else { continue };
            let shown = path.strip_prefix(root).unwrap_or(&path).display().to_string();
            for (n, l) in content.lines().enumerate().filter(|(_, l)| l.contains(text)).take(10) {
                hits.push(format!("{shown}:{}: {}", n + 1, shorten(l.trim(), 200)));
            }
        }
    }
}

fn run(command: &str, folder: &Path, stop: &AtomicBool) -> Result<String> {
    let mut child = crate::shells::one_command(command)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot start the shell")?;
    let pipes: [Option<Box<dyn Read + Send>>; 2] =
        [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
    let (tx, rx) = std::sync::mpsc::channel();
    for mut p in pipes.into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut b = [0u8; 8192];
            while let Ok(n) = p.read(&mut b) {
                if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let began = Instant::now();
    let mut out = Vec::new();
    let end = loop {
        while let Ok(b) = rx.try_recv() {
            out.extend(b);
        }
        if let Some(code) = child.try_wait()? {
            break format!("[exit code {}]", code.code().unwrap_or(-1));
        }
        let stopped = stop.load(Ordering::Relaxed);
        if stopped || began.elapsed() > TIME_LIMIT {
            kill_tree(&mut child);
            break if stopped { "[stopped by the user]".into() } else { "[stopped after 120 seconds]".to_string() };
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // A program that stays in the background can keep the pipe open, so do not wait for its end.
    while let Ok(b) = rx.recv_timeout(Duration::from_millis(200)) {
        out.extend(b);
    }
    let text = String::from_utf8_lossy(&out).replace("\r\n", "\n");
    Ok(format!("{}\n{end}", shorten(text.trim_end(), MAX_RESULT)))
}

fn kill_tree(child: &mut std::process::Child) {
    if cfg!(windows) {
        let id = child.id().to_string();
        let _ = Command::new("taskkill").args(["/PID", &id, "/T", "/F"]).output();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    const GO: AtomicBool = AtomicBool::new(false);

    fn tools(d: &tempfile::TempDir) -> Tools {
        Tools::new(d.path().into(), vec!["git push".into()])
    }

    // Traces: ASK-AGENT-PERMISSION
    #[test]
    fn reading_is_free_only_inside_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let t = tools(&d);
        for (path, free) in [("a.txt", true), ("sub/../a.txt", true), ("../a.txt", false), ("sub/../../a.txt", false), ("C:/Windows/win.ini", false)] {
            let p = t.permission("read_file", &json!({"path": path}));
            assert_eq!(p == Permission::Allow, free, "{path}");
        }
        assert_eq!(t.permission("write_file", &json!({"path": "../x"})), Permission::Ask(None));
        assert_eq!(t.permission("unknown", &json!({})), Permission::Ask(None));
    }

    // Traces: ASK-AGENT-PERMISSION
    #[test]
    fn always_covers_one_command_family() {
        let d = tempfile::tempdir().unwrap();
        let mut t = tools(&d);
        let ask = |t: &Tools, c: &str| t.permission("run", &json!({"command": c}));
        assert_eq!(ask(&t, "git status -s"), Permission::Ask(Some("git status".into())));
        t.always("git status".into());
        assert_eq!(ask(&t, "git status"), Permission::Allow);
        for c in ["git status; rm x", "git status && rm x", "git status | sh", "git status > x", "git status $(rm x)", "git status `rm x`", "git status\nrm x"] {
            assert_eq!(ask(&t, c), Permission::Ask(None), "{c}");
        }
        assert_eq!(ask(&t, "git commit"), Permission::Ask(Some("git commit".into())));
        t.always("rm a.txt".into());
        assert_eq!(ask(&t, "rm a.txt b.txt"), Permission::Ask(Some("rm a.txt b.txt".into())));
        assert_eq!(ask(&t, "git -c x status"), Permission::Ask(Some("git -c x status".into())));
    }

    // Traces: ASK-AGENT-PERMISSION
    #[test]
    fn a_deny_rule_wins() {
        let d = tempfile::tempdir().unwrap();
        let mut t = tools(&d);
        t.always("git push".into());
        for c in ["git push", "GIT  push origin", "ls && git push -f"] {
            assert!(matches!(t.permission("run", &json!({"command": c})), Permission::Deny(_)), "{c}");
        }
        assert!(!matches!(t.permission("run", &json!({"command": "git pushx"})), Permission::Deny(_)));
    }

    // Traces: ASK-AGENT-TOOLS
    #[test]
    fn an_edit_needs_a_fresh_read_and_one_match() {
        let d = tempfile::tempdir().unwrap();
        let mut t = tools(&d);
        let f = d.path().join("a.txt");
        std::fs::write(&f, "one\r\ntwo\r\ntwo\r\n").unwrap();
        let edit = |old: &str, new: &str| json!({"path": "a.txt", "old": old, "new": new});
        let err = |r: Result<String>| r.unwrap_err().to_string();
        assert!(err(t.call("edit_file", &edit("one", "1"), &GO)).contains("first"));
        t.call("read_file", &json!({"path": "a.txt"}), &GO).unwrap();
        assert!(err(t.call("edit_file", &edit("two", "2"), &GO)).contains("2 times"));
        t.call("edit_file", &edit("one\ntwo", "1\n2"), &GO).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "1\r\n2\r\ntwo\r\n");
        std::fs::write(&f, "changed").unwrap();
        assert!(err(t.call("write_file", &json!({"path": "a.txt", "content": "x"}), &GO)).contains("changed after"));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "changed");
    }

    // Traces: ASK-AGENT-TOOLS
    #[test]
    fn commands_give_output_and_exit_code() {
        let d = tempfile::tempdir().unwrap();
        let out = run("echo hello; exit 3", d.path(), &GO).unwrap();
        assert!(out.starts_with("hello") && out.ends_with("[exit code 3]"), "{out}");
        let stop = AtomicBool::new(true);
        assert!(run("sleep 20", d.path(), &stop).unwrap().contains("stopped by the user"));
    }

    #[test]
    fn search_and_list_find_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        std::fs::create_dir_all(d.path().join("target")).unwrap();
        std::fs::write(d.path().join("sub/x.rs"), "a\nlet needle = 1;\n").unwrap();
        std::fs::write(d.path().join("target/y.rs"), "needle").unwrap();
        let mut t = tools(&d);
        let s = t.call("search", &json!({"text": "needle"}), &GO).unwrap().replace('\\', "/");
        assert_eq!(s, "sub/x.rs:2: let needle = 1;");
        assert_eq!(t.call("list_folder", &json!({"path": "."}), &GO).unwrap(), "sub/\ntarget/");
    }

    #[test]
    fn a_diff_shows_only_the_change() {
        let d = diff("a\nb\nc\nd\ne", "a\nb\nX\nd\ne");
        assert!(d.contains("3 - c") && d.contains("3 + X") && !d.contains("- d"));
        assert_eq!(diff("", "x\ny").matches(" + ").count(), 2);
        assert!(show("rm x\x1b[2K").contains('\u{fffd}'));
    }
}
