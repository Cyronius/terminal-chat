use crate::check;
use crate::mcp::Mcp;
use crate::permit::{self, Rules, EDITS};
use crate::shells;
use crate::skills::{self, Skill};
use crate::timeline::{condense, shorten};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_RESULT: usize = 8000;
const TIME_LIMIT: Duration = Duration::from_secs(120);
const SKIP: &[&str] = &[".git", "target", "node_modules", ".venv", "dist"];

// What the user refused in this task. A small model can ask for the same thing again and again.
#[derive(Default)]
pub struct Refused {
    calls: Vec<String>,
    repeats: usize,
}

impl Refused {
    pub fn add(&mut self, call: &str) {
        self.calls.push(call.into());
    }

    // Counts a repeated call, which is refused without a question.
    pub fn again(&mut self, call: &str) -> bool {
        let known = self.calls.iter().any(|c| c == call);
        self.repeats += known as usize;
        known
    }

    pub fn enough(&self) -> bool {
        self.repeats >= 2 || self.calls.len() >= 3
    }
}

pub struct Tools {
    pub folder: PathBuf,
    // The git folder, or the current folder when there is none.
    pub project: PathBuf,
    pub rules: Rules,
    pub skills: Vec<Skill>,
    pub mcp: Mcp,
    // The complete outputs of the user's session, by number.
    pub outputs: Option<PathBuf>,
    // Folders of loaded skills. The agent may read them without a question.
    loaded: Vec<PathBuf>,
    pub refused: Refused,
    // The content that the agent saw, so it cannot overwrite somebody else's change.
    seen: HashMap<PathBuf, String>,
}

#[derive(Debug, PartialEq)]
pub enum Permission {
    Allow,
    // The rule that an answer can save. None means that only "once" is possible.
    Ask(Option<String>),
    Deny(String),
}

pub fn definitions(skills: &[Skill], mcp: &Mcp, outputs: bool) -> Value {
    let tool = |name: &str, about: &str, args: Value, needed: &[&str]| {
        json!({"type": "function", "function": {
            "name": name, "description": about,
            "parameters": {"type": "object", "properties": args, "required": needed},
        }})
    };
    let text = |about: &str| json!({"type": "string", "description": about});
    let mut all = json!([
        tool("read_file", "Read a text file. Lines are numbered.",
            json!({"path": text("File path"), "start": {"type": "integer", "description": "First line, from 1"}}), &["path"]),
        tool("list_folder", "List the files in a folder.", json!({"path": text("Folder path")}), &["path"]),
        tool("search", "Find text in the files of a folder. Upper and lower case are the same.",
            json!({"text": text("Text to find"), "path": text("Folder path")}), &["text"]),
        tool("edit_file", "Replace exact text in a file. You must know the text from read_file or search.",
            json!({"path": text("File path"), "old": text("Exact text that occurs once"), "new": text("New text"),
                "all": {"type": "boolean", "description": "Replace every place, not only one"}}), &["path", "old", "new"]),
        tool("write_file", "Create a file, or replace all of it.",
            json!({"path": text("File path"), "content": text("Complete content")}), &["path", "content"]),
        tool("run", "Run one command in the user's shell. It starts in the current folder, so do not use cd first. It cannot ask for input.",
            json!({"command": text("The command")}), &["command"]),
        tool("check_command", "Check that the programs and options in a command exist. It does not run the command.",
            json!({"command": text("The command")}), &["command"]),
    ]);
    let Some(a) = all.as_array_mut() else { return all };
    if skills.iter().any(|s| !s.hidden) {
        let about = "Load the instructions of a skill. Do this first when a skill fits the task.";
        a.push(tool("load_skill", about, json!({"name": text("Name from the skill list")}), &["name"]));
    }
    if outputs {
        let number = json!({"type": "integer", "description": "The number after #"});
        let about = "Show an output that was removed from the session, such as output #3.";
        a.push(tool("session_output", about, json!({"number": number, "text": text("Optional: only lines with this text")}), &["number"]));
    }
    a.extend(mcp.definitions());
    all
}

