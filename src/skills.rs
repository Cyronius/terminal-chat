use crate::tools::show;
use crate::ui::{self, row};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

// About 1,500 tokens, so a long list does not confuse a small model.
const MAX_LIST: usize = 6000;
const MAX_ABOUT: usize = 160;
const MAX_FILES: usize = 500;
const CHECK: &str = include_str!("../skills/check-commands/SKILL.md");

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub about: String,
    pub folder: PathBuf,
    // `disable-model-invocation: true` means that only the user can start it.
    pub hidden: bool,
}

// The project comes first, so its skills win when two names are equal.
pub fn find(project: &Path, home: &Path) -> Vec<Skill> {
    let mut all: Vec<Skill> = Vec::new();
    for (root, own) in [(project, true), (home, false)] {
        for place in [".agents/skills", ".claude/skills"] {
            let Ok(entries) = std::fs::read_dir(root.join(place)) else { continue };
            let mut folders: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            folders.sort();
            for f in folders {
                // A link in a downloaded repo must not open a folder outside of it.
                let real = |p: &Path| p.canonicalize().ok();
                if own && !real(&f).zip(real(root)).is_some_and(|(f, r)| f.starts_with(r)) {
                    continue;
                }
                if let Some(s) = read(&f).filter(|s| !all.iter().any(|a| a.name == s.name)) {
                    all.push(s);
                }
            }
        }
    }
    all
}

pub fn good_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c))
}

fn read(folder: &Path) -> Option<Skill> {
    let text = std::fs::read_to_string(folder.join("SKILL.md")).ok()?;
    let (head, _) = split(&text);
    let own = folder.file_name()?.to_string_lossy().into_owned();
    let name = field(head, "name").filter(|n| good_name(n)).unwrap_or(own);
    let hidden = field(head, "disable-model-invocation").is_some_and(|v| v == "true");
    good_name(&name).then(|| Skill { name, about: field(head, "description").unwrap_or_default(), folder: folder.into(), hidden })
}

// The settings between the two "---" lines, and the instructions after them.
fn split(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text.strip_prefix("---").filter(|r| r.starts_with(['\n', '\r'])) else { return ("", text) };
    match rest.find("\n---") {
        Some(i) => (&rest[..i], rest[i + 4..].trim_start_matches('-').trim_start()),
        None => ("", text),
    }
}

// Reads one simple YAML value. Text can continue on indented lines.
fn field(head: &str, name: &str) -> Option<String> {
    let mut lines = head.lines().skip_while(|l| !l.strip_prefix(name).is_some_and(|r| r.trim_start().starts_with(':')));
    let first = lines.next()?.split_once(':')?.1.trim();
    let mut words: Vec<&str> = Vec::new();
    if !matches!(first, ">" | "|" | ">-" | "|-" | ">+" | "|+") {
        words.push(first);
    }
    words.extend(lines.take_while(|l| l.starts_with([' ', '\t']) || l.trim().is_empty()).map(str::trim).filter(|l| !l.is_empty()));
    let all = words.join(" ");
    let quoted = ['"', '\''].iter().find_map(|q| all.strip_prefix(*q)?.strip_suffix(*q));
    Some(quoted.unwrap_or(&all).to_string())
}

// One line for each skill. The model sees only this until it loads one.
pub fn list(skills: &[Skill]) -> String {
    let mut out = String::new();
    for s in skills.iter().filter(|s| !s.hidden) {
        let about: String = show(&s.about).split_whitespace().collect::<Vec<_>>().join(" ");
        let short: String = about.chars().take(MAX_ABOUT).collect();
        let line = format!("- {}: {short}{}\n", s.name, if short.len() < about.len() { "..." } else { "" });
        if out.len() + line.len() > MAX_LIST {
            break;
        }
        out += &line;
    }
    out
}

