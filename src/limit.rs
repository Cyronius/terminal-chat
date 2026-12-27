use crate::shells::{self, Kind};
use crate::suggest::BUILT_IN;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

// A small model can think aloud in a command without end.
const MAX_WORDS: usize = 60;
const MAX_PARTS: usize = 9;
// More are too large for one pattern in gufo 0.45.
const MAX_NAMES: usize = 250;

const KEYWORDS: &[&str] = &["if", "then", "elif", "else", "fi", "for", "while", "until", "do", "done", "case", "esac", "[["];
const POWERSHELL_KEYWORDS: &[&str] = &["if", "foreach", "for", "while", "do", "switch", "try", "return", "function"];

// The real options of one program, after `check` found a wrong one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    // "du", or "git" and "log".
    pub program: Vec<String>,
    // Other names of the same program, such as "ls" for Get-ChildItem.
    pub also: Option<String>,
    pub kind: Kinds,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kinds {
    // Each option, and if a value can follow it. `single` programs such as find do not join letters.
    Unix { options: Vec<(String, bool)>, single: bool, others: bool },
    // One list for each parameter set, because only these go together.
    PowerShell(Vec<Vec<String>>),
}

impl Default for Kinds {
    fn default() -> Kinds {
        Kinds::PowerShell(vec![])
    }
}

// What the model may write. It becomes a grammar for llama.cpp or a pattern for gufo.
enum E {
    Lit(String),
    // The inside of [...], with the same escapes in both formats.
    Class(String),
    Seq(Vec<E>),
    Or(Vec<E>),
    Many(Box<E>),
    // At most this many times. A pattern has no limit, because the copies make it too large.
    UpTo(usize, Box<E>),
    // Text in brackets, with more brackets in it.
    Group,
    // All arguments of a program. The first is exact, and the second is a short form for a pattern.
    Words(Box<E>, Box<E>),
}

use E::*;

fn lit(s: &str) -> E {
    Lit(s.into())
}

fn class(s: &str) -> E {
    Class(s.into())
}

fn many(e: E) -> E {
    Many(Box::new(e))
}

fn maybe(e: E) -> E {
    UpTo(1, Box::new(e))
}

fn up_to(n: usize, e: E) -> E {
    UpTo(n, Box::new(e))
}

struct Shape {
    shell: Kind,
    // PowerShell 5.1 has no && and ||.
    chain: bool,
}

