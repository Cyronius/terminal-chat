mod agent;
mod ask;
mod config;
#[cfg(windows)]
mod console;
mod fetch;
mod find;
mod keys;
mod marks;
#[cfg(windows)]
mod recorder;
mod shells;
mod timeline;
mod tools;
mod ui;
mod wizard;

use anyhow::{bail, Result};
use config::Config;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

pub const SESSION: &str = "A_SESSION";
const EXPLAIN: &str = "Explain what just happened in the last command. If it failed, say why and how to fix it.";

const HELP: &str = "\
a                       start a session, or explain what just happened
a <question>            ask the last model or agent
a @                     list the models and agents
a @name [question]      switch, and ask
a --agent [@name] [task]  open an agent that can edit files and run commands
a --setup               open the model wizard
a --init [program]      start a session with this program";

#[derive(Debug, PartialEq)]
enum Request {
    Init(Vec<String>),
    Setup,
    Help,
    List,
    Ask { profile: Option<String>, question: String },
    Agent { profile: Option<String>, task: String },
}

fn parse(args: &[String]) -> Request {
    if args.first().is_some_and(|a| a == "--init") {
        return Request::Init(args[1..].to_vec());
    }
    let text = args.join(" ");
    let text = text.trim();
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let rest = rest.trim();
    let ask = |p: &str, q: &str| Request::Ask { profile: Some(p.into()), question: q.trim().into() };
    if matches!(first, "--agent" | "-a") {
        let (name, task) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        return match name.strip_prefix('@').filter(|n| !n.is_empty()) {
            Some(n) => Request::Agent { profile: Some(n.into()), task: task.trim().into() },
            None => Request::Agent { profile: None, task: rest.into() },
        };
    }
    match first {
        "--setup" if rest.is_empty() => Request::Setup,
        "--help" | "-h" if rest.is_empty() => Request::Help,
        "@" | "-p" | "--profile" if rest.is_empty() => Request::List,
        "-p" | "--profile" => {
            let (name, q) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            ask(name.trim_start_matches('@'), q)
        }
        _ if first.len() > 1 && first.starts_with('@') => ask(&first[1..], rest),
        _ => Request::Ask { profile: None, question: text.into() },
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let session = std::env::var_os(SESSION).map(PathBuf::from).filter(|d| d.is_dir());
    let code = match go(&args, session.as_deref()) {
        Ok(code) => code,
        Err(e) => {
            ui::end_status();
            eprintln!("a: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn go(args: &[String], session: Option<&Path>) -> Result<i32> {
    // PowerShell 5.1 damages double quotes in arguments, so the recorder's copy wins.
    let exact = session.and_then(|d| {
        let f = d.join("question");
        let q = std::fs::read_to_string(&f).ok();
        let _ = std::fs::remove_file(f);
        q
    });
    let request = parse(&exact.map_or_else(|| args.to_vec(), |q| vec![q]));
    let file = config::path();
    match request {
        Request::Help => println!("{HELP}"),
        Request::Init(program) => {
            if session.is_none() {
                return start(&program, None);
            }
            if !program.is_empty() {
                bail!("a separate conversation for one program is not built yet");
            }
            return Ok(1);
        }
        Request::Ask { profile: None, question } if session.is_none() => {
            return start(&[], Some(question).filter(|q| !q.is_empty()));
        }
        Request::Setup => {
            need_terminal()?;
            let mut cfg = Config::load(&file)?;
            match wizard::run(&mut cfg, &file, false)? {
                Some(name) => {
                    remember(&mut cfg, &file, session, &name)?;
                    ui::say(&format!("Ready. `a <question>` now asks {name}."));
                }
                None => ui::say("Nothing changed."),
            }
        }
        Request::List => list(&Config::load(&file)?, session),
        Request::Agent { profile, task } => {
            let mut cfg = Config::load(&file)?;
            let Some(name) = pick(profile, &mut cfg, &file, session)? else { return Ok(1) };
            agent::open(&name, &cfg.profiles[&name], cfg.deny.clone(), &context_of(session), &task, session)?;
        }
        Request::Ask { profile, question } => return question_for(profile, question, &file, session),
    }
    Ok(0)
}

fn question_for(profile: Option<String>, question: String, file: &Path, session: Option<&Path>) -> Result<i32> {
    let context = context_of(session);
    let named = profile.is_some();
    if question.is_empty() && !named && context.is_empty() {
        ui::say("Nothing to explain yet. Run a command first, or type a question.");
        return Ok(0);
    }
    let mut cfg = Config::load(file)?;
    let Some(name) = pick(profile, &mut cfg, file, session)? else { return Ok(1) };
    if question.is_empty() && named {
        ui::say(&format!("`a <question>` now asks {name}."));
        return Ok(0);
    }
    let question = if question.is_empty() { EXPLAIN } else { &question };
    ask::answer(&name, &cfg.profiles[&name], &context, question)?;
    Ok(0)
}

fn context_of(session: Option<&Path>) -> String {
    session.and_then(|d| std::fs::read_to_string(d.join("context")).ok()).unwrap_or_default()
}

// The named profile, the last one, or the choice from the wizard. None means that nothing may be sent.
fn pick(profile: Option<String>, cfg: &mut Config, file: &Path, session: Option<&Path>) -> Result<Option<String>> {
    let name = match profile {
        Some(n) if cfg.profiles.contains_key(&n) => n,
        Some(n) => match find::agent(&n, None).filter(|_| which::which(&n).is_ok()) {
            Some(p) => {
                ui::say(&format!("{n} sends this session to its provider."));
                cfg.profiles.insert(n.clone(), p);
                n
            }
            None => {
                eprintln!("a: there is no model or agent named {n}. Nothing was sent.");
                list(cfg, session);
                return Ok(None);
            }
        },
        None => match current(cfg, session) {
            Some(n) => n,
            None => {
                need_terminal()?;
                match wizard::run(cfg, file, true)? {
                    Some(n) => n,
                    None => {
                        ui::say("No model selected. Nothing was sent.");
                        return Ok(None);
                    }
                }
            }
        },
    };
    remember(cfg, file, session, &name)?;
    Ok(Some(name))
}

pub fn is_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn need_terminal() -> Result<()> {
    if !is_terminal() {
        bail!("no model is set up. Run `a --setup` at a prompt first");
    }
    Ok(())
}

// An open shell keeps its own choice. A new shell starts with the last one used anywhere.
fn current(cfg: &Config, session: Option<&Path>) -> Option<String> {
    let own = session.and_then(|d| std::fs::read_to_string(d.join("profile")).ok());
    own.or_else(|| cfg.last.clone()).filter(|n| cfg.profiles.contains_key(n))
}

fn remember(cfg: &mut Config, file: &Path, session: Option<&Path>, name: &str) -> Result<()> {
    if let Some(d) = session {
        std::fs::write(d.join("profile"), name)?;
    }
    cfg.last = Some(name.to_string());
    cfg.save(file)
}

fn list(cfg: &Config, session: Option<&Path>) {
    let now = current(cfg, session);
    let kind = |cloud: bool| if cloud { "cloud" } else { "local" };
    for (n, p) in &cfg.profiles {
        let mark = if now.as_ref() == Some(n) { "*" } else { " " };
        let what = p.model.clone().unwrap_or_else(|| p.command.join(" "));
        println!("{mark} @{n:<24} {}  {what}", kind(p.is_cloud()));
    }
    for a in find::AGENTS.iter().filter(|a| !cfg.profiles.contains_key(a.name) && which::which(a.name).is_ok()) {
        println!("  @{:<24} cloud  found on this machine", a.name);
    }
    println!("  a --setup adds more.");
}

#[cfg(windows)]
fn start(program: &[String], question: Option<String>) -> Result<i32> {
    if !console::is_terminal() {
        return Ok(1);
    }
    recorder::run(program, question)?;
    Ok(0)
}

#[cfg(not(windows))]
fn start(_: &[String], _: Option<String>) -> Result<i32> {
    bail!("sessions work only on Windows for now")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Request {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    fn ask(profile: Option<&str>, q: &str) -> Request {
        Request::Ask { profile: profile.map(String::from), question: q.into() }
    }

    // Traces: ASK-PROFILE-SELECT
    #[test]
    fn profile_arguments() {
        for a in [&["@codex", "why"][..], &["@codex why"], &["-p", "codex", "why"], &["--profile", "codex", "why"]] {
            assert_eq!(p(a), ask(Some("codex"), "why"), "{a:?}");
        }
        assert_eq!(p(&["@codex"]), ask(Some("codex"), ""));
        assert_eq!(p(&["@"]), Request::List);
        assert_eq!(p(&["--profile"]), Request::List);
        assert_eq!(p(&["what does @types/node do"]), ask(None, "what does @types/node do"));
        assert_eq!(p(&["what", "is", "--help"]), ask(None, "what is --help"));
        assert_eq!(p(&[]), ask(None, ""));
        let agent = |n: Option<&str>, t: &str| Request::Agent { profile: n.map(String::from), task: t.into() };
        assert_eq!(p(&["--agent"]), agent(None, ""));
        assert_eq!(p(&["-a @claude fix the test"]), agent(Some("claude"), "fix the test"));
        assert_eq!(p(&["--agent", "fix", "@types/node"]), agent(None, "fix @types/node"));
        assert_eq!(p(&["what is -a"]), ask(None, "what is -a"));
        assert_eq!(p(&["--init", "mysql", "-u", "x"]), Request::Init(vec!["mysql".into(), "-u".into(), "x".into()]));
    }

    // Traces: ASK-PROFILE-LAST
    #[test]
    fn a_shell_keeps_its_own_last_profile() {
        let d = tempfile::tempdir().unwrap();
        let (one, two) = (d.path().join("1"), d.path().join("2"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let file = d.path().join("config.toml");
        let mut cfg = Config::default();
        assert_eq!(current(&cfg, Some(&one)), None);
        for n in ["x", "y"] {
            cfg.profiles.insert(n.into(), Default::default());
        }
        remember(&mut cfg, &file, Some(&one), "x").unwrap();
        remember(&mut cfg, &file, Some(&two), "y").unwrap();
        let cfg = Config::load(&file).unwrap();
        assert_eq!(current(&cfg, Some(&one)).as_deref(), Some("x"));
        assert_eq!(current(&cfg, Some(&two)).as_deref(), Some("y"));
        assert_eq!(current(&cfg, None).as_deref(), Some("y"));
    }
}
