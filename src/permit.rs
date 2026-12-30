use crate::config::Config;
use crate::shells::Kind;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

pub const EDITS: &str = "edits in the project";

pub const WITH_SUBCOMMANDS: &[&str] = &["git", "cargo", "npm", "pnpm", "yarn", "dotnet", "docker", "kubectl", "gh", "go", "uv"];

// The next word of these is a script, a program or a setting, so a rule covers only the exact command.
const EXACT: &[&str] = &["run", "exec", "x", "dlx", "tool", "api", "config", "alias", "compose", "run-script", "pip"];

// These start the program that their arguments name.
const WRAPPERS: &[&str] = &[
    "eval", "source", ".", "exec", "command", "builtin", "env", "sudo", "doas", "xargs", "nohup", "time", "timeout", "nice", "setsid", "watch",
    "trap", "alias", "find", "parallel", "invoke-expression", "invoke-command", "start-process", "start-job", "foreach-object", "set-alias", "new-alias",
];

const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "fish", "cmd", "powershell", "pwsh", "wsl"];

#[derive(Default, Debug)]
pub struct Parsed {
    // Every program in the command with its arguments. None is a word that is only known when it runs.
    parts: Vec<Vec<Option<String>>>,
    reads: Vec<String>,
    writes: bool,
    unclear: bool,
    broken: bool,
    chain: bool,
}

pub fn parse(command: &str, shell: Kind) -> Parsed {
    let powershell = shell == Kind::PowerShell;
    let language = if powershell { tree_sitter_powershell::LANGUAGE } else { tree_sitter_bash::LANGUAGE };
    let mut p = Parsed::default();
    let mut parser = Parser::new();
    let tree = parser.set_language(&language.into()).ok().and_then(|_| parser.parse(command, None));
    let Some(tree) = tree else {
        p.unclear = true;
        return p;
    };
    let hidden = |c: char| (c.is_control() && c != '\n' && c != '\t') || (c.is_whitespace() && !c.is_ascii());
    // PowerShell accepts typographic quotes and dashes, and the parser does not.
    let odd = |c: char| matches!(c, '`' | '\u{2010}'..='\u{201f}');
    p.broken = tree.root_node().has_error();
    p.unclear = p.broken
        || command.contains(hidden)
        || (powershell && (command.contains(odd) || command.contains("--%")))
        || (!powershell && command.contains("\\\n"));
    if powershell {
        p.powershell(tree.root_node(), command);
    } else {
        p.bash(tree.root_node(), command);
    }
    p.unclear |= p.parts.is_empty() || p.parts.iter().flatten().any(Option::is_none);
    p
}

fn children(n: Node) -> Vec<Node> {
    n.children(&mut n.walk()).collect()
}

impl Parsed {
    fn bash(&mut self, n: Node, s: &str) {
        match n.kind() {
            "command" => {
                let mut words = Vec::new();
                for c in children(n) {
                    match c.kind() {
                        "command_name" => words.push(c.child(0).and_then(|w| bash_word(w, s))),
                        "file_redirect" | "variable_assignment" | "heredoc_redirect" | "herestring_redirect" => {}
                        _ => words.push(bash_word(c, s)),
                    }
                    if !matches!(c.kind(), "word" | "number" | "string_content") {
                        self.bash(c, s);
                    }
                }
                self.parts.push(words);
            }
            "file_redirect" => {
                let parts = children(n);
                let how = parts.iter().find(|c| !c.is_named()).map_or("", |c| c.kind());
                let to = parts.last().and_then(|w| bash_word(*w, s));
                match (how, to.as_deref()) {
                    (">&" | "<&", Some(t)) if t == "-" || t.chars().all(|c| c.is_ascii_digit()) => {}
                    (_, Some("/dev/null")) => {}
                    ("<", Some(t)) => self.reads.push(t.into()),
                    _ => self.writes = true,
                }
                parts.into_iter().filter(|c| c.kind().contains("substitution")).for_each(|c| self.bash(c, s));
            }
            kind => {
                let plain = ["program", "list", "pipeline", "subshell", "redirected_statement", "negated_command", "comment", "command_name"];
                let quoted = ["string", "raw_string", "concatenation", "word", "number", "string_content"];
                self.unclear |= if n.is_named() { !plain.contains(&kind) && !quoted.contains(&kind) } else { kind == "&" };
                children(n).into_iter().for_each(|c| self.bash(c, s));
            }
        }
    }