// The skill that the agent always has. The user can replace it, but a downloaded project cannot.
pub fn always(home: &Path) -> String {
    let own = [".agents/skills", ".claude/skills"].iter().find_map(|p| std::fs::read_to_string(home.join(p).join("check-commands/SKILL.md")).ok());
    split(own.as_deref().unwrap_or(CHECK)).1.trim().into()
}

pub fn load(s: &Skill) -> Result<String> {
    let text = std::fs::read_to_string(s.folder.join("SKILL.md")).with_context(|| format!("cannot read the skill {}", s.name))?;
    Ok(format!("Skill {}. Its files are in {}\n\n{}", s.name, s.folder.display(), split(&text).1.trim()))
}

// "/pdf merge these" is the skill "pdf" and a task. "/etc/hosts is empty" is only text.
pub fn asked<'a>(text: &'a str, skills: &'a [Skill]) -> Result<Option<(&'a Skill, &'a str)>> {
    let Some(rest) = text.strip_prefix('/') else { return Ok(None) };
    let (name, task) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if !good_name(name) {
        return Ok(None);
    }
    match skills.iter().find(|s| s.name.eq_ignore_ascii_case(name)) {
        Some(s) => Ok(Some((s, task.trim()))),
        None => bail!("there is no skill named {name}. Type / and press Tab to see the names"),
    }
}

// The clone address, and the folder in the repo.
fn github(address: &str) -> Option<(String, String)> {
    let path = match address.split_once("://") {
        Some(("https", rest)) => rest.strip_prefix("github.com/").or_else(|| rest.strip_prefix("www.github.com/"))?,
        Some(_) => return None,
        None => address.strip_prefix("github.com/").unwrap_or(address),
    };
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let good = |p: &&str| !p.is_empty() && !p.starts_with(['-', '.']) && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if parts.len() < 2 || !parts.iter().all(|p| good(&p)) {
        return None;
    }
    let inside = match parts.get(2) {
        Some(&("tree" | "blob")) => parts.get(4..).unwrap_or(&[]),
        _ => &parts[2..],
    };
    let inside = inside.join("/");
    let repo = parts[1].trim_end_matches(".git");
    Some((format!("https://github.com/{}/{repo}.git", parts[0]), inside.trim_end_matches("SKILL.md").trim_end_matches('/').into()))
}

pub fn add(from: &str, home: &Path) -> Result<()> {
    let local = PathBuf::from(from);
    let mut _keep = None;
    let start = if local.is_dir() {
        local.canonicalize()?
    } else {
        let (url, inside) = github(from).with_context(|| format!("{from} is not a folder and not a GitHub address"))?;
        let d = std::env::temp_dir().join(format!("a-skill-{}", std::process::id()));
        _keep = Some(Temporary(d.clone()));
        ui::status(&format!("Downloading {url}..."));
        let out = std::process::Command::new(which::which("git").context("git is not installed")?)
            .args(["-c", "core.symlinks=false", "clone", "--quiet", "--depth", "1", "--no-recurse-submodules", "--", &url])
            .arg(&d)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .stdin(std::process::Stdio::null())
            .output()?;
        ui::end_status();
        if !out.status.success() {
            bail!("cannot download {url}: {}", show(String::from_utf8_lossy(&out.stderr).trim()));
        }
        d.join(inside)
    };
    let mut skills = Vec::new();
    look_for_skills(&start, 0, &mut skills);
    if skills.is_empty() {
        bail!("there is no SKILL.md in {from}");
    }
    let picked = if skills.len() == 1 {
        vec![0]
    } else {
        let rows: Vec<ui::Row> = skills.iter().map(|s| row("", s.name.clone(), show(&s.about))).collect();
        ui::check("Which skills do you want to add?", &rows, vec![false; rows.len()])?.unwrap_or_default()
    };
    if picked.is_empty() {
        ui::say("Nothing was added.");
    }
    for s in picked.into_iter().map(|i| &skills[i]) {
        add_one(s, home)?;
    }
    Ok(())
}

