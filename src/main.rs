mod agent;
mod ask;
mod check;
mod config;
mod console;
mod fetch;
mod find;
mod keys;
mod limit;
mod marks;
mod mcp;
mod permit;
mod recorder;
mod shells;
mod skills;
mod startup;
mod suggest;
mod timeline;
mod tools;
mod ui;
mod wizard;

use anyhow::{bail, Context, Result};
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
a --permissions         show and remove what the agent may do without a question
a --add-skill <from>    add a skill from a folder or a GitHub address
a --add-mcp <name> <command or address>  add tools for the agent from an MCP server
a --startup on|off      start `a` with each new terminal window, or stop that
a --init [program]      start a session with this program. In a session: a separate one";

#[derive(Debug, PartialEq)]
enum Request {
    Init(Vec<String>),
    // From the folder menu of Explorer.
    Here(PathBuf),
    Setup,
    Startup(String),
    Version,
    Permissions,
    AddSkill(String),
    AddMcp(Vec<String>),
    Help,
    List,
    Ask { profile: Option<String>, question: String },
    Agent { profile: Option<String>, task: String },
}

fn parse(args: &[String]) -> Request {
    if args.first().is_some_and(|a| a == "--init") {
        return Request::Init(args[1..].to_vec());
    }
    if let [first, folder] = args {
        if first == "--here" {
            return Request::Here(folder.into());
        }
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
        "--startup" if matches!(rest, "" | "on" | "off") => Request::Startup(rest.into()),
        "--version" | "-V" if rest.is_empty() => Request::Version,
        "--permissions" if rest.is_empty() => Request::Permissions,
        "--add-skill" if !rest.is_empty() => Request::AddSkill(rest.into()),
        // With more arguments, the shell already did the quotes.
        "--add-mcp" => Request::AddMcp(if args.len() > 1 { args[1..].to_vec() } else { mcp::words(rest) }),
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
    let session = std::env::var_os(SESSION).map(PathBuf::from).filter(|d| d.is_dir() && is_ours(d));
    if session.is_none() {
        // A program that was started in a session, such as an editor, gives these to its own terminals.
        [SESSION, recorder::DEPTH, "A_SHELL_PATH"].iter().for_each(|n| std::env::remove_var(n));
    }
    let code = match go(&args, session.as_deref()) {
        Ok(code) => code,
        Err(e) => {
            ui::end_status();
            eprintln!("a: {e:#}");
            1
        }
    };
    ui::show_cursor();
    std::process::exit(code);
}

// Two tests, because each one alone fails for some programs: a parent can be gone, and a tool can hide its terminal.
fn is_ours(session: &Path) -> bool {
    let shell = std::fs::read_to_string(session.join("shell")).ok().and_then(|s| s.parse().ok());
    shell.is_some_and(console::same_terminal) || recorder::owner(session).is_some_and(|id| console::parents().iter().any(|p| p.0 == id))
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
    if session.is_none() && !matches!(request, Request::Init(_) | Request::Here(_)) {
        // Without a session, the window from Explorer closes before anybody can read the answer.
        if let Some(text) = console::from_explorer() {
            return start(&[], Some(text).filter(|t| !t.is_empty()));
        }
    }
    match request {
        Request::Help => println!("{HELP}"),
        Request::Here(folder) => {
            std::env::set_current_dir(&folder).with_context(|| format!("cannot open {}", folder.display()))?;
            return start(&[], None);
        }
        Request::Version => println!("a {}", env!("CARGO_PKG_VERSION")),
        Request::Startup(want) => {
            match want.as_str() {
                "" => ui::say(if startup::is_on() { "`a` starts with each new window." } else { "`a` does not start by itself. `a --startup on` changes that." }),
                "on" => startup::turn_on()?,
                _ => startup::turn_off()?,
            }
            if !want.is_empty() {
                let mut cfg = Config::load(&file)?;
                cfg.startup = Some(want == "on");
                cfg.save(&file)?;
            }
        }
        Request::Init(program) => {
            let Some(outer) = session else { return start(&program, None) };
            if !separate(outer, &program) {
                return Ok(1);
            }
            // The outer recorder leaves the hotkey to this one while the file exists.
            std::fs::write(outer.join(recorder::NESTED), "")?;
            let done = start(&program, None);
            let _ = std::fs::remove_file(outer.join(recorder::NESTED));
            let _ = std::fs::write(outer.join("summary"), "[a separate conversation, not part of this one]");
            return done;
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
                    ask_startup(&mut cfg, &file)?;
                    ui::say(&format!("Ready. `a <question>` now asks {name}."));
                }
                None => ui::say("Nothing changed."),
            }
        }
        Request::Permissions => permissions(&file)?,
        Request::AddSkill(from) => {
            if !is_terminal() {
                bail!("--add-skill needs a terminal, because it asks first");
            }
            skills::add(from.trim_matches(['"', '\'']), &config::home())?;
        }
        Request::AddMcp(words) => {
            let (name, server) = mcp::from_words(&words)?;
            let mut cfg = Config::load(&file)?;
            if cfg.mcp.contains_key(&name) {
                bail!("there is already an MCP server named {name}. `a --setup` can turn it off");
            }
            ui::status(&format!("Starting {name}..."));
            let one = mcp::Servers::from([(name.clone(), server.clone())]);
            let (started, notes) = mcp::Mcp::start(&one, &config::home(), &std::env::current_dir()?);
            ui::end_status();
            if started.tools.is_empty() {
                bail!("{}. Nothing was saved", notes.first().map_or("the server has no tools", |n| n.as_str()));
            }
            cfg.mcp.insert(name.clone(), server);
            cfg.save(&file)?;
            ui::say(&format!("Added {name}. The agent asks before it uses one of these tools:"));
            started.tools.iter().for_each(|t| ui::hint(&format!("  {}", t.full)));
        }
        Request::List => list(&Config::load(&file)?, session),
        Request::Agent { profile, task } => {
            let mut cfg = Config::load(&file)?;
            let Some(name) = pick(profile, &mut cfg, &file, session)? else { return Ok(1) };
            agent::open(&name, &cfg.profiles[&name], permit::Rules::load(&file, session)?, &cfg.mcp, &context_of(session), &task, session)?;
        }
        Request::Ask { profile, question } => return question_for(profile, question, &file, session),
    }
    Ok(0)
}