    fn powershell(&mut self, n: Node, s: &str) {
        if n.kind() != "command" {
            self.chain |= matches!(n.kind(), "&&" | "||");
            let plain = ["program", "statement_list", "pipeline", "pipeline_chain", "pipeline_chain_tail", "empty_statement", "comment"];
            self.unclear |= if n.is_named() { !plain.contains(&n.kind()) } else { n.kind() == "&" };
            children(n).into_iter().for_each(|c| self.powershell(c, s));
            return;
        }
        let mut words = Vec::new();
        for c in children(n) {
            match c.kind() {
                "command_name" => words.push(Some(s[c.byte_range()].to_string()).filter(|t| !t.contains(['$', '"', '\'', '@']))),
                "command_name_expr" => words.push(powershell_word(c, s)),
                "command_elements" => {
                    let mut end = None;
                    for e in children(c) {
                        match e.kind() {
                            "command_argument_sep" | "," => {
                                end = None;
                                continue;
                            }
                            "redirection" => self.redirection(e, s),
                            // Two pieces without a space are one word, such as ."./x".
                            _ if end == Some(e.start_byte()) => words.push(None),
                            // Without a space, the parser takes `a>b` for one word.
                            "generic_token" if s[e.byte_range()].contains(['<', '>']) => {
                                let text = s[e.byte_range()].trim_start_matches(|c: char| c.is_ascii_digit() || c == '*').to_lowercase();
                                self.writes |= !matches!(text.as_str(), ">$null" | ">>$null" | ">&1");
                            }
                            _ => {
                                let w = powershell_word(e, s);
                                if w.is_none() {
                                    self.powershell(e, s);
                                }
                                words.push(w);
                            }
                        }
                        end = Some(e.end_byte());
                    }
                }
                _ => self.unclear = true,
            }
        }
        self.parts.push(words);
    }

    fn redirection(&mut self, n: Node, s: &str) {
        let text = s[n.byte_range()].to_string();
        let to_nothing = text.trim_start_matches(|c: char| c.is_ascii_digit() || "*>".contains(c)).trim().eq_ignore_ascii_case("$null");
        let merge = children(n).iter().any(|c| c.kind() == "merging_redirection_operator");
        self.writes |= !to_nothing && !merge;
        children(n).into_iter().filter(|_| !to_nothing && !merge).for_each(|c| self.powershell(c, s));
    }

    // Has a program, and no quote or block that stays open.
    pub fn is_whole(&self) -> bool {
        !self.broken && !self.parts.is_empty()
    }

    pub fn has_chain(&self) -> bool {
        self.chain
    }

    pub fn parts(&self) -> impl Iterator<Item = &Vec<Option<String>>> {
        self.parts.iter()
    }

    // The programs that the command starts, as the user wrote them.
    pub fn programs(&self) -> Vec<&str> {
        self.parts.iter().filter_map(|p| p.first()?.as_deref()).collect()
    }

    pub fn is_alias(name: &str) -> bool {
        ALIASES.iter().any(|(a, _)| a.eq_ignore_ascii_case(name))
    }