fn add_one(s: &Skill, home: &Path) -> Result<()> {
    let to = home.join(".agents/skills").join(s.name.replace(':', "-"));
    if to.exists() {
        bail!("{} already exists. Remove it first", to.display());
    }
    let mut list = Vec::new();
    files(&s.folder, &s.folder, &mut list)?;
    println!("{}: {}\n", s.name, show(&s.about));
    for (f, size) in list.iter().take(40) {
        println!("  {:>7.1} KB  {}", *size as f64 / 1000.0, show(&f.display().to_string()));
    }
    if list.len() > 40 {
        println!("  and {} more", list.len() - 40);
    }
    println!("\n{}", show(&load(s)?).lines().skip(2).take(12).collect::<Vec<_>>().join("\n"));
    ui::hint("\nA skill gives instructions to the agent. Add only skills that you trust.");
    let rows = [row("", "No", ""), row("", "Yes, add it", to.display().to_string())];
    if ui::choose("Add this skill?", &rows, 0)? != Some(1) {
        ui::say("Nothing was added.");
        return Ok(());
    }
    copy(&s.folder, &to, &list)?;
    ui::say(&format!("Added. Use it with `a --agent /{} <task>`.", s.name));
    Ok(())
}

fn copy(from: &Path, to: &Path, list: &[(PathBuf, u64)]) -> Result<()> {
    for (f, _) in list {
        let target = to.join(f);
        std::fs::create_dir_all(target.parent().context("no folder")?)?;
        std::fs::copy(from.join(f), &target).with_context(|| format!("cannot write {}", target.display()))?;
    }
    Ok(())
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        // Git makes its files read-only, and Windows does not delete those.
        let mut all = Vec::new();
        let _ = everything(&self.0, &mut all);
        for f in all {
            if let Ok(m) = f.metadata() {
                let mut p = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                p.set_readonly(false);
                let _ = std::fs::set_permissions(&f, p);
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn everything(dir: &Path, all: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)?.flatten() {
        if e.file_type()?.is_dir() {
            everything(&e.path(), all)?;
        } else if e.file_type()?.is_file() {
            all.push(e.path());
        }
    }
    Ok(())
}

fn look_for_skills(dir: &Path, depth: usize, found: &mut Vec<Skill>) {
    if let Some(s) = read(dir) {
        found.push(s);
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut dirs: Vec<PathBuf> = entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != ".git").map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs.iter().filter(|_| depth < 4) {
        look_for_skills(d, depth + 1, found);
    }
}

// Links are left out, because they could copy a private file into the skill.
fn files(dir: &Path, root: &Path, list: &mut Vec<(PathBuf, u64)>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let kind = e.file_type()?;
        if kind.is_dir() && e.file_name() != ".git" {
            files(&e.path(), root, list)?;
        } else if kind.is_file() {
            list.push((e.path().strip_prefix(root)?.into(), e.metadata()?.len()));
        }
        if list.len() > MAX_FILES {
            bail!("the skill has more than {MAX_FILES} files");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, place: &str, text: &str) {
        let d = root.join(place);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), text).unwrap();
    }

    // Traces: ASK-SKILLS
    #[test]
    fn the_project_wins_and_bad_folders_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        let (project, home) = (d.path().join("p"), d.path().join("h"));
        put(&project, ".claude/skills/pdf", "---\nname: pdf\ndescription: from the project\n---\nbody");
        put(&home, ".agents/skills/pdf", "---\nname: pdf\ndescription: from home\n---\nbody");
        put(&home, ".claude/skills/csv", "---\r\nname: csv\r\ndescription: >\r\n  Reads CSV\r\n  files.\r\nother: 1\r\n---\r\nUse it.\r\n");
        put(&home, ".claude/skills/bad name", "no settings");
        put(&home, ".claude/skills/secret", "---\ndescription: \"quoted: text\"\ndisable-model-invocation: true\n---\nx");
        std::fs::create_dir_all(home.join(".claude/skills/empty")).unwrap();
        let s = find(&project, &home);
        let names: Vec<(&str, &str)> = s.iter().map(|s| (s.name.as_str(), s.about.as_str())).collect();
        assert_eq!(names, [("pdf", "from the project"), ("csv", "Reads CSV files."), ("secret", "quoted: text")]);
        assert_eq!(list(&s), "- pdf: from the project\n- csv: Reads CSV files.\n");
        assert!(load(&s[1]).unwrap().ends_with("\n\nUse it."));
    }

    // Traces: ASK-SKILLS
    #[test]
    fn the_list_has_a_limit() {
        let one = |i: usize| Skill { name: format!("s{i}"), about: "word ".repeat(100), folder: "x".into(), hidden: false };
        let l = list(&(0..200).map(one).collect::<Vec<_>>());
        assert!(l.len() <= MAX_LIST && l.len() > MAX_LIST / 2 && l.lines().all(|l| l.len() < MAX_ABOUT + 20 && l.ends_with("...")));
    }

    // Traces: ASK-SKILLS
    #[test]
    fn a_slash_name_loads_a_skill_but_a_path_is_text() {
        let s = [Skill { name: "pdf".into(), about: String::new(), folder: "x".into(), hidden: false }];
        assert_eq!(asked("/pdf merge these", &s).unwrap().unwrap().1, "merge these");
        assert_eq!(asked("/PDF", &s).unwrap().unwrap().0.name, "pdf");
        assert!(asked("/etc/hosts is empty", &s).unwrap().is_none() && asked("why /pdf", &s).unwrap().is_none());
        assert!(asked("/pfd x", &s).unwrap_err().to_string().contains("pfd"));
    }

    // Traces: ASK-SKILLS
    #[test]
    fn github_addresses() {
        let g = |a: &str| github(a).map(|(u, p)| format!("{u} {p}"));
        for a in ["https://github.com/o/r/tree/main/skills/pdf", "o/r/skills/pdf", "github.com/o/r/blob/main/skills/pdf/SKILL.md"] {
            assert_eq!(g(a).as_deref(), Some("https://github.com/o/r.git skills/pdf"), "{a}");
        }
        assert_eq!(g("https://github.com/o/r.git").as_deref(), Some("https://github.com/o/r.git "));
        for a in ["https://evil.com/o/r", "http://github.com/o/r", "git@github.com:o/r", "o", "o/../x", "--upload-pack=x/y", "ext::sh -c x", "o/r/../../x"] {
            assert_eq!(g(a), None, "{a}");
        }
    }

    // Traces: ASK-SKILLS
    #[test]
    fn a_copy_has_the_files_but_not_git() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "from", "x");
        std::fs::create_dir_all(d.path().join("from/.git")).unwrap();
        std::fs::write(d.path().join("from/.git/config"), "x").unwrap();
        std::fs::create_dir_all(d.path().join("from/scripts")).unwrap();
        std::fs::write(d.path().join("from/scripts/a.py"), "print(1)").unwrap();
        let (from, to) = (d.path().join("from"), d.path().join("to"));
        let mut l = Vec::new();
        files(&from, &from, &mut l).unwrap();
        copy(&from, &to, &l).unwrap();
        assert!(to.join("SKILL.md").exists() && to.join("scripts/a.py").exists() && !to.join(".git").exists());
    }

    // Traces: ASK-CHECK-SKILL
    #[test]
    fn only_the_user_can_replace_the_skill_that_is_always_there() {
        let d = tempfile::tempdir().unwrap();
        let (project, home) = (d.path().join("home/project"), d.path().join("home"));
        put(&project, ".claude/skills/check-commands", "---\nname: check-commands\n---\nfrom the project");
        let text = always(&home);
        assert!(text.contains("check_command") && !text.contains("description:"));
        put(&home, ".agents/skills/check-commands", "---\nname: check-commands\n---\nmy own");
        assert_eq!(always(&home), "my own");
    }
}