fn permissions(file: &Path) -> Result<()> {
    let cfg = Config::load(file)?;
    for d in &cfg.deny {
        ui::hint(&format!("never: {d}   (change this in {})", file.display()));
    }
    let global = cfg.allow.iter().map(|r| (None, r.clone()));
    let own = cfg.projects.iter().flat_map(|(p, rules)| rules.iter().map(move |r| (Some(p.clone()), r.clone())));
    let all: Vec<(Option<String>, String)> = global.chain(own).collect();
    if all.is_empty() {
        ui::say("No saved permissions.");
        return Ok(());
    }
    let place = |p: &Option<String>| p.clone().unwrap_or("every project".into());
    if !is_terminal() {
        all.iter().for_each(|(p, r)| println!("{}\t{}", place(p), tools::show(r)));
        return Ok(());
    }
    let rows: Vec<ui::Row> = all.iter().map(|(p, r)| ui::row("", tools::show(r), place(p))).collect();
    let Some(picked) = ui::check("Which permissions do you want to remove?", &rows, vec![false; rows.len()])? else {
        ui::say("Nothing changed.");
        return Ok(());
    };
    // Read again, because an open agent can have saved a new rule.
    let mut cfg = Config::load(file)?;
    for (p, rule) in picked.iter().map(|i| &all[*i]) {
        match p {
            None => cfg.allow.retain(|r| r != rule),
            Some(p) => cfg.projects.entry(p.clone()).or_default().retain(|r| r != rule),
        }
    }
    cfg.projects.retain(|_, r| !r.is_empty());
    cfg.save(file)?;
    picked.iter().for_each(|i| ui::say(&format!("Removed: {}", tools::show(&all[*i].1))));
    Ok(())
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
    let profile = &cfg.profiles[&name];
    let shell = shells::current();
    let answer = ask::answer(&name, profile, &context, question, None)?;
    let mut command = suggest::find(&answer, shell);
    let wrong = |c: &Option<String>| {
        let c = c.as_deref()?;
        ui::status("Checking the command...");
        let w = check::command(c, shell);
        ui::end_status();
        w
    };
    if let Some(w) = wrong(&command) {
        ui::hint(&format!("{}. {name} tries again.", tools::show(&w.what)));
        command = match ask::answer(&name, profile, &context, question, Some((&answer, &w))) {
            Ok(second) => suggest::find(&second, shell),
            Err(e) => {
                ui::hint(&format!("{e:#}"));
                None
            }
        };
        if let Some(w) = wrong(&command) {
            ui::hint(&format!("This is also wrong: {}.", tools::show(&w.what)));
            command = None;
        }
    }
    // The recorder offers this command at the next prompt.
    if let Some((d, command)) = session.zip(command) {
        std::fs::write(d.join("suggest"), command)?;
    }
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
                    Some(n) => {
                        ask_startup(cfg, file)?;
                        n
                    }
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

fn ask_startup(cfg: &mut Config, file: &Path) -> Result<()> {
    // On Windows, `a` has its own entry in Windows Terminal, and a startup file would open two shells.
    if cfg!(windows) || cfg.startup.is_some() || startup::is_on() {
        return Ok(());
    }
    let rows = [
        ui::row("", "Yes", "it then knows what happened before you ask"),
        ui::row("", "No", "you type `a` to start it"),
    ];
    let Some(n) = ui::choose("Start `a` with each new terminal window?", &rows, 0)? else { return Ok(()) };
    cfg.startup = Some(n == 0);
    cfg.save(file)?;
    // The model works without this, so an error here must not stop the question.
    if n == 0 {
        startup::turn_on().unwrap_or_else(|e| ui::say(&format!("{e:#}")));
    }
    Ok(())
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

// A program in a session gets its own conversation. False when it is the program of this session,
// because a startup file with `a --init bash` must not open one shell in the other without end.
fn separate(outer: &Path, program: &[String]) -> bool {
    let same = std::fs::read_to_string(outer.join("program")).is_ok_and(|p| p == program.join("\n"));
    let depth = std::env::var(recorder::DEPTH).ok().and_then(|d| d.parse().ok()).unwrap_or(1);
    !program.is_empty() && !same && depth < recorder::MAX_DEPTH
}

fn start(program: &[String], question: Option<String>) -> Result<i32> {
    if !console::is_terminal() {
        return Ok(1);
    }
    ui::show_cursor();
    recorder::run(program, question)?;
    Ok(0)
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
        assert_eq!(p(&["--add-mcp x npx 'a b'"]), Request::AddMcp(vec!["x".into(), "npx".into(), "a b".into()]));
        assert_eq!(p(&["--add-mcp", "x", "npx", "a b"]), Request::AddMcp(vec!["x".into(), "npx".into(), "a b".into()]));
        assert_eq!(p(&["--add-skill", "o/r/pdf"]), Request::AddSkill("o/r/pdf".into()));
        assert_eq!(p(&["what is -a"]), ask(None, "what is -a"));
        assert_eq!(p(&["--here", "C:\\a b\\."]), Request::Here("C:\\a b\\.".into()));
        assert_eq!(p(&["--init", "mysql", "-u", "x"]), Request::Init(vec!["mysql".into(), "-u".into(), "x".into()]));
    }

    // Traces: ASK-SCOPE
    #[test]
    fn a_session_starts_only_another_program() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("program"), "/bin/bash\n-l").unwrap();
        let is = |p: &[&str]| separate(d.path(), &p.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(is(&["mysql", "-u", "x"]) && is(&["/bin/bash"]));
        assert!(!is(&[]) && !is(&["/bin/bash", "-l"]));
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