impl Shape {
    // A letter that has no special meaning, without `not`.
    fn plain(&self, not: &str) -> E {
        let more = if self.shell == Kind::PowerShell { "" } else { r"\\" };
        Class(format!(r#"^'"`\n(){{}} #$|&;<>{more}{not}"#))
    }

    fn quoted(&self) -> E {
        let (inside, escape) = match self.shell {
            Kind::PowerShell => (r#"^"`\n"#, "`"),
            _ => (r#"^"\\\n"#, r"\"),
        };
        let double = Seq(vec![lit("\""), many(Or(vec![class(inside), Seq(vec![lit(escape), class(r"^\n")])])), lit("\"")]);
        Or(vec![Seq(vec![lit("'"), many(class(r"^'\n")), lit("'")]), double])
    }

    fn escape(&self) -> E {
        Seq(vec![lit(if self.shell == Kind::PowerShell { "`" } else { r"\" }), class(r"^\n")])
    }

    fn piece(&self, not: &str) -> E {
        let dollar = Seq(vec![lit("$"), Or(vec![class(r#"^ \n'"`(){}|&;<>"#), Group])]);
        // "</" is not possible, because small models end a command with "</think>".
        let from = Seq(vec![lit("<"), Or(vec![self.plain("/"), lit("<"), lit("$"), self.quoted(), Group])]);
        let redirect = Or(vec![Seq(vec![lit(">&"), class("0-9")]), lit("&>"), lit(">"), from]);
        Or(vec![self.plain(not), dollar, self.escape(), self.quoted(), Group, redirect])
    }

    fn word(&self) -> E {
        Or(vec![Seq(vec![self.piece(""), self.rest()]), lit("<")])
    }

    fn rest(&self) -> E {
        many(self.piece(""))
    }

    fn words(&self) -> E {
        let short = maybe(Seq(vec![lit(" "), many(Or(vec![lit(" "), lit("< "), self.piece("")]))]));
        Words(Box::new(up_to(MAX_WORDS, Seq(vec![lit(" "), self.word()]))), Box::new(short))
    }

    // A word that is not an option.
    fn value(&self) -> E {
        Seq(vec![self.piece("-"), self.rest()])
    }

    fn options(&self, kind: &Kinds) -> E {
        let number = || Seq(vec![lit("-"), class("0-9"), many(class("0-9."))]);
        match kind {
            Kinds::PowerShell(sets) => {
                let set = |names: &Vec<String>| {
                    let names = Seq(vec![lit("-"), one_of(names.iter().map(String::as_str)), maybe(Seq(vec![lit(":"), self.rest()]))]);
                    up_to(MAX_WORDS, Seq(vec![lit(" "), Or(vec![self.value(), names, number()])]))
                };
                Or(sets.iter().map(set).collect())
            }
            Kinds::Unix { options, single, others } => {
                let letter = |o: &str| !single && o.len() == 2;
                let long: Vec<&str> = options.iter().map(|(o, _)| o.as_str()).filter(|o| !letter(o)).collect();
                let letters = |value: bool| options.iter().filter(|(o, v)| letter(o) && *v == value).map(|(o, _)| escaped(&o[1..])).collect::<String>();
                let (alone, with) = (letters(false), letters(true));
                let mut all = vec![number()];
                if !long.is_empty() {
                    all.push(Seq(vec![one_of(long.into_iter()), maybe(Seq(vec![lit("="), self.rest()]))]));
                }
                if !alone.is_empty() {
                    let last = if with.is_empty() { class(&alone) } else { Or(vec![class(&alone), Seq(vec![class(&with), self.rest()])]) };
                    all.push(Seq(vec![lit("-"), many(class(&alone)), last]));
                } else if !with.is_empty() {
                    all.push(Seq(vec![lit("-"), class(&with), self.rest()]));
                }
                if !others {
                    all.push(self.value());
                }
                let mut end = vec![Seq(vec![lit(" --"), self.words()])];
                if *others {
                    // The first other word is a program with its own options.
                    end.push(Seq(vec![lit(" "), self.value(), self.words()]));
                }
                if *single {
                    end.push(Seq(vec![lit(" -exec"), self.words()]));
                }
                Seq(vec![up_to(MAX_WORDS, Seq(vec![lit(" "), Or(all)])), maybe(Or(end))])
            }
        }
    }

    // Each way to start one program, with at most `most` names together.
    fn statements(&self, names: &BTreeSet<String>, limit: Option<&Options>, most: usize) -> Vec<E> {
        let own = |n: &&str| !limit.is_some_and(|l| l.program[0].eq_ignore_ascii_case(n) || l.also.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(n)));
        let names: Vec<&str> = names.iter().map(String::as_str).filter(own).collect();
        let mut all: Vec<E> = names.chunks(most).map(|n| Seq(vec![one_of(n.iter().copied()), self.words()])).collect();
        if let Some(l) = limit {
            let options = self.options(&l.kind);
            all.push(match &l.program[..] {
                [program, sub, ..] => {
                    let other = Seq(vec![other_than(sub), self.words()]);
                    Seq(vec![lit(&format!("{program} ")), Or(vec![Seq(vec![lit(sub), options]), other])])
                }
                _ => Seq(vec![one_of(l.program.iter().chain(&l.also).map(String::as_str)), options]),
            });
        }
        let start = Or(vec![Seq(vec![lit("."), many(self.plain("/"))]), lit("~"), lit("")]);
        let mut other = vec![Seq(vec![start, lit("/"), self.word()])];
        if self.shell == Kind::PowerShell {
            other.push(Seq(vec![class(".~A-Za-z"), maybe(class(":.")), lit(r"\"), self.word()]));
            other.push(Seq(vec![lit("& "), self.word()]));
            // "(Get-Item a).Length" and "$x = 5"
            other.push(Seq(vec![Or(vec![Group, self.quoted(), Seq(vec![lit("$"), class("A-Za-z_")]), lit("[")]), self.rest()]));
        } else {
            other.push(Group);
        }
        all.push(Seq(vec![Or(other), self.words()]));
        if self.shell == Kind::PowerShell {
            return all;
        }
        let set = || up_to(3, Seq(vec![class("A-Z_"), up_to(30, class("A-Z0-9_")), lit("="), self.rest(), lit(" ")]));
        all.into_iter().map(|e| Seq(vec![set(), e])).collect()
    }

    fn between(&self) -> E {
        let mut all = vec![lit("|"), lit(";")];
        if self.chain {
            all.extend([lit("&&"), lit("||")]);
        }
        Seq(vec![Or(all), lit(" ")])
    }
}

// Every word with these letters, but not this one.
fn other_than(word: &str) -> E {
    let mut all = Vec::new();
    for (i, c) in word.char_indices() {
        let differs = Seq(vec![lit(&word[..i]), Class(format!(r#"^ \n'"`(){{}}|&;<>#${}"#, escaped(&c.to_string()))), many(class(r#"^ \n'"`(){}|&;<>#$"#))]);
        all.push(differs);
        if i > 0 {
            all.push(lit(&word[..i]));
        }
    }
    all.push(Seq(vec![lit(word), class("a-zA-Z0-9-"), many(class("a-zA-Z0-9-"))]));
    Or(all)
}

// Names with the same start share it, so that the engine follows only a few of them at a time.
fn one_of<'a>(names: impl Iterator<Item = &'a str>) -> E {
    let names: BTreeSet<&str> = names.collect();
    tree(&names.into_iter().collect::<Vec<_>>())
}

fn tree(names: &[&str]) -> E {
    let mut all = Vec::new();
    let mut i = 0;
    while i < names.len() {
        let Some(first) = names[i].chars().next() else {
            i += 1;
            continue;
        };
        let end = names[i..].iter().position(|n| !n.starts_with(first)).map_or(names.len(), |n| i + n);
        let group = &names[i..end];
        let last = group[group.len() - 1];
        let same = group[0].char_indices().zip(last.chars()).find(|((_, a), b)| a != b).map_or(group[0].len().min(last.len()), |((at, _), _)| at);
        let rest: Vec<&str> = group.iter().map(|n| &n[same..]).collect();
        all.push(if rest.len() == 1 { lit(group[0]) } else { Seq(vec![lit(&last[..same]), tree(&rest)]) });
        i = end;
    }
    let all = if all.len() == 1 { all.remove(0) } else { Or(all) };
    if names.first().is_some_and(|n| n.is_empty()) { maybe(all) } else { all }
}

// For the inside of [...]. Both formats know \x2D, but not all of the shorter escapes.
fn escaped(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_string() } else { format!("\\x{:02X}", c as u32) }).collect()
}

// llama.cpp counts the copies of a repeated part, so that part becomes a rule in `rules`.
fn grammar(e: &E, rules: &mut Vec<String>) -> String {
    let mut join = |all: &[E], between: &str| all.iter().map(|e| grammar(e, rules)).collect::<Vec<_>>().join(between);
    match e {
        Seq(all) => join(all, " "),
        Or(all) => format!("({})", join(all, " | ")),
        Many(e) => format!("({})*", grammar(e, rules)),
        UpTo(1, e) => format!("({})?", grammar(e, rules)),
        UpTo(n, e) => {
            let rule = grammar(e, rules);
            let at = rules.iter().position(|r| *r == rule).unwrap_or(rules.len());
            if at == rules.len() {
                rules.push(rule);
            }
            format!("r{at}{{0,{n}}}")
        }
        Lit(s) => format!("\"{}\"", s.replace('\\', r"\\").replace('"', "\\\"")),
        Class(c) => format!("[{c}]"),
        Group => "group".into(),
        Words(exact, _) => grammar(exact, rules),
    }
}

fn pattern(e: &E) -> String {
    let join = |all: &[E], between: &str| all.iter().map(pattern).collect::<Vec<_>>().join(between);
    match e {
        Seq(all) => join(all, ""),
        Or(all) => format!("(?:{})", join(all, "|")),
        UpTo(1, e) => format!("(?:{})?", pattern(e)),
        Many(e) | UpTo(_, e) => format!("(?:{})*", pattern(e)),
        Lit(s) => s.chars().flat_map(|c| Some('\\').filter(|_| r"\.+*?()|[]{}^$".contains(c)).into_iter().chain([c])).collect(),
        Class(c) => format!("[{c}]"),
        Words(_, short) => pattern(short),
        // A pattern cannot follow every depth. `check` looks at the brackets again.
        Group => r"(?:\((?:[^()\n]|\([^()\n]*\))*\)|\{(?:[^{}\n]|\{[^{}\n]*\})*\})".into(),
    }
}

fn shape(shell: Kind) -> Shape {
    Shape { shell, chain: shell != Kind::PowerShell || !shells::is_old_powershell() }
}

// For llama.cpp: text, then perhaps one command that starts only programs of this computer.
// The second answer has no text, because a small model thinks aloud there.
pub fn for_answer(shell: Kind, names: &BTreeSet<String>, limit: Option<&Options>, second: bool) -> String {
    let s = shape(shell);
    let root = if second { r#""$ " command | "No command.""# } else { r#"think? line ("\n" line)* ("\n$ " command)?"# };
    let mut out = format!(
        r#"root ::= {root}
command ::= statement (" "? between statement){{0,{MAX_PARTS}}}
think ::= "<think>" ([^<] | "<" [^/])* "</think>" "\n"*
line ::= ([^$\n] [^\n]*)?
group ::= "(" " "? (inner " "?)* ")" | "{{" " "? (inner " "?)* "}}"
"#
    );
    // In brackets, "|" and ";" can stand anywhere.
    let inner = Or(vec![s.piece(""), class("|&;")]);
    let mut rules = Vec::new();
    for (name, e) in [("inner", inner), ("between", s.between()), ("statement", Or(s.statements(names, limit, usize::MAX)))] {
        out += &format!("{name} ::= {}\n", grammar(&e, &mut rules));
    }
    rules.iter().enumerate().for_each(|(i, r)| out += &format!("r{i} ::= {r}\n"));
    out
}

// For gufo, which accepts a pattern of 16,384 bytes: one text for each program.
pub fn for_parts(shell: Kind, names: &BTreeSet<String>, limit: Option<&Options>) -> Value {
    let s = shape(shell);
    let any = |before: &str| {
        let one = |e| json!({"type": "string", "pattern": format!("^{before}{}$", pattern(&e))});
        json!({"anyOf": s.statements(names, limit, MAX_NAMES).into_iter().map(one).collect::<Vec<_>>()})
    };
    let then = json!({"type": "array", "items": any(&pattern(&s.between())), "maxItems": MAX_PARTS});
    json!({"type": "object", "properties": {"command": any(""), "then": then}, "required": ["command", "then"], "additionalProperties": false})
}

// Every program, built-in and alias that the shell can start.
pub fn names(shell: Kind) -> BTreeSet<String> {
    let mut all = programs(shell, &std::env::var_os("PATH").unwrap_or_default());
    if shell == Kind::PowerShell {
        all.extend(shells::powershell_names());
        all.extend(POWERSHELL_KEYWORDS.iter().map(|s| s.to_string()));
    } else {
        all.extend(BUILT_IN.iter().chain(KEYWORDS).map(|s| s.to_string()));
    }
    all.extend(shells::own_names());
    all.retain(|n| !n.is_empty() && n.len() < 64 && !n.starts_with(['-', '_']) && n.chars().all(|c| c.is_ascii_alphanumeric() || "._+-%?[:".contains(c)));
    all
}

fn programs(shell: Kind, path: &std::ffi::OsStr) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for folder in std::env::split_paths(path).collect::<BTreeSet<_>>() {
        for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            all.extend(f.file_name().to_str().filter(|_| can_start(&f.path())).and_then(|n| program_name(n, shell)));
        }
    }
    all
}

#[cfg(unix)]
fn can_start(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn can_start(_: &Path) -> bool {
    true
}

// PowerShell finds "npm.cmd" as npm. Git Bash needs the complete name, but it can start a script without an ending.
fn program_name(file: &str, shell: Kind) -> Option<String> {
    if !cfg!(windows) {
        return Some(file.into());
    }
    let (stem, end) = file.rsplit_once('.').unwrap_or((file, ""));
    match end.to_lowercase().as_str() {
        "exe" | "com" => Some(stem.into()),
        "cmd" | "bat" => Some(if shell == Kind::PowerShell { stem } else { file }.into()),
        "ps1" if shell == Kind::PowerShell => Some(stem.into()),
        "" | "sh" | "py" | "pl" if shell != Kind::PowerShell => Some(file.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> BTreeSet<String> {
        ["git", "du", "ls", "less", "lsof", "sort", "grep", "find", "xargs", "Get-ChildItem", "Get-Process", "Sort-Object", "%", "[", "c++"].map(String::from).into()
    }

    fn allows(shell: Kind, limit: Option<&Options>, command: &[&str]) -> bool {
        let schema = &for_parts(shell, &names(), limit)["properties"];
        command.iter().enumerate().all(|(i, part)| {
            let any = if i == 0 { &schema["command"] } else { &schema["then"]["items"] };
            any["anyOf"].as_array().unwrap().iter().any(|p| regex::Regex::new(p["pattern"].as_str().unwrap()).unwrap().is_match(part))
        })
    }

    // Traces: ASK-CHECK-FORMAT
    #[test]
    fn only_programs_of_this_computer_can_start() {
        for good in ["ls", "less a.txt", "LANG=C ls > a.txt 2>&1", "./run.sh a", "~/bin/x", "/bin/ls", "[ -f a ]", "c++ a.cpp", "sort < a.txt", "sort <a.txt", "grep x <<< $a", "find . -exec grep x {} \\;", "du -sh $(ls -d */)", "ls \"$HOME\""] {
            assert!(allows(Kind::Bash, None, &[good]), "{good}");
        }
        assert!(allows(Kind::Bash, None, &["ls -la", "| sort -k2", "&& du -sh 'a b'", "; ls"]));
        for bad in [&["ls", "| srt"][..], &["ls", "&& del a"], &["ls", "du"], &["| ls"], &["ls | sort"]] {
            assert!(!allows(Kind::Bash, None, bad), "{bad:?}");
        }
        for bad in ["", "l", "lsx", "gti status", "ls a</think>", "ls </think>", "ls $</think>", "ls # all", "ls\nls"] {
            assert!(!allows(Kind::Bash, None, &[bad]), "{bad}");
        }
        for good in ["Get-ChildItem -Recurse -File", "(Get-ChildItem a).Length", "$x = 5", "% { $_.Name | Sort-Object }", ".\\run.ps1 -a", "C:\\x\\y.exe", "& 'C:\\a b\\c.exe' x", "[math]::Round(2.5)"] {
            assert!(allows(Kind::PowerShell, None, &[good]), "{good}");
        }
        for bad in ["Get-NetTcp", "Sort-Objects Id", "Get-ChildItemX"] {
            assert!(!allows(Kind::PowerShell, None, &[bad]), "{bad}");
        }
    }

    // Traces: ASK-CHECK-FORMAT
    #[test]
    fn the_second_answer_has_only_real_options() {
        let unix = |program: &[&str], options: &[(&str, bool)], single, others| Options {
            program: program.iter().map(|p| p.to_string()).collect(),
            also: None,
            kind: Kinds::Unix { options: options.iter().map(|(o, v)| (o.to_string(), *v)).collect(), single, others },
        };
        let du = unix(&["du"], &[("-s", false), ("-h", false), ("-d", true), ("--max-depth", true)], false, false);
        let log = unix(&["git", "log"], &[("--oneline", false), ("-n", true)], false, false);
        let find = unix(&["find"], &[("-name", true), ("-exec", true), ("-d", false)], true, false);
        let xargs = unix(&["xargs"], &[("-0", false), ("-n", true)], false, true);
        for (l, good, bad) in [
            (&du, &["du", "du -sh .", "du -hd1 a b", "du --max-depth=1", "du -- -x", "ls -zz", "sort -zz"][..], &["du -path .", "du -sx", "du --depth 1", "du . -x"][..]),
            (&log, &["git log --oneline -5", "git log -n 5 main", "git status --zz", "git logs", "git lo -x", "git -C a log"], &["git log --onelin3", "git log -x"]),
            (&find, &["find . -name '*.c' -exec grep -l x {} \\;", "find . -d"], &["find . -nam x", "find . -dx"]),
            (&xargs, &["xargs -0 -n 1 grep -zz", "xargs grep"], &["xargs -z grep"]),
        ] {
            good.iter().for_each(|c| assert!(allows(Kind::Bash, Some(l), &[c]), "{c}"));
            bad.iter().for_each(|c| assert!(!allows(Kind::Bash, Some(l), &[c]), "{c}"));
        }
        let sets = [&["Line", "Word"][..], &["Sum", "Average"]].map(|s| s.iter().map(|n| n.to_string()).collect::<Vec<_>>()).into();
        let l = Options { program: vec!["Measure-Object".into()], also: Some("measure".into()), kind: Kinds::PowerShell(sets) };
        for good in ["Measure-Object -Line -Word", "measure Length -Sum", "Measure-Object -Sum -5 a"] {
            assert!(allows(Kind::PowerShell, Some(&l), &[good]), "{good}");
        }
        for bad in ["Measure-Object -Line -Sum", "Measure-Object -Lines", "measure -x"] {
            assert!(!allows(Kind::PowerShell, Some(&l), &[bad]), "{bad}");
        }
    }

    // Traces: ASK-CHECK-FORMAT
    #[test]
    fn the_names_come_from_the_path() {
        let d = tempfile::tempdir().unwrap();
        for f in ["tool.exe", "npm.cmd", "script", "lib.dll", "read me.txt"] {
            std::fs::write(d.path().join(f), "").unwrap();
        }
        let found = |shell| programs(shell, d.path().as_os_str()).into_iter().collect::<Vec<_>>();
        if cfg!(windows) {
            assert_eq!(found(Kind::Bash), ["npm.cmd", "script", "tool"]);
            assert_eq!(found(Kind::PowerShell), ["npm", "tool"]);
        } else {
            assert!(found(Kind::Bash).is_empty());
        }
    }
}
