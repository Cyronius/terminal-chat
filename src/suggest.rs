use crate::permit;
use crate::shells::Kind;

const MAX: usize = 400;

// The one command in an answer. The model should write it on its own line after "$ ", but small models forget that.
pub fn find(answer: &str, shell: Kind) -> Option<String> {
    pick(answer, shell, &|p| which::which(p).is_ok())
}

fn pick(answer: &str, shell: Kind, exists: &dyn Fn(&str) -> bool) -> Option<String> {
    let mut found: Vec<&str> = answer.lines().filter_map(|l| marked(l.trim())).collect();
    if found.is_empty() {
        found = fenced(answer);
        found.extend(answer.lines().filter_map(|l| l.trim().strip_prefix('`')?.strip_suffix('`')).filter(|l| !l.contains('`')));
    }
    let line = answer.trim();
    if found.is_empty() && line.lines().count() == 1 && !line.ends_with(['.', '?', '!', ':']) && !line.starts_with(|c: char| c.is_uppercase() && !is_cmdlet(line)) {
        found = vec![line];
    }
    found.retain(|c| !c.is_empty() && !has_gap(c));
    found.sort();
    found.dedup();
    // With two different commands, nobody knows which one the user wants.
    let [command] = found[..] else { return None };
    let parsed = permit::parse(command, shell);
    let known = |p: &&str| p.contains(['/', '\\', '&']) || exists(p) || match shell {
        Kind::PowerShell => is_cmdlet(p) || permit::Parsed::is_alias(p),
        _ => BUILT_IN.contains(p),
    };
    // A small model can join two commands, with the next "$ " still between them.
    let joined = command.contains(" $ ") || command.contains("think>");
    let clean = command.len() <= MAX && !command.contains(char::is_control) && !joined;
    (clean && shell != Kind::Other && parsed.is_whole() && parsed.programs().iter().all(known)).then(|| command.into())
}

const BUILT_IN: &[&str] = &[
    "cd", "echo", "export", "unset", "source", ".", "alias", "unalias", "type", "command", "history", "jobs", "fg", "bg", "kill", "wait", "ulimit", "umask", "set", "shopt", "setopt", "printf",
    "read", "test", "[", "true", "false", "pwd", "pushd", "popd", "dirs", "eval", "exec", "hash", "time", "disown",
];

// "Get-ChildItem", with or without its arguments.
fn is_cmdlet(line: &str) -> bool {
    line.split(' ').next().and_then(|w| w.split_once('-')).is_some_and(|(verb, noun)| {
        [verb, noun].iter().all(|w| w.starts_with(|c: char| c.is_ascii_uppercase()) && w.chars().all(|c| c.is_ascii_alphanumeric()))
    })
}

fn marked(line: &str) -> Option<&str> {
    let line = line.trim_matches('`').trim();
    ["$ ", "PS> ", "> "].iter().find_map(|p| line.strip_prefix(p)).map(str::trim)
}

// A block between ``` lines that has only one line.
fn fenced(answer: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for b in answer.split("```").skip(1).step_by(2) {
        let mut body = b.lines().skip(1).filter(|l| !l.trim().is_empty());
        match (body.next(), body.next()) {
            (Some(l), None) => out.push(l),
            _ => return vec![],
        }
    }
    out
}

// "<file name>" is a place for the user's own text, so the command cannot run as it is.
fn has_gap(command: &str) -> bool {
    command.split('<').skip(1).any(|rest| {
        let inner = rest.split_once('>').map_or("", |x| x.0);
        !inner.is_empty() && inner.chars().all(|c| c.is_alphanumeric() || " _-.".contains(c)) && !inner.starts_with(' ')
    })
}

// For llama.cpp: text, then perhaps one command in which every quote and bracket is closed.
pub fn grammar(shell: Kind) -> String {
    let (plain, escape) = match shell {
        Kind::PowerShell => (r#"[^'"`\n(){}]"#, r#""`" [^\n]"#),
        _ => (r#"[^'"`\\\n(){}]"#, r#""\\" [^\n]"#),
    };
    let inside = match shell {
        Kind::PowerShell => r#"[^"`\n]"#,
        _ => r#"[^"\\\n]"#,
    };
    format!(
        r#"root ::= think? line ("\n" line)* ("\n$ " command)?
think ::= "<think>" ([^<] | "<" [^/])* "</think>" "\n"*
line ::= ([^$\n] [^\n]*)?
command ::= first piece*
first ::= [a-zA-Z.&~/_]
piece ::= {plain} | escape | "'" [^'\n]* "'" | "\"" ({inside} | escape)* "\"" | "(" piece* ")" | "{{" piece* "}}"
escape ::= {escape}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Traces: ASK-SUGGEST
    #[test]
    fn finds_one_command_that_the_shell_can_read() {
        let exists = |p: &str| ["git", "ls", "wc", "find", "sort", "netstat"].contains(&p);
        let find = |a: &str| pick(a, Kind::Bash, &exists);
        let power = |a: &str| pick(a, Kind::PowerShell, &exists);
        assert_eq!(find("The branch is new.\n$ git push -u origin x").as_deref(), Some("git push -u origin x"));
        assert_eq!(find("Use this:\n```bash\nls -la | wc -l\n```\nIt counts.").as_deref(), Some("ls -la | wc -l"));
        assert_eq!(find("`find . -name '*.tmp' -delete`").as_deref(), Some("find . -name '*.tmp' -delete"));
        assert_eq!(find("git status --short").as_deref(), Some("git status --short"));
        assert_eq!(power("Get-ChildItem -Recurse | Sort-Object Length").as_deref(), Some("Get-ChildItem -Recurse | Sort-Object Length"));
        assert_eq!(power("$ netstat -ano\nThen:\n$ taskkill /PID <pid>\nThe best:\n$ netstat -ano").as_deref(), Some("netstat -ano"));
        assert_eq!(find("$ cd sub && ls").as_deref(), Some("cd sub && ls"));
        assert_eq!(find("$ del /s /q *.tmp"), None);
        assert_eq!(find("$ ls && $ git log"), None);
        assert_eq!(find("$ git log # the log</think>$ ls"), None);
        assert!(power("$ del a.tmp").is_some() && power("Nothing uses it") == None);
        assert_eq!(find("`$ ls`").as_deref(), Some("ls"));
        assert_eq!(power("x\nPS> Get-Item 'a b'").as_deref(), Some("Get-Item 'a b'"));
        for a in [
            "no command", "Use `ls` or `pwd` here", "`ls`\n`pwd`", "Nothing is listening on port 3000", "git shows this after a checkout.", "$ ls\n$ pwd", "$ echo 'open", "$ git checkout <branch>", "$ ls\u{1b}[2K", "$ ", "costs $ 5 now", "```\na\nb\n```", "```\nls\n```\n```\npwd\n```", "$ if true; then",
        ] {
            assert_eq!(find(a), None, "{a}");
        }
        assert_eq!(find("$ sort < a.txt > b.txt").as_deref(), Some("sort < a.txt > b.txt"));
    }
}