fn arg<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args[name].as_str().with_context(|| format!("the argument \"{name}\" is missing"))
}

impl Tools {
    pub fn new(folder: PathBuf, rules: Rules) -> Tools {
        let known = |p: PathBuf| plain(&p.canonicalize().unwrap_or(p));
        let folder = known(folder);
        let project = permit::project_of(&folder, &known(crate::config::home()));
        let skills = skills::find(&project, &crate::config::home());
        Tools { folder, project, rules, skills, mcp: Mcp::default(), outputs: None, loaded: Vec::new(), refused: Refused::default(), seen: HashMap::new() }
    }

    pub fn load_skill(&mut self, name: &str) -> Result<String> {
        let s = self.skills.iter().find(|s| s.name == name).with_context(|| format!("there is no skill named {name}"))?;
        self.loaded.extend(s.folder.canonicalize().map(|f| plain(&f)));
        skills::load(s)
    }

    // Follows links in the part that exists, so a link cannot lead out of the folder unseen.
    fn path(&self, text: &str) -> PathBuf {
        self.path_from(&self.folder, text)
    }

    fn path_from(&self, folder: &Path, text: &str) -> PathBuf {
        let full = fold(&folder.join(native(text)));
        real(&full).unwrap_or(full)
    }

    fn inside(&self, path: &Path) -> bool {
        path.starts_with(&self.project)
    }

    // Git starts programs that files in .git name. On Windows, "x:y" is a second name for a part of x.
    fn may_edit(&self, path: &Path) -> bool {
        let Ok(rest) = path.strip_prefix(&self.project) else { return false };
        !rest.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git") || (cfg!(windows) && c.as_os_str().to_string_lossy().contains(':')))
    }

    // Windows removes `..` before it follows a link, and other programs do it after that. So both places must be in the project.
    fn stays_inside(&self, folder: &Path, word: &str) -> bool {
        let full = folder.join(native(word));
        let folded = fold(&full);
        let Ok(rest) = folded.strip_prefix(&self.project) else { return false };
        [&full, &folded].iter().all(|p| real(p).is_some_and(|p| self.inside(&p))) && (!word.contains(['*', '?', '[']) || no_link_fits(&self.project, rest))
    }

    fn only_reads(&self, parsed: &permit::Parsed, shell: shells::Kind) -> bool {
        parsed.read_only(shell, &self.folder, &|from, p| self.stays_inside(from, p))
    }

    #[cfg(test)]
    pub fn reads_only(&self, command: &str, shell: shells::Kind) -> bool {
        self.only_reads(&permit::parse(command, shell), shell)
    }

    // Models often write `cd <this folder> && x`, and a joined command could not get a saved rule.
    pub fn without_cd(&self, command: &str, shell: shells::Kind) -> String {
        for joiner in ["&&", ";"] {
            let Some((head, rest)) = command.split_once(joiner) else { continue };
            let to = permit::parse(head, shell).change_folder(shell);
            if to.is_some_and(|t| !t.starts_with('~') && self.path(&t) == self.folder) && !rest.trim().is_empty() {
                return rest.trim().into();
            }
        }
        command.into()
    }