    // The target, when the command is only one `cd`.
    pub fn change_folder(&self, shell: Kind) -> Option<String> {
        match &self.parts[..] {
            [words] if !self.unclear && !self.writes && self.reads.is_empty() => match &words[..] {
                [Some(cd), Some(to)] if cd == "cd" || alias(&cd.to_lowercase(), shell) == "set-location" => Some(to.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    // What a saved rule for this command covers. None means that no rule is possible.
    pub fn rule(&self, command: &str) -> Option<String> {
        let [words] = &self.parts[..] else { return None };
        if self.unclear || self.writes || !self.reads.is_empty() {
            return None;
        }
        let words: Vec<&str> = words.iter().flatten().map(String::as_str).collect();
        let name = program(words[0]);
        let script = SHELLS.contains(&name.as_str()) && words.get(1).is_some_and(|w| !w.starts_with(['-', '/']));
        if WRAPPERS.contains(&name.as_str()) || (SHELLS.contains(&name.as_str()) && !script) {
            return None;
        }
        let rule = match words[..] {
            [first, second, ..] if WITH_SUBCOMMANDS.contains(&first) && !second.starts_with('-') && !EXACT.contains(&second) => {
                format!("{first} {second}")
            }
            _ => command.trim().to_string(),
        };
        Some(rule).filter(|r| r != EDITS && !r.starts_with(crate::mcp::RULE))
    }

    pub fn denied(&self, command: &str, rule: &str, shell: Kind) -> bool {
        self.denied_at(command, rule, shell, 0)
    }

    fn denied_at(&self, command: &str, rule: &str, shell: Kind, depth: usize) -> bool {
        let rule: Vec<String> = rule.to_lowercase().split_whitespace().map(String::from).collect();
        if rule.is_empty() {
            return false;
        }
        let text = rule.join(" ");
        self.parts.iter().any(|words| {
            if hits(words, &rule) {
                return true;
            }
            let Some(Some(first)) = words.first() else { return false };
            let name = program(first);
            if !WRAPPERS.contains(&name.as_str()) && !SHELLS.contains(&name.as_str()) {
                return false;
            }
            let inner = |t: &str| depth < 4 && parse(t, shell).denied_at(t, &text, shell, depth + 1);
            (1..words.len()).any(|i| hits(&words[i..], &rule) || words[i].as_deref().is_some_and(|t| t.contains(char::is_whitespace) && inner(t)))
        }) || (self.unclear && plain_text_has(command, &rule))
    }

    // `inside` gets the folder where the command is at that moment, and a path.
    pub fn read_only(&self, shell: Kind, folder: &Path, inside: &dyn Fn(&Path, &str) -> bool) -> bool {
        if self.unclear || self.writes {
            return false;
        }
        let mut folders = vec![folder.to_path_buf()];
        // PowerShell accepts both slashes on every system.
        let good = |folders: &[PathBuf], w: &str| {
            let w = if shell == Kind::PowerShell { w.replace('\\', "/") } else { w.into() };
            safe_path(&w) && folders.iter().all(|f| inside(f, &w))
        };
        for words in &self.parts {
            let words: Vec<&str> = words.iter().flatten().map(String::as_str).collect();
            // A path as the program name could be a program from the project.
            if words[0].contains(['/', '\\', '*', '?', '[']) {
                return false;
            }
            let (name, args) = (alias(&words[0].to_lowercase(), shell), &words[1..]);
            let paths_good = args.iter().all(|a| path_of(a).is_none_or(|p| good(&folders, p)));
            if matches!(name.as_str(), "cd" | "set-location") {
                let [to] = args else { return false };
                if to.starts_with('-') || !paths_good {
                    return false;
                }
                // After `cd a || x`, the folder can be the old one or the new one.
                folders.extend(folders.clone().iter().map(|f| f.join(if shell == Kind::PowerShell { to.replace('\\', "/") } else { to.to_string() })));
                continue;
            }
            let ok = if shell == Kind::PowerShell && CMDLETS.contains(&name.as_str()) {
                name == "write-output" || (paths_good && args.iter().all(|a| drive_or_plain(a) && !a.to_lowercase().starts_with("-follow")))
            } else {
                // PowerShell 5.1 can split an argument with a quote into more arguments.
                let split = |a: &&str| shell == Kind::PowerShell && (a.contains('"') || (a.contains(' ') && a.ends_with('\\')));
                let repo = || name != "git" || (folders.len() == 1 && git_is_plain(folder));
                !args.iter().any(split) && (NO_PATHS.contains(&name.as_str()) || paths_good) && only_reads(&name, args, shell) && repo()
            };
            if !ok {
                return false;
            }
        }
        self.reads.iter().all(|r| good(&folders, r))
    }
}

fn bash_word(n: Node, s: &str) -> Option<String> {
    let raw = &s[n.byte_range()];
    match n.kind() {
        "word" if raw.contains(['$', '`', '{', '}']) => None,
        "word" | "number" => Some(unescape(raw, None)),
        "raw_string" => Some(raw.trim_start_matches('\'').trim_end_matches('\'').into()),
        "string" => {
            let plain = children(n).iter().all(|c| matches!(c.kind(), "\"" | "string_content"));
            let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
            plain.then(|| unescape(inner, Some("$`\"\\")))
        }
        "concatenation" => children(n).into_iter().map(|c| bash_word(c, s)).collect(),
        _ => None,
    }
}

fn unescape(t: &str, only: Option<&str>) -> String {
    let mut out = String::new();
    let mut chars = t.chars();
    while let Some(c) = chars.next() {
        match (c, chars.clone().next()) {
            ('\\', Some(next)) if only.is_none_or(|o| o.contains(next)) => {
                out.push(next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

fn powershell_word(n: Node, s: &str) -> Option<String> {
    let raw = &s[n.byte_range()];
    if raw.strip_prefix('-').is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())) {
        return Some(raw.into());
    }
    match n.kind() {
        "command_parameter" => Some(raw.trim_end_matches(':').into()),
        "generic_token" => Some(raw.to_string()).filter(|t| !t.contains(['$', '"', '\'', '(', ')', '{', '}', ';', '|', '&']) && !t.starts_with('@')),
        "integer_literal" | "real_literal" => Some(raw.into()),
        "verbatim_string_characters" => Some(raw.strip_prefix('\'')?.strip_suffix('\'')?.replace("''", "'")),
        "expandable_string_literal" => {
            let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
            Some(inner.to_string()).filter(|t| !t.contains(['$', '"']))
        }
        "command_name_expr" | "path_command_name" | "array_literal_expression" | "unary_expression" | "string_literal" => match children(n)[..] {
            [one] => powershell_word(one, s),
            _ => None,
        },
        _ => None,
    }
}

const ALIASES: &[(&str, &str)] = &[
    ("ls", "get-childitem"), ("dir", "get-childitem"), ("gci", "get-childitem"), ("cat", "get-content"), ("gc", "get-content"), ("type", "get-content"),
    ("pwd", "get-location"), ("gl", "get-location"), ("cd", "set-location"), ("sl", "set-location"), ("chdir", "set-location"), ("sls", "select-string"),
    ("select", "select-object"), ("sort", "sort-object"), ("measure", "measure-object"), ("where", "where-object"), ("?", "where-object"), ("gi", "get-item"),
    ("echo", "write-output"), ("write", "write-output"), ("diff", "compare-object"), ("compare", "compare-object"), ("rm", "remove-item"), ("del", "remove-item"),
    ("ri", "remove-item"), ("rd", "remove-item"), ("rmdir", "remove-item"), ("erase", "remove-item"), ("iex", "invoke-expression"), ("icm", "invoke-command"),
    ("start", "start-process"), ("saps", "start-process"), ("sajb", "start-job"), ("%", "foreach-object"), ("foreach", "foreach-object"), ("sal", "set-alias"),
    ("nal", "new-alias"), ("cp", "copy-item"), ("copy", "copy-item"), ("mv", "move-item"), ("move", "move-item"), ("curl", "invoke-webrequest"),
    ("wget", "invoke-webrequest"), ("iwr", "invoke-webrequest"), ("irm", "invoke-restmethod"), ("kill", "stop-process"), ("spps", "stop-process"),
];

fn alias(name: &str, shell: Kind) -> String {
    let long = ALIASES.iter().find(|(a, _)| shell == Kind::PowerShell && *a == name);
    long.map_or(name, |(_, l)| l).into()
}

// "C:\Git\git.exe" and "GIT" are both "git".
fn program(word: &str) -> String {
    let last = word.rsplit(['/', '\\']).next().unwrap_or(word).to_lowercase();
    let last = [".exe", ".cmd", ".bat"].iter().find_map(|e| last.strip_suffix(e)).unwrap_or(&last).to_string();
    match last.as_str() {
        "iex" | "icm" | "start" | "saps" | "sajb" | "%" | "foreach" | "sal" | "nal" => alias(&last, Kind::PowerShell),
        _ => last,
    }
}

// In both shells `rm` and `Remove-Item` are the same thing for a deny rule.
fn same_program(a: &str, b: &str) -> bool {
    let long = |t: &str| alias(&program(t), Kind::PowerShell);
    long(a) == long(b)
}

fn hits(words: &[Option<String>], rule: &[String]) -> bool {
    let Some(Some(first)) = words.first() else { return false };
    if !same_program(first, &rule[0]) {
        return false;
    }
    let args: Vec<String> = words[1..].iter().map(|w| w.clone().unwrap_or_default().to_lowercase()).collect();
    let option = |w: &str| w.starts_with('-') && w.len() > 1;
    // "-rf" is "-r -f".
    let split = |w: &str| -> Vec<String> {
        let short = !w.starts_with("--") && w.len() > 2 && w[1..].chars().all(|c| c.is_ascii_alphabetic());
        if short { w[1..].chars().map(|c| format!("-{c}")).collect() } else { vec![w.split('=').next().unwrap_or(w).to_string()] }
    };
    let (options, names): (Vec<&String>, Vec<&String>) = rule[1..].iter().partition(|w| option(w));
    let have: Vec<String> = args.iter().filter(|w| option(w)).flat_map(|w| split(w)).collect();
    if !options.iter().flat_map(|w| split(w)).all(|o| have.contains(&o)) {
        return false;
    }
    if names.is_empty() {
        return true;
    }
    // The word after an option can be its value or the subcommand, as in `git -C folder push`.
    let mut after_option = false;
    for (i, w) in args.iter().enumerate() {
        if option(w) {
            after_option = true;
            continue;
        }
        if args[i..].iter().filter(|w| !option(w)).zip(&names).filter(|(a, b)| a == *b).count() == names.len() {
            return true;
        }
        if !after_option {
            return false;
        }
        after_option = false;
    }
    false
}

// For commands that the parser cannot read: better one refusal too many.
fn plain_text_has(command: &str, rule: &[String]) -> bool {
    let words: Vec<String> = command
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || ";&|<>$`(){}'\"".contains(c))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    words.windows(rule.len()).any(|w| w == rule)
}

const CMDLETS: &[&str] = &[
    "get-childitem", "get-content", "get-location", "get-item", "select-string", "select-object", "sort-object", "measure-object", "where-object",
    "test-path", "resolve-path", "get-filehash", "compare-object", "write-output", "get-date",
];

// These use their arguments as text and open no files.
const NO_PATHS: &[&str] = &["echo", "printf", "true", "false", "seq", "tr", "pwd"];

fn only_reads(name: &str, args: &[&str], shell: Kind) -> bool {
    let options = || args.iter().filter(|a| a.starts_with('-') && a.len() > 1);
    let short = |a: &str, letters: &str| !a.starts_with("--") && a.starts_with('-') && a.contains(|c| letters.contains(c));
    // GNU programs and git accept a shorter form of a long option.
    let long = |a: &str, full: &[&str]| {
        let a = a.split('=').next().unwrap_or(a);
        a.len() > 2 && a.starts_with("--") && full.iter().any(|f| f.starts_with(a))
    };
    let names = || args.iter().filter(|a| !a.starts_with('-')).count();
    match name {
        "python" | "python3" | "node" | "npm" | "cargo" | "rustc" | "dotnet" | "go" => matches!(args, ["--version"]) || (name == "go" && args == ["version"]),
        "git" => git_only_reads(args),
        "rg" => !options().any(|a| short(a, "zL") || ["--pre", "--hostname-bin", "--search-zip", "--follow"].iter().any(|f| a.starts_with(f))),
        "grep" => !options().any(|a| short(a, "R") || long(a, &["--dereference-recursive"])),
        "pwd" | "true" | "false" | "seq" | "tr" | "printf" | "echo" | "head" | "tail" | "wc" | "cut" | "stat" | "basename" | "dirname" | "which" => true,
        _ if shell == Kind::PowerShell => false,
        // With these options, they follow links out of the project.
        "ls" | "du" => !options().any(|a| short(a, "LH") || long(a, &["--dereference", "--dereference-args", "--dereference-command-line"])),
        "diff" => !options().any(|a| short(a, "r") || long(a, &["--recursive"])),
        "cat" | "nl" | "tac" | "rev" | "fold" | "comm" | "cmp" | "realpath" | "readlink" => true,
        "sort" => !options().any(|a| short(a, "oT") || long(a, &["--output", "--compress-program", "--temporary-directory", "--files0-from"])),
        "uniq" => names() <= 1,
        // Only the form that prints lines, because other sed scripts can write files and run programs.
        "sed" => matches!(args, ["-n", script, ..] if script.strip_suffix('p').is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || ",$".contains(c))))
            && options().count() == 1,
        "find" => {
            const SAFE: &[&str] = &[
                "-name", "-iname", "-path", "-ipath", "-type", "-maxdepth", "-mindepth", "-size", "-mtime", "-mmin", "-newer", "-print", "-print0", "-not",
                "-o", "-a", "-and", "-or", "-empty", "-regex", "-iregex", "-prune", "-ls",
            ];
            options().all(|a| SAFE.contains(a) || a[1..].chars().all(|c| c.is_ascii_digit()))
        }
        _ => false,
    }
}

fn git_only_reads(args: &[&str]) -> bool {
    let Some((sub, rest)) = args.split_first() else { return false };
    const BAD: &[&str] = &["--output", "--ext-diff", "--textconv", "--open-files-in-pager", "--help"];
    let bad = |a: &&str| {
        let name = a.split('=').next().unwrap_or(a);
        (name.len() > 2 && name.starts_with("--") && BAD.iter().any(|b| b.starts_with(name))) || (*sub == "grep" && a.starts_with("-O"))
    };
    if rest.iter().any(bad) {
        return false;
    }
    match *sub {
        "status" | "log" | "diff" | "show" | "ls-files" | "ls-tree" | "blame" | "grep" | "rev-parse" | "describe" | "shortlog" => true,
        "branch" => rest.iter().all(|a| ["-a", "-r", "-v", "-vv", "--list", "--show-current", "--all"].contains(a)),
        "remote" => rest.iter().all(|a| *a == "-v"),
        "tag" => matches!(rest, [] | ["-l"] | ["--list"]),
        "stash" => rest == ["list"],
        "--version" => rest.is_empty(),
        _ => false,
    }
}

// The settings of a downloaded repo can start programs when git only reads.
fn git_is_plain(folder: &Path) -> bool {
    for dir in folder.ancestors() {
        let bare = dir.join("HEAD").exists() && dir.join("objects").exists() && dir.join("refs").exists();
        if bare || (dir.join(".git").exists() && dir.join(".gitmodules").exists()) {
            return false;
        }
        let mut git = dir.join(".git");
        if !git.exists() {
            continue;
        }
        if let Ok(link) = std::fs::read_to_string(&git) {
            git = dir.join(link.trim_start_matches("gitdir:").trim());
            if let Ok(common) = std::fs::read_to_string(git.join("commondir")) {
                git = git.join(common.trim());
            }
        }
        let Ok(settings) = std::fs::read_to_string(git.join("config")) else { return false };
        let settings = settings.to_lowercase();
        const RUNS: &[&str] = &["fsmonitor", "external", "textconv", "pager", "include", "filter", "command", "hookspath", "program", "worktreeconfig"];
        return !RUNS.iter().any(|r| settings.contains(r));
    }
    false
}

// The part of an argument that could be a path.
fn path_of(arg: &str) -> Option<&str> {
    if !arg.starts_with('-') || arg == "-" {
        return Some(arg);
    }
    match arg.split_once('=') {
        Some((_, value)) => Some(value),
        // "-f/etc/x" has its value attached, and this text never counts as a safe path.
        None if arg.contains(['/', '\\', '~']) || arg.contains("..") => Some("~"),
        None => None,
    }
}

// "~" leaves the project, and in older versions of Bash ".*" also finds "..".
fn safe_path(w: &str) -> bool {
    !w.starts_with('~') && !w.split(['/', '\\']).any(|c| c.starts_with('.') && c.contains(['*', '?', '[']))
}

// PowerShell reads "env:X" and "HKLM:\X" as paths.
fn drive_or_plain(a: &str) -> bool {
    let drive = a.len() > 2 && a.as_bytes()[0].is_ascii_alphabetic() && a[1..].starts_with(":\\") | a[1..].starts_with(":/");
    !a.contains(':') || (drive && !a[2..].contains(':'))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    Session,
    Project,
    Global,
}

type Projects = BTreeMap<String, Vec<String>>;

// The saved answers. Project rules stay in the user's config, so a repo cannot give itself permission.
#[derive(Default)]
pub struct Rules {
    pub deny: Vec<String>,
    pub ask_for_reads: bool,
    global: Vec<String>,
    projects: Projects,
    session: Projects,
    config: Option<PathBuf>,
    session_file: Option<PathBuf>,
}

impl Rules {
    pub fn load(config: &Path, session: Option<&Path>) -> Result<Rules> {
        let c = Config::load(config)?;
        let session_file = session.map(|d| d.join("allowed"));
        let text = session_file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
        Ok(Rules {
            deny: c.deny,
            ask_for_reads: c.read_only == Some(false),
            global: c.allow,
            projects: c.projects,
            session: text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
            config: Some(config.into()),
            session_file,
        })
    }

    pub fn allows(&self, project: &Path, rule: &str) -> bool {
        let key = project.display().to_string();
        let has = |p: &Projects| p.get(&key).is_some_and(|r| r.iter().any(|r| r == rule));
        self.global.iter().any(|r| r == rule) || has(&self.projects) || has(&self.session)
    }

    pub fn add(&mut self, project: &Path, rule: &str, scope: Scope) -> Result<()> {
        let key = project.display().to_string();
        let put = |list: &mut Vec<String>| {
            if !list.iter().any(|r| r == rule) {
                list.push(rule.into());
            }
        };
        if scope == Scope::Session {
            put(self.session.entry(key).or_default());
            return match &self.session_file {
                Some(f) => std::fs::write(f, serde_json::to_string(&self.session)?).context("cannot save the session rule"),
                None => Ok(()),
            };
        }
        let Some(file) = &self.config else { return Ok(()) };
        // Read again, because another shell can have changed the file.
        let mut c = Config::load(file)?;
        put(if scope == Scope::Global { &mut c.allow } else { c.projects.entry(key).or_default() });
        c.save(file)?;
        (self.global, self.projects) = (c.allow, c.projects);
        Ok(())
    }
}

// The git folder around `folder`, or `folder` itself.
pub fn project_of(folder: &Path, home: &Path) -> PathBuf {
    let root = folder.ancestors().find(|d| d.join(".git").exists());
    root.filter(|r| !home.starts_with(r)).unwrap_or(folder).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::{Bash, PowerShell};

    fn denied(c: &str, rule: &str, k: Kind) -> bool {
        parse(c, k).denied(c, rule, k)
    }

    // Traces: ASK-PERM-PARSE
    #[test]
    fn a_deny_rule_finds_the_command_in_every_form() {
        let both = ["git push", "GIT  push origin", "git -C folder push", "git -c a=b --no-pager push -f", "echo x && git push", "ls; git push", "ls | git push", "C:/bin/git.exe push"];
        for c in both {
            assert!(denied(c, "git push", Bash), "bash: {c}");
            assert!(denied(c, "git push", PowerShell), "powershell: {c}");
        }
        for c in [
            "echo $(git push)", "(cd x; git push)", "X=1 git push", "env X=1 git push", "sudo git push", "bash -c 'cd x && git push'", "eval \"git push\"",
            "for i in 1; do git push; done", "if true; then git push; fi", "f() { git push; }; f", "g\\it push", "'git' push", "g'i't push", "echo `git push`",
            "find . -exec git push \\;", "ls | xargs git push", "/usr/bin/git push", "! git push", "git push &", "git \\\n push", "cat <(git push)",
        ] {
            assert!(denied(c, "git push", Bash), "bash: {c}");
        }
        for c in ["& 'git' push", "if ($?) { git push }", "iex 'git push'", "ls | % { git push }", "Start-Process git push", "powershell -Command 'git push'", "echo (git push)", "cmd /c 'git push'"] {
            assert!(denied(c, "git push", PowerShell), "powershell: {c}");
        }
        for c in ["git pushx", "git commit -m push", "git log push", "echo git push", "git commit -m 'git push'", "git status"] {
            assert!(!denied(c, "git push", Bash), "bash: {c}");
            assert!(!denied(c, "git push", PowerShell), "powershell: {c}");
        }
        for c in ["rm -rf x", "rm -fr x", "rm -r -f x", "rm x -rfv"] {
            assert!(denied(c, "rm -rf", Bash), "{c}");
        }
        assert!(!denied("rm -r x", "rm -rf", Bash));
        assert!(denied("del x", "Remove-Item", PowerShell) && denied("Remove-Item x", "rm", PowerShell));
    }

    // Traces: ASK-PERM-PARSE
    #[test]
    fn a_rule_needs_one_command_that_is_fully_known() {
        let rule = |c: &str, k| parse(c, k).rule(c);
        for k in [Bash, PowerShell] {
            for (c, want) in [("git commit -m x", "git commit"), ("cargo test --all", "cargo test"), ("rm a.txt", "rm a.txt"), ("npm run build", "npm run build"), ("git -c x status", "git -c x status"), ("python 'a b.py'", "python 'a b.py'")] {
                assert_eq!(rule(c, k).as_deref(), Some(want), "{k:?}: {c}");
            }
            for c in ["git status; rm x", "git status && rm x", "git status | sh", "git status > x", "git status $(rm x)", "git status\nrm x", "rm $x", "$x push", "", "git status \u{1b}[2K", "git status\u{a0}x"] {
                assert_eq!(rule(c, k), None, "{k:?}: {c}");
            }
        }
        assert_eq!(rule("./git status", Bash).as_deref(), Some("./git status"));
        assert_eq!(rule(".\\git status", PowerShell).as_deref(), Some(".\\git status"));
        for c in ["git status `rm x`", "eval ls", "source x", ". x", "bash -c ls", "env ls", "X=1 ls", "git status &", "cat < x", "cat <<E\nx\nE", "ls {a,b}", "git status $'x'", "f() { ls; }", "echo \"$x\"", "git 'status", "edits in the project", "MCP tool: a/b"] {
            assert_eq!(rule(c, Bash), None, "{c}");
        }
        for c in ["iex ls", "& $x", "& 'git' status", "powershell -EncodedCommand AAAA", "ls | % { ls }", "git status `\n x", "$x = 1", "git --% status", "Get-Item @x", "git status \u{201c}x\u{201d}", "cat .\"./x\"", "[IO.File]::Delete('x')", "ls -Path:$x"] {
            assert_eq!(rule(c, PowerShell), None, "{c}");
        }
    }

    // Traces: ASK-PERM-READ
    #[test]
    fn only_commands_that_read_the_project_are_free() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
        let tools = crate::tools::Tools::new(root.clone(), Rules::default());
        let mut wrong = Vec::new();
        let free = |c: &str, k| tools.reads_only(c, k);
        for c in [
            "ls", "ls -la src", "cat a.txt | head -5", "grep -rn 'foo\\|bar' . 2>/dev/null", "find . -name '*.rs' -type f", "find . -maxdepth 2 | sort | uniq -c", "wc -l *.py", "git status",
            "git log --oneline -5", "git diff HEAD~2 -- src/a.rs", "git show HEAD:a.txt", "git branch -a", "cd sub && ls", "sed -n '1,20p' a.txt", "rg -n foo src", "echo \"/etc is a folder\"", "ls 2>&1", "sort -t, -k2 -n a", "cat < a.txt", "python --version", "pwd; ls",
        ] {
            if !free(c, Bash) { wrong.push(format!("bash asks: {c}")); }
        }
        for c in [
            "ls", "Get-ChildItem -Recurse -Filter *.rs", "cat a.txt | select -First 5", "Get-Content 'a b.txt' -Tail 3", "sls foo *.txt", "git status 2>$null", "git status 2>&1", "gci src,sub", "git log --oneline -5", "cd sub; ls", "ls | where Length -gt 5 | sort Name", "Get-Content -Path:a.txt",
        ] {
            if !free(c, PowerShell) { wrong.push(format!("powershell asks: {c}")); }
        }
        for c in [
            "cat ~/.ssh/id_rsa", "cat ../x", "cat /etc/passwd", "cat sub/../../x", "cat {/etc/passwd,x}", "cat .*/x", "cat .?/x", "cat \"$HOME/x\"", "cat $x", "cat < ../x", "cat < ~/x", "cd ..", "cd", "cd -", "cd sub && cat ../../x", "cd sub && cat ../a", "grep --file=../x a", "grep -f../x a",
            "find . -delete", "find . -exec rm {} \\;", "find . -fprint x", "find -L .", "find ..", "ls > a.txt", "ls >> a.txt", "ls &> a", "ls >& a", "ls | tee a", "sort -o a b", "sort -no a b", "sort --out=a b", "sort --compress-prog=x b", "uniq a b", "rg --pre x y", "rg -z a", "grep -R a .",
            "git diff --output=a", "git diff --outp=a", "git log --ext-diff", "git grep -Ovi x", "git branch new", "git tag v1", "git -C sub status", "git push", "git fetch", "git stash", "git status --help", "cd sub && git status", "git diff --no-index ../a b", "git remote update",
            "sed -i s/a/b/ a", "sed -n 'w x' a", "sed -n '1p' -i a", "awk 1 a", "curl x", "./ls", "PATH=. ls", "ls &", "ls; rm x", "env", "echo $(rm x)", "python a.py", "tail -f/etc/x", "rm a", "alias ls=rm; ls", "ls() { rm x; }; ls", "\\../ls",
        ] {
            if free(c, Bash) { wrong.push(format!("bash is free: {c}")); }
        }
        for c in [
            "cat ..\\x", "cat a,..\\x", "cat a,..\\..\\x", "gc C:\\Windows\\win.ini", "gc Env:PATH", "ls HKLM:\\", "gc FileSystem::C:\\x", "gc ~\\x", "gc -Path:..\\x", "gc \"$home\\x\"", "gc .\"./x\"", "ls | % { rm $_ }", "ls | where { rm x }", "ls > a", "ls a>b", "ls>a", "ls 2>a", "ls a 2>b", "ls a>>b", "ls a*>b", "ls 3>$x", "ls | Out-File a", "Set-Content a b", "sc a b",
            "curl x", "iex ls", "& ls", "Remove-Item a", "(ls).Delete()", "ls (rm x)", "rg 'a\" --pre=x \"b' .", "git status; git push", "sort -o a b > c", "ls -FollowSymlink", "gc `\"x", "start a", "cd ..; ls", "gc \u{2018}x\u{2019}", "select @{n='x';e={rm x}}",
        ] {
            // Drives exist only on Windows.
            if free(c, PowerShell) && (cfg!(windows) || !c.contains("C:")) { wrong.push(format!("powershell is free: {c}")); }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        for bad in ["[core]\n fsmonitor = x", "[diff \"x\"]\n textconv = x", "[include]\n path = x", "[filter \"x\"]\n clean = x"] {
            std::fs::write(root.join(".git/config"), bad).unwrap();
            assert!(!free("git status", Bash), "{bad}");
        }
    }

    // Traces: ASK-PERM-SCOPE
    #[test]
    fn each_answer_is_valid_only_in_its_scope() {
        let d = tempfile::tempdir().unwrap();
        let (file, one, two) = (d.path().join("cfg/config.toml"), d.path().join("s1"), d.path().join("s2"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let (here, other) = (Path::new("/work/a"), Path::new("/work/b"));
        let mut r = Rules::load(&file, Some(&one)).unwrap();
        r.add(here, "cargo test", Scope::Session).unwrap();
        r.add(here, "git commit", Scope::Project).unwrap();
        r.add(here, "git add", Scope::Global).unwrap();
        r.add(here, "git add", Scope::Global).unwrap();
        for (session, project, want) in [(&one, here, [true, true, true]), (&one, other, [false, false, true]), (&two, here, [false, true, true])] {
            let r = Rules::load(&file, Some(session)).unwrap();
            assert_eq!(["cargo test", "git commit", "git add"].map(|c| r.allows(project, c)), want);
        }
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.matches("git add").count() == 1 && !saved.contains("cargo test"), "{saved}");
    }

    // Traces: ASK-PERM-SCOPE
    #[test]
    fn the_project_is_the_git_folder_but_never_the_home_folder() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let deep = home.join("repo/src/x");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(project_of(&deep, &home), deep);
        std::fs::create_dir_all(home.join(".git")).unwrap();
        assert_eq!(project_of(&deep, &home), deep);
        std::fs::create_dir_all(home.join("repo/.git")).unwrap();
        assert_eq!(project_of(&deep, &home), home.join("repo"));
    }
}