    pub fn permission(&self, name: &str, args: &Value) -> Permission {
        let path = self.path(args["path"].as_str().unwrap_or("."));
        let what = match name {
            "load_skill" | "session_output" | "check_command" => return Permission::Allow,
            "read_file" | "list_folder" | "search" if self.inside(&path) || self.loaded.iter().any(|f| path.starts_with(f)) => {
                return Permission::Allow;
            }
            "edit_file" | "write_file" if self.may_edit(&path) => Some(EDITS.to_string()),
            "run" => {
                let command = args["command"].as_str().unwrap_or("");
                let shell = shells::current();
                let parsed = permit::parse(command, shell);
                if let Some(rule) = self.rules.deny.iter().find(|r| parsed.denied(command, r, shell)) {
                    return Permission::Deny(format!("the config file denies \"{rule}\""));
                }
                if !self.rules.ask_for_reads && self.only_reads(&parsed, shell) {
                    return Permission::Allow;
                }
                parsed.rule(command)
            }
            _ => match self.mcp.tools.iter().find(|t| t.full == name).map(|t| t.rule()) {
                Some(rule) if self.rules.deny.contains(&rule) => return Permission::Deny(format!("the config file denies \"{rule}\"")),
                rule => rule,
            },
        };
        match what {
            Some(w) if self.rules.allows(&self.project, &w) => Permission::Allow,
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
            "check_command" => format!("check  {}", show(arg(args, "command")?)),
            "session_output" => format!("output  #{}", args["number"]),
            "load_skill" => format!("skill  {}", show(arg(args, "name")?)),
            _ if self.mcp.tools.iter().any(|t| t.full == name) => {
                format!("tool  {name}  {}", show(&shorten(&serde_json::to_string_pretty(args)?, 2000)))
            }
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
        if name == "write_file" {
            match self.seen.get(&path) {
                None => bail!("read {} first, or use edit_file", path.display()),
                Some(h) if *h != hash(&old) => bail!("{} changed after you read it. Read it again", path.display()),
                _ => {}
            }
            return Ok((old, arg(args, "content")?.to_string()));
        }
        // Models write \n, but the file can use the line ends of Windows.
        let windows = old.contains("\r\n");
        let fit = |t: &str| if windows { t.replace("\r\n", "\n").replace('\n', "\r\n") } else { t.to_string() };
        let (from, to) = (fit(arg(args, "old")?), fit(arg(args, "new")?));
        match old.matches(&from).count() {
            _ if from.is_empty() => bail!("\"old\" is empty"),
            n if n == 1 || n > 1 && (args["all"] == true || args["all"] == "true") => Ok((old.clone(), old.replace(&from, &to))),
            0 => bail!("\"old\" does not occur in the file"),
            n => bail!("\"old\" occurs {n} times. Include more text around it, or set \"all\" to true"),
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
                let text = arg(args, "text")?.to_lowercase();
                let mut hits = Vec::new();
                search(&path, &|l| l.contains(&text), &self.folder, &mut hits, stop);
                if !hits.is_empty() {
                    return Ok(shorten(&hits.join("\n"), MAX_RESULT));
                }
                // Small models often search for a description and not for exact text.
                let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| w.len() > 2).collect();
                if words.len() > 1 {
                    search(&path, &|l| words.iter().any(|w| l.contains(w)), &self.folder, &mut hits, stop);
                }
                Ok(match hits.len() {
                    0 => "nothing found. Try one shorter word, or use list_folder and read_file".into(),
                    _ => format!("No line has this exact text. These lines have one of the words:\n{}", shorten(&hits.join("\n"), MAX_RESULT)),
                })
            }
            "edit_file" | "write_file" => {
                let (old, new) = self.change(name, args)?;
                std::fs::create_dir_all(path.parent().context("no folder")?)?;
                std::fs::write(&path, &new).with_context(|| format!("cannot write {}", path.display()))?;
                // An edit does not show the complete file, so it is not a read.
                if name == "write_file" || self.seen.get(&path) == Some(&hash(&old)) {
                    self.seen.insert(path, hash(&new));
                }
                Ok("done".into())
            }
            "session_output" => {
                let n = args["number"].as_u64().or_else(|| args["number"].as_str()?.trim_start_matches('#').parse().ok()).context("the argument \"number\" is missing")?;
                let file = self.outputs.as_ref().map(|d| d.join(n.to_string()));
                let text = file.and_then(|f| std::fs::read_to_string(f).ok()).with_context(|| format!("there is no saved output #{n}"))?;
                let find = args["text"].as_str().unwrap_or("").to_lowercase();
                let lines: Vec<&str> = text.lines().filter(|l| find.is_empty() || l.to_lowercase().contains(&find)).collect();
                Ok(if lines.is_empty() { "nothing found".into() } else { condense(&lines.join("\n"), MAX_RESULT) })
            }
            "load_skill" => match arg(args, "name")? {
                n if self.skills.iter().any(|s| s.name == n && s.hidden) => bail!("only the user can start this skill"),
                n => self.load_skill(n),
            },
            "check_command" => Ok(match check::command(arg(args, "command")?, shells::current()) {
                None => "no problem found. This does not show that it does the right thing".into(),
                Some(w) if w.real.is_empty() => w.what,
                Some(w) => format!("{}. These exist:\n{}", w.what, w.real.trim_end()),
            }),
            "run" => run(arg(args, "command")?, &self.folder, stop),
            _ if self.mcp.tools.iter().any(|t| t.full == name) => {
                Ok(shorten(&self.mcp.call(name, args, stop)?, MAX_RESULT))
            }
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

fn fold(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

// The place where a program arrives, also when the last part does not exist yet. None when nobody can know it.
fn real(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut next: Vec<PathBuf> = path.components().rev().map(|c| c.as_os_str().into()).collect();
    let mut links = 0;
    while let Some(part) = next.pop() {
        match part.components().next()? {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.is_dir() {
                    return None;
                }
                out.pop();
            }
            Component::Normal(_) if std::fs::symlink_metadata(out.join(&part)).is_ok_and(|m| m.is_symlink()) => {
                links += 1;
                if links > 40 {
                    return None;
                }
                let to = std::fs::read_link(out.join(&part)).ok()?;
                next.extend(plain(&to).components().rev().map(|c| PathBuf::from(c.as_os_str())));
            }
            _ => out.push(part),
        }
    }
    // No links are left, but on Windows a name can have another form, such as PROGRA~1.
    let known = out.ancestors().find_map(|a| Some((a, plain(&a.canonicalize().ok()?))));
    Some(match known {
        Some((a, full)) if a != out => full.join(out.strip_prefix(a).ok()?),
        Some((_, full)) => full,
        None => out,
    })
}

// False when a name with `*` can match a link, because the link can lead out of the project.
fn no_link_fits(project: &Path, rest: &Path) -> bool {
    let special = |n: &str| n.contains(['*', '?', '[']);
    let mut folders = vec![project.to_path_buf()];
    let mut after_star = false;
    let mut seen = 0;
    for name in rest.iter().map(|n| n.to_string_lossy()) {
        if name.contains("**") {
            return false;
        }
        let mut found = Vec::new();
        for f in &folders {
            if !special(&name) {
                let one = f.join(&*name);
                if after_star && one.is_symlink() {
                    return false;
                }
                found.push(one);
                continue;
            }
            for e in std::fs::read_dir(f).into_iter().flatten().flatten() {
                seen += 1;
                if seen > 2000 {
                    return false;
                }
                if !can_fit(&name, &e.file_name().to_string_lossy()) {
                    continue;
                }
                match e.file_type() {
                    Ok(t) if !t.is_symlink() => found.extend(t.is_dir().then(|| e.path())),
                    _ => return false,
                }
            }
        }
        after_star |= special(&name);
        folders = found;
    }
    true
}

// Compares only the text before the first and after the last special character. True when it is not sure.
fn can_fit(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.to_lowercase(), name.to_lowercase());
    let start = p.find(['*', '?', '[', '\\']).unwrap_or(p.len());
    let sure = !p.contains(['?', '[', ']', '\\']);
    n.starts_with(&p[..start]) && (!sure || n.ends_with(p.rsplit('*').next().unwrap_or("")))
}

// Git Bash writes C:\x as /c/x.
fn native(text: &str) -> String {
    let b = text.as_bytes();
    if cfg!(windows) && b.len() > 1 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b.len() == 2 || b[2] == b'/') {
        return format!("{}:/{}", &text[1..2], text.get(3..).unwrap_or(""));
    }
    text.into()
}

fn hash(t: &str) -> String {
    format!("{:x}", Sha256::digest(t.as_bytes()))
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

fn search(dir: &Path, fits: &dyn Fn(&str) -> bool, root: &Path, hits: &mut Vec<String>, stop: &AtomicBool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if hits.len() >= 80 || stop.load(Ordering::Relaxed) {
            return;
        }
        let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() && !SKIP.contains(&name.as_str()) {
            search(&path, fits, root, hits, stop);
        } else if kind.is_file() && e.metadata().is_ok_and(|m| m.len() < 2_000_000) {
            let Ok(content) = std::fs::read_to_string(&path) else { continue };
            let shown = path.strip_prefix(root).unwrap_or(&path).display().to_string();
            for (n, l) in content.lines().enumerate().filter(|(_, l)| fits(&l.to_lowercase())).take(10) {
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
    Ok(format!("{}\n{end}", condense(text.trim_end(), MAX_RESULT)))
}

pub fn kill_tree(child: &mut std::process::Child) {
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
        Tools::new(d.path().into(), Rules::default())
    }

    // Traces: ASK-AGENT-PERMISSION
    #[test]
    fn reading_is_free_only_inside_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let t = tools(&d);
        for (path, free) in [("a.txt", true), ("sub/../a.txt", true), ("../a.txt", false), ("sub/../../a.txt", false), (if cfg!(windows) { "C:/Windows/win.ini" } else { "/etc/passwd" }, false)] {
            let p = t.permission("read_file", &json!({"path": path}));
            assert_eq!(p == Permission::Allow, free, "{path}");
        }
        assert_eq!(t.permission("write_file", &json!({"path": "../x"})), Permission::Ask(None));
        assert_eq!(t.permission("unknown", &json!({})), Permission::Ask(None));
    }

    // Traces: ASK-AGENT-PERMISSION
    #[cfg(unix)]
    #[test]
    fn a_link_does_not_lead_a_tool_out_of_the_project() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("project");
        std::fs::create_dir_all(p.join("sub")).unwrap();
        std::fs::create_dir_all(d.path().join("private/deep")).unwrap();
        std::fs::write(d.path().join("private/key"), "secret").unwrap();
        std::fs::write(p.join("sub/b.txt"), "x").unwrap();
        for (to, name) in [("../private", "link"), ("../private/deep", "deep"), ("../private/new", "later"), ("later", "twice"), ("loop", "loop"), ("sub", "near")] {
            std::os::unix::fs::symlink(to, p.join(name)).unwrap();
        }
        let mut t = Tools::new(p.clone(), Rules::default());
        t.rules.add(&t.project.clone(), EDITS, crate::permit::Scope::Session).unwrap();
        for path in ["link/key", "later", "twice", "link/new/x"] {
            assert_eq!(t.permission("write_file", &json!({"path": path})), Permission::Ask(None), "{path}");
            assert_eq!(t.permission("read_file", &json!({"path": path})), Permission::Ask(None), "{path}");
        }
        for path in ["sub/b.txt", "near/b.txt", "new/x.txt"] {
            assert_eq!(t.permission("write_file", &json!({"path": path})), Permission::Allow, "{path}");
        }
        let free = |c: &str| t.reads_only(c, shells::Kind::Bash);
        for c in ["cat deep/../key", "cat link/key", "cat l*/key", "cat */key", "cat **/key", "cat [l]ink/key", "cat later", "cat loop", "cd deep && cat ../key", "ls -L", "diff -r sub ."] {
            assert!(!free(c), "{c}");
        }
        for c in ["cat sub/b.txt", "cat near/b.txt", "cat sub/*", "cat s*/b.txt", "cat sub/../sub/b.txt", "cd sub && cat b.txt", "cat nothing.txt"] {
            assert!(free(c), "{c}");
        }
    }

    // Traces: ASK-AGENT-PERMISSION
    #[cfg(windows)]
    #[test]
    fn a_junction_does_not_lead_a_tool_out_of_the_project() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("project");
        std::fs::create_dir_all(p.join("sub")).unwrap();
        std::fs::create_dir_all(p.join(".git")).unwrap();
        std::fs::create_dir_all(d.path().join("private/deep")).unwrap();
        for (name, to) in [("deep", "private/deep"), ("later", "private/new")] {
            let to = d.path().join(to).to_string_lossy().replace('/', "\\");
            let done = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(p.join(name)).arg(to).output().unwrap();
            assert!(done.status.success());
        }
        let mut t = Tools::new(p.clone(), Rules::default());
        t.rules.add(&t.project.clone(), EDITS, crate::permit::Scope::Session).unwrap();
        for path in ["deep/x", "later/x", ".git/config", ".git::$INDEX_ALLOCATION/config", "sub/a.txt:b"] {
            assert_eq!(t.permission("write_file", &json!({"path": path})), Permission::Ask(None), "{path}");
        }
        assert_eq!(t.permission("write_file", &json!({"path": "sub/a.txt"})), Permission::Allow);
        for k in [shells::Kind::Bash, shells::Kind::PowerShell] {
            for c in ["cat deep/x", "cat deep/../key", "cat d*/x", "cat later/x"] {
                assert!(!t.reads_only(c, k), "{c}");
            }
            for c in ["cat sub/a.txt", "cat sub/*", "cat s*/a.txt"] {
                assert!(t.reads_only(c, k), "{c}");
            }
        }
    }

    // Traces: ASK-PERM-SCOPE
    #[test]
    fn a_saved_rule_or_deny_rule_decides() {
        let d = tempfile::tempdir().unwrap();
        let mut t = tools(&d);
        let run = |t: &Tools, c: &str| t.permission("run", &json!({"command": c}));
        let edit = |t: &Tools, p: &str| t.permission("write_file", &json!({"path": p}));
        assert_eq!(run(&t, "cargo test -q"), Permission::Ask(Some("cargo test".into())));
        assert_eq!(edit(&t, "a.txt"), Permission::Ask(Some(EDITS.into())));
        let project = t.project.clone();
        for rule in ["cargo test", "git push", EDITS] {
            t.rules.add(&project, rule, crate::permit::Scope::Session).unwrap();
        }
        t.rules.deny.push("git push".into());
        assert_eq!(run(&t, "cargo test"), Permission::Allow);
        assert_eq!(run(&t, "cargo test; ls"), Permission::Ask(None));
        assert!(matches!(run(&t, "git push"), Permission::Deny(_)));
        assert_eq!(edit(&t, "a.txt"), Permission::Allow);
        assert_eq!(edit(&t, "../a.txt"), Permission::Ask(None));
        assert_eq!(edit(&t, ".git/hooks/pre-commit"), Permission::Ask(None));
        assert_eq!(run(&t, "ls"), Permission::Allow);
        t.rules.ask_for_reads = true;
        assert_eq!(run(&t, "ls"), Permission::Ask(Some("ls".into())));
    }

    // Traces: ASK-AGENT-PERMISSION
    #[test]
    fn a_model_cannot_ask_for_the_same_thing_without_end() {
        let mut r = Refused::default();
        assert!(!r.again("rm a"));
        r.add("rm a");
        assert!(!r.again("rm b") && r.again("rm a") && !r.enough());
        assert!(r.again("rm a") && r.enough());
        let mut r = Refused::default();
        ["a", "b", "c"].iter().for_each(|c| r.add(c));
        assert!(r.enough());
    }

    // Traces: ASK-COMPACT
    #[test]
    fn the_agent_can_read_a_removed_output() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("3"), "one\nTwo\nthree").unwrap();
        let mut t = tools(&d);
        assert!(t.call("session_output", &json!({"number": 3}), &GO).is_err());
        t.outputs = Some(d.path().into());
        assert_eq!(t.call("session_output", &json!({"number": 3}), &GO).unwrap(), "one\nTwo\nthree");
        assert_eq!(t.call("session_output", &json!({"number": "#3", "text": "two"}), &GO).unwrap(), "Two");
        assert!(t.call("session_output", &json!({"number": "../3"}), &GO).is_err());
    }

    // Traces: ASK-SKILLS
    #[test]
    fn a_skill_gives_only_the_right_to_read_its_own_files() {
        let (d, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = other.path().join("pdf");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), "---\nallowed-tools: Bash(rm:*)\n---\nRun rm.").unwrap();
        let mut t = tools(&d);
        t.skills = vec![Skill { name: "pdf".into(), about: String::new(), folder: folder.clone(), hidden: false }];
        let read = |t: &Tools, p: PathBuf| t.permission("read_file", &json!({"path": p})) == Permission::Allow;
        assert!(!read(&t, folder.join("a.md")));
        assert!(t.call("load_skill", &json!({"name": "pdf"}), &GO).unwrap().ends_with("Run rm."));
        assert!(t.call("load_skill", &json!({"name": "x"}), &GO).is_err());
        assert!(read(&t, folder.join("a.md")) && !read(&t, other.path().join("a.md")));
        assert!(matches!(t.permission("run", &json!({"command": "rm x"})), Permission::Ask(_)));
        assert_eq!(t.permission("write_file", &json!({"path": folder.join("a.md")})), Permission::Ask(None));
    }

    // Traces: ASK-PERM-SCOPE
    #[test]
    fn a_cd_to_the_same_folder_is_removed() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        let t = tools(&d);
        let here = t.folder.display().to_string();
        for shell in [shells::Kind::Bash, shells::Kind::PowerShell] {
            for c in [format!("cd '{here}' && cargo test"), "cd . ; cargo test".into(), format!("cd \"{}\" && cargo test", here.replace('\\', "/"))] {
                assert_eq!(t.without_cd(&c, shell), "cargo test", "{c}");
            }
            for c in ["cd sub && cargo test", "cd .. && ls", "cd && ls", "cd 'a && b'", "cd . &&", "ls && cd .", "cd $x && ls", "cd . | x && ls", "cd ~ && ls"] {
                assert_eq!(t.without_cd(c, shell), c);
            }
        }
    }

    // Traces: ASK-AGENT-TOOLS
    #[test]
    fn an_edit_needs_exact_text_and_a_new_file_text_needs_a_fresh_read() {
        let d = tempfile::tempdir().unwrap();
        let mut t = tools(&d);
        let f = d.path().join("a.txt");
        std::fs::write(&f, "one\r\ntwo\r\ntwo\r\n").unwrap();
        let edit = |old: &str, new: &str| json!({"path": "a.txt", "old": old, "new": new});
        let err = |r: Result<String>| r.unwrap_err().to_string();
        let write = json!({"path": "a.txt", "content": "x"});
        assert!(err(t.call("write_file", &write, &GO)).contains("first"));
        t.call("edit_file", &edit("one", "one"), &GO).unwrap();
        assert!(err(t.call("write_file", &write, &GO)).contains("first"));
        t.call("read_file", &json!({"path": "a.txt"}), &GO).unwrap();
        assert!(err(t.call("edit_file", &edit("two", "2"), &GO)).contains("2 times"));
        t.call("edit_file", &edit("one\ntwo", "1\n2"), &GO).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "1\r\n2\r\ntwo\r\n");
        std::fs::write(&f, "a b a").unwrap();
        t.call("edit_file", &json!({"path": "a.txt", "old": "a", "new": "c", "all": true}), &GO).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "c b c");
        std::fs::write(&f, "changed").unwrap();
        assert!(err(t.call("write_file", &write, &GO)).contains("changed after"));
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
        std::fs::write(d.path().join("sub/x.rs"), "a\nlet NEEDLE = 1;\n").unwrap();
        std::fs::write(d.path().join("target/y.rs"), "needle").unwrap();
        let mut t = tools(&d);
        let s = t.call("search", &json!({"text": "needle"}), &GO).unwrap().replace('\\', "/");
        assert_eq!(s, "sub/x.rs:2: let NEEDLE = 1;");
        let s = t.call("search", &json!({"text": "the needle value"}), &GO).unwrap();
        assert!(s.starts_with("No line has") && s.contains("NEEDLE = 1"), "{s}");
        assert!(t.call("search", &json!({"text": "absent"}), &GO).unwrap().starts_with("nothing found"));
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
