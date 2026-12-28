use crate::limit::{Options, Kinds};
use crate::permit;
use crate::shells::{self, Kind};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_HELP: usize = 3000;

// These only print their help for `--help`. Other programs are never started.
const HELPFUL: &[&str] = &[
    "awk", "base64", "basename", "cat", "cksum", "comm", "cp", "curl", "cut", "date", "dd", "df", "diff", "dirname", "du", "env", "find", "fold", "gawk", "grep", "gzip", "head",
    "id", "join", "less", "ln", "ls", "md5sum", "mkdir", "mktemp", "mv", "nl", "od", "paste", "patch", "ps", "readlink", "realpath", "rg", "rm", "rmdir", "sed", "seq", "sha1sum",
    "sha256sum", "shuf", "sort", "split", "stat", "tac", "tail", "tar", "tee", "touch", "tr", "uniq", "unzip", "wc", "which", "xargs", "xxd",
];

// Kinds after "-" can be a value here, or the help text does not list all options.
const NOT_CHECKED: &[&str] = &[
    "chmod", "test", "expr", "kill", "pkill", "killall", "ffmpeg", "ffprobe", "openssl", "java", "gcc", "g++", "cc", "clang", "ld",
];

// Everything after the first name belongs to another program.
const STARTS_OTHERS: &[&str] = &[
    "python", "python3", "py", "node", "perl", "ruby", "php", "ssh", "bash", "sh", "zsh", "npx", "uvx", "docker", "podman", "kubectl", "xargs", "env", "nohup", "time", "timeout", "nice",
    "setsid", "watch", "parallel", "strace",
];

#[derive(Debug, PartialEq)]
pub struct Wrong {
    pub what: String,
    // The real options or similar names, for the model.
    pub real: String,
    // For the format of the second answer.
    pub limit: Option<Options>,
}

#[derive(Debug, PartialEq)]
enum Cmdlet {
    Unknown(String),
    // The full name and the parameters.
    Known(String, Vec<Parameter>),
    Other,
}

#[derive(Debug, Default, PartialEq)]
struct Parameter {
    // The name and its aliases.
    names: Vec<String>,
    // Depends on the folder.
    dynamic: bool,
    // Only parameters of the same set go together. Empty means that it is in all sets.
    sets: Vec<String>,
}

// The first problem in the command. None also when nothing is known about a program.
pub fn command(command: &str, shell: Kind) -> Option<Wrong> {
    let parsed = permit::parse(command, shell);
    let wrong = |what: &str, real: &str| Some(Wrong { what: what.into(), real: real.into(), limit: None });
    // A small model can join two commands, with the next "$ " still between them.
    if !parsed.is_whole() || command.contains(" $ ") || command.contains("think>") {
        return wrong("the last line is not one complete command", "");
    }
    if parsed.has_chain() && shells::is_old_powershell() {
        return wrong("PowerShell 5.1 does not know && and ||", "a semicolon between two commands");
    }
    let parts: Vec<(&str, Vec<&str>)> = parsed.parts().filter_map(|p| Some((p.first()?.as_deref()?, p[1..].iter().flatten().map(String::as_str).collect()))).collect();
    // A word in quotes, such as '-5 degrees', is text in PowerShell and often in other shells.
    let quoted = |w: &str| command.contains(&format!("'{w}")) || command.contains(&format!("\"{w}"));
    let is_option = |w: &&str| w.starts_with('-') && w.len() > 1 && !w[1..].starts_with(|c: char| c.is_ascii_digit()) && !quoted(w);
    let known = if shell == Kind::PowerShell { cmdlets(&parts) } else { BTreeMap::new() };
    let own = shells::own_names();
    for (name, args) in parts {
        if name.contains(['/', '\\', '&']) {
            continue;
        }
        let wrong = match known.get(&name.to_lowercase()) {
            Some(Cmdlet::Unknown(near)) if !own.contains(name) => Some(Wrong { what: format!("there is no command {name} in PowerShell here"), real: near.clone(), limit: None }),
            Some(Cmdlet::Known(full, params)) => {
                let used: Vec<&str> = args.iter().filter(|a| is_option(a)).copied().collect();
                parameters(name, full, params, &used)
            }
            Some(Cmdlet::Unknown(_)) => None,
            _ => native(name, &args, shell, &own, &is_option),
        };
        if wrong.is_some() {
            return wrong;
        }
    }
    None
}

fn native(name: &str, args: &[&str], shell: Kind, own: &BTreeSet<String>, is_option: &dyn Fn(&&str) -> bool) -> Option<Wrong> {
    if own.contains(name) || (shell != Kind::PowerShell && crate::suggest::BUILT_IN.contains(&name)) {
        return None;
    }
    let Ok(path) = which::which(name) else {
        // PowerShell was asked before, and it knows more than the PATH.
        let what = format!("there is no program {name} here, and the shell is {}", shell.name());
        return (shell != Kind::PowerShell).then(|| Wrong { what, real: String::new(), limit: None });
    };
    if name == "sudo" {
        let (inner, rest) = args.split_first().filter(|(i, _)| !i.starts_with('-'))?;
        return native(inner, rest, shell, own, is_option);
    }
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if NOT_CHECKED.contains(&name) {
        return None;
    }
    let mut page = vec![name];
    let mut args = args;
    if permit::WITH_SUBCOMMANDS.contains(&name) {
        let names = args.iter().take_while(|a| !a.starts_with('-')).take(2).count();
        page.extend(&args[..names.max(1).min(args.len())]);
        if names == 0 {
            return None;
        }
        args = &args[1..];
    }
    let end = args.iter().position(|a| *a == "--" || (name == "find" && ["-exec", "-execdir", "-ok", "-okdir"].contains(a)));
    let end = end.or_else(|| args.iter().position(|a| STARTS_OTHERS.contains(&name) && !a.starts_with('-'))).unwrap_or(args.len());
    let used: Vec<&&str> = args[..end].iter().filter(|a| is_option(a)).collect();
    if used.is_empty() {
        return None;
    }
    let help = Help::new(&help_text(&page, &path)?);
    let bad = used.into_iter().find(|a| !help.has(a, name == "find"))?;
    page.truncate(2);
    let kind = Kinds::Unix { options: help.options.into_iter().collect(), single: name == "find", others: STARTS_OTHERS.contains(&name) };
    let limit = Options { program: page.iter().map(|p| p.to_string()).collect(), also: None, kind };
    Some(Wrong { what: format!("{} has no option {bad}", page.join(" ")), real: help.lines, limit: Some(limit) })
}

fn parameters(name: &str, full: &str, params: &[Parameter], used: &[&str]) -> Option<Wrong> {
    let mut sets: Vec<Vec<String>> = Vec::new();
    for set in params.iter().flat_map(|p| &p.sets).collect::<BTreeSet<_>>() {
        sets.push(params.iter().filter(|p| p.sets.is_empty() || p.sets.contains(set)).flat_map(|p| p.names.clone()).collect());
    }
    if sets.is_empty() {
        sets.push(params.iter().flat_map(|p| p.names.clone()).collect());
    }
    let limit = Some(Options { program: vec![full.into()], also: Some(name.into()), kind: Kinds::PowerShell(sets) });
    let groups: Vec<String> = params.iter().flat_map(|p| &p.sets).collect::<BTreeSet<_>>().into_iter()
        .map(|set| params.iter().filter(|p| p.sets.contains(set)).map(|p| format!("-{}", p.names[0])).collect::<Vec<_>>().join(" "))
        .collect();
    let mut found = Vec::new();
    for a in used {
        let Some(p) = parameter(params, a) else {
            let name = if full.eq_ignore_ascii_case(name) { format!("{name} has") } else { format!("{name} is {full} here, and has") };
            return Some(Wrong { what: format!("{name} no option {a}"), real: params.iter().map(|p| format!("-{}", p.names[0])).collect::<Vec<_>>().join(" "), limit });
        };
        found.push(p);
    }
    let mut sets = found.iter().map(|p| &p.sets).filter(|s| !s.is_empty());
    let first = sets.next()?;
    let together = first.iter().any(|s| sets.clone().all(|other| other.contains(s)));
    (!together).then(|| Wrong { what: format!("{full} does not accept these options together: {}", used.join(" ")), real: format!("Options that go together, one group on each line:\n{}", groups.join("\n")), limit })
}

// PowerShell accepts the start of a name, if only one parameter has it. It looks at the fixed parameters first.
fn parameter<'a>(params: &'a [Parameter], arg: &str) -> Option<&'a Parameter> {
    let arg = arg[1..].split(':').next().unwrap_or_default().to_lowercase();
    if let Some(p) = params.iter().find(|p| p.names.iter().any(|n| n.to_lowercase() == arg)) {
        return Some(p);
    }
    for dynamic in [false, true] {
        let starts: Vec<&Parameter> = params.iter().filter(|p| p.dynamic == dynamic && p.names.iter().any(|n| n.to_lowercase().starts_with(&arg))).collect();
        if !starts.is_empty() {
            return Some(starts[0]).filter(|_| starts.len() == 1);
        }
    }
    None
}

// Asks PowerShell about the names. Get-Command does not run them.
fn cmdlets(parts: &[(&str, Vec<&str>)]) -> BTreeMap<String, Cmdlet> {
    let mut names: Vec<String> = parts.iter().map(|(n, _)| n.to_lowercase()).collect();
    names.retain(|n| !permit::WITH_SUBCOMMANDS.contains(&n.as_str()) && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)));
    names.sort();
    names.dedup();
    if names.is_empty() {
        return BTreeMap::new();
    }
    let list: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    let script = format!(
        r#"$ErrorActionPreference='SilentlyContinue'
foreach ($n in {}) {{
  $c = Get-Command -Name $n | Select-Object -First 1
  if ($c.CommandType -eq 'Alias') {{ $c = Get-Command -Name $c.Definition | Select-Object -First 1 }}
  if (-not $c) {{ "$n`t?`t" + ((Get-Command -Name "$n*" | Select-Object -First 20 | ForEach-Object Name) -join ' ') }}
  elseif ($c.Parameters -and ($c.CommandType -eq 'Cmdlet' -or $c.CmdletBinding)) {{ "$n`t+$($c.Name)`t" + (($c.Parameters.Values | ForEach-Object {{ (@($_.Name) + $_.Aliases + $(if ($_.IsDynamic) {{ '~' }}) + @($_.ParameterSets.Keys | Where-Object {{ $_ -ne '__AllParameterSets' }} | ForEach-Object {{ '@' + ($_ -replace '[\s,]') }})) -join ',' }}) -join ' ') }}
  else {{ "$n`t-`t" }}
}}"#,
        list.join(",")
    );
    read_cmdlets(&run(shells::ask_powershell(&script), 8).unwrap_or_default())
}

fn read_cmdlets(out: &str) -> BTreeMap<String, Cmdlet> {
    let mut all = BTreeMap::new();
    for line in out.lines() {
        let [name, kind, rest] = line.trim_end().splitn(3, '\t').chain(["", ""]).take(3).collect::<Vec<_>>()[..] else { continue };
        let what = match kind {
            "?" => Cmdlet::Unknown(rest.into()),
            k if k.starts_with('+') => Cmdlet::Known(k[1..].into(), rest.split(' ').map(read_parameter).filter(|p| !p.names.is_empty()).collect()),
            "-" => Cmdlet::Other,
            _ => continue,
        };
        all.insert(name.to_string(), what);
    }
    all
}

// "Recurse,s,~,@Items": a name, an alias, dynamic, and a set.
fn read_parameter(text: &str) -> Parameter {
    let mut p = Parameter::default();
    for w in text.split(',').filter(|w| !w.is_empty()) {
        match w.strip_prefix('@') {
            Some(set) => p.sets.push(set.into()),
            None if w == "~" => p.dynamic = true,
            None => p.names.push(w.into()),
        }
    }
    p
}

fn help_text(page: &[&str], program: &Path) -> Option<String> {
    if !page.iter().skip(1).all(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))) {
        return help_text(&page[..page.len() - 1], program);
    }
    if cfg!(windows) {
        if page[0] == "git" {
            let file = format!("mingw64/share/doc/git-doc/git-{}.html", page.get(1)?);
            let html = program.ancestors().find_map(|d| std::fs::read_to_string(d.join(&file)).ok())?;
            return Some(without_tags(&html));
        }
    } else {
        for n in (1..=page.len()).rev().filter(|n| page.len() == 1 || *n > 1) {
            let mut man = Command::new("man");
            man.args(["-P", "cat", &page[..n].join("-")]).env("MANWIDTH", "1000").env("LC_ALL", "C");
            if let Some(t) = run(man, 5).filter(|t| t.len() > 200) {
                return Some(plain(&t));
            }
        }
    }
    let name = page[0];
    // Another program can have the same name, such as find.exe of Windows.
    let folder = program.parent()?.to_string_lossy().replace('\\', "/").to_lowercase();
    // On Arch Linux, /usr/sbin is the same folder as /usr/bin.
    let real = folder.ends_with("/usr/bin") || ["/bin", "/sbin", "/usr/sbin"].contains(&&*folder) || (cfg!(windows) && folder.ends_with("/mingw64/bin")) || ["curl", "rg"].contains(&name);
    if page.len() > 1 || !HELPFUL.contains(&name) || !real {
        return None;
    }
    let mut c = Command::new(program);
    c.arg("--help").args((name == "curl").then_some("all")).current_dir(std::env::temp_dir());
    run(c, 5).map(|t| plain(&t))
}

fn run(mut c: Command, seconds: u64) -> Option<String> {
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        let _ = tx.send(b);
    });
    let began = Instant::now();
    let got = rx.recv_timeout(Duration::from_secs(seconds)).ok();
    while got.is_some() && began.elapsed() < Duration::from_secs(seconds) {
        if child.try_wait().ok()?.is_some() {
            return got.map(|b| String::from_utf8_lossy(&b).into_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn without_tags(html: &str) -> String {
    let mut out = String::new();
    for (i, piece) in html.split('<').enumerate() {
        out.push_str(if i == 0 { piece } else { piece.split_once('>').map_or("", |x| x.1) });
    }
    [("&lt;", "<"), ("&gt;", ">"), ("&#8230;", "..."), ("&#8217;", "'"), ("&nbsp;", " "), ("&amp;", "&")].iter().fold(out, |t, (a, b)| t.replace(a, b))
}

// A man page can print each bold letter two times, with a backspace between them.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut color = false;
    for c in text.chars() {
        match c {
            '\u{1b}' => color = true,
            _ if color => color = c != 'm',
            '\u{8}' => drop(out.pop()),
            '\u{2010}' | '\u{2011}' | '\u{2212}' => out.push('-'),
            _ => out.push(c),
        }
    }
    out
}

struct Help {
    // Each option, and if a value can follow it.
    options: BTreeMap<String, bool>,
    // The lines that define an option.
    lines: String,
}

impl Help {
    fn new(text: &str) -> Help {
        let mut h = Help { options: BTreeMap::new(), lines: String::new() };
        for line in text.lines() {
            let line = line.trim().replace("--[no-]", "--");
            if line.starts_with('-') && h.lines.len() < MAX_HELP {
                h.lines.extend(line.chars().take(120));
                h.lines.push('\n');
            }
            h.read(&line);
        }
        h
    }

    fn read(&mut self, line: &str) {
        let mut same: Vec<String> = Vec::new();
        let mut before = ' ';
        let mut rest = line;
        while let Some(c) = rest.chars().next() {
            let start = c == '-' && !before.is_alphanumeric() && before != '-';
            before = c;
            if !start {
                rest = &rest[c.len_utf8()..];
                continue;
            }
            let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && !"-_?@".contains(c)).unwrap_or(rest.len());
            let name = rest[..end].to_string();
            rest = &rest[end..];
            before = name.chars().last().unwrap_or(' ');
            if name.trim_matches('-').is_empty() {
                continue;
            }
            same.push(name);
            // "-k, --key=NAME": the value belongs to both names.
            if rest.starts_with([',', '|']) && rest[1..].trim_start().starts_with('-') {
                continue;
            }
            let value = rest.starts_with(['=', '[', '<']) || (rest.starts_with(' ') && rest[1..].starts_with(|c: char| !c.is_whitespace()));
            for n in same.drain(..) {
                *self.options.entry(n).or_default() |= value;
            }
        }
    }

    fn has(&self, arg: &str, only_words: bool) -> bool {
        let name = arg.split('=').next().unwrap_or(arg);
        // With so few options, the text is not a real list.
        if self.options.len() < 3 || self.options.contains_key(name) || ["--help", "--version", "-h"].contains(&name) {
            return true;
        }
        if let Some(long) = name.strip_prefix("--") {
            // GNU programs and git accept the start of a long option.
            let starts = |n: &str| self.options.keys().any(|o| o.strip_prefix("--").is_some_and(|o| o.starts_with(n)));
            return starts(long) || long.strip_prefix("no-").is_some_and(starts);
        }
        // "-la" is "-l -a", and "-ofile" is "-o file".
        let mut letters = arg[1..].chars().map(|c| self.options.get(&format!("-{c}")));
        !only_words && letters.try_fold(false, |done, l| if done { Some(true) } else { l.copied() }).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DU: &str = "Usage: du [OPTION]... [FILE]...\n  -0, --null            end each output line with NUL\n  -a, --all             write counts for all files\n  -B, --block-size=SIZE  scale sizes by SIZE; e.g.,\n  -d, --max-depth=N     print the total\n  -h, --human-readable  print sizes\n  -s, --summarize       display only a total\n";

    // Traces: ASK-CHECK
    #[test]
    fn options_come_from_the_help_text() {
        let du = Help::new(DU);
        for good in ["-a", "-sh", "-hd1", "-d", "--max-depth=1", "--max", "-BM", "--null", "--help", "--no-all"] {
            assert!(du.has(good, false), "{good}");
        }
        for bad in ["-path", "-sx", "--depth", "-x", "--sort=size"] {
            assert!(!du.has(bad, false), "{bad}");
        }
        assert!(du.lines.starts_with("-0, --null") && du.lines.lines().count() == 6);
        let find = Help::new("  -name PATTERN -newer FILE\n  -delete -print0 -d  -type [bcd]");
        assert!(find.has("-delete", true) && find.has("-type", true) && !find.has("-deletes", true) && !find.has("-dx", true));
        assert!(Help::new("no list, only -x").has("--anything", false));
    }

    // Traces: ASK-CHECK
    #[test]
    fn man_and_html_become_plain_text() {
        assert_eq!(plain("\u{1b}[1m-\u{8}-a\u{8}a\u{1b}[0m, \u{2010}b"), "-a, -b");
        assert_eq!(without_tags("<dt><code>--[no-]max</code>=<em>&lt;n&gt;</em></dt>"), "--[no-]max=<n>");
        let git = Help::new(&without_tags("<dt>--<code>oneline</code>\n<dt><code>-n</code> <em>&lt;number&gt;</em>\n<dt>--[no-]merged, -q"));
        assert!(git.has("--oneline", false) && git.has("-n5", false) && git.has("--no-merged", false) && !git.has("--onelin3", false));
    }

    // Traces: ASK-CHECK
    #[test]
    fn powershell_names_can_be_short() {
        let all = read_cmdlets("get-x\t+Get-X\tRecurse,s Filter Force ReadOnly,~ Hidden,~ Verbose,vb Line,@Text Word,@Text Sum,@Number\r\nget-nettcp\t?\tGet-NetTCPConnection\r\ngit\t-\t\r\nnoise\r\n");
        let Cmdlet::Known(_, p) = &all["get-x"] else { panic!() };
        assert!(["-Recurse", "-r", "-hid", "-S", "-force", "-Force:$false"].iter().all(|a| parameter(p, a).is_some()));
        assert!(["-F", "-la", "-Recursive"].iter().all(|a| parameter(p, a).is_none()));
        assert!(parameters("get-x", "Get-X", p, &["-Line", "-w", "-Force"]).is_none() && parameters("get-x", "Get-X", p, &["-Line", "-Sum"]).is_some());
        let chain = |c: &str| permit::parse(c, Kind::PowerShell).has_chain();
        assert!(chain("mkdir out && dir") && chain("dir || dir") && !chain("dir; dir") && !chain("echo 'a && b'"));
        assert_eq!(all["get-nettcp"], Cmdlet::Unknown("Get-NetTCPConnection".into()));
        assert_eq!((&all["git"], all.len()), (&Cmdlet::Other, 3));
    }

    // Traces: ASK-CHECK
    #[test]
    fn real_programs_of_this_computer() {
        if which::which("du").is_err() || which::which("git").is_err() {
            return;
        }
        let what = |c: &str| command(c, Kind::Bash).map(|w| w.what);
        assert_eq!(what("du -path .").as_deref(), Some("du has no option -path"));
        assert_eq!(what("ls | sudo-x -a").as_deref(), Some("there is no program sudo-x here, and the shell is bash"));
        // Some installations of git have no help files.
        if help_text(&["git", "log"], &which::which("git").unwrap()).is_some() {
            assert_eq!(what("git log --onelin3").as_deref(), Some("git log has no option --onelin3"));
        }
        for bad in ["echo 'open", "if true; then", "ls && $ git log", "git log # the log</think>$ ls", "du -sh /x/*   (or use 'du -h')"] {
            assert_eq!(what(bad).as_deref(), Some("the last line is not one complete command"), "{bad}");
        }
        for good in [
            "git log --oneline -5", "git reset --soft HEAD~1", "du -h --max-depth=1 . | sort -hr | head -n 5", "du -sh -- *", "find . -name '*.tmp' -type f -delete",
            "find . -name '*.py' -print0 | xargs -0 wc -l", "grep -rn --include='*.rs' '-x' .", "ls -lahS", "cd x && echo -q", "chmod -x a", "python -c 1 --zzz", "tar -xzf a.tgz -C out",
            "git commit --amend --no-edit", "git stash push -m x", "git checkout -b new", "git push -u origin main", "find . -type f -exec grep -l foo {} +", "sort -t, -k2n a", "sed -i.bak s/a/b/ x",
            "git branch -vv", "git diff --stat", "git clean -fd", "git -C x log --zzz", "head -c 100 a", "ps -ef", "wc -l < a", "ln -s a b", "awk -F: '{print $1}' a", "cut -d, -f1 a", "date -d '-1 day'",
        ] {
            assert_eq!(what(good), None, "{good}");
        }
    }

    // Traces: ASK-CHECK
    #[cfg(windows)]
    #[test]
    fn real_powershell_of_this_computer() {
        let all = |c: &str| command(c, Kind::PowerShell);
        let wrong = all("Get-NetTcp -LocalPort 3000").unwrap();
        assert!(wrong.what.contains("Get-NetTcp") && wrong.real.contains("Get-NetTCPConnection"));
        assert_eq!(all("ls -la").unwrap().what, "ls is Get-ChildItem here, and has no option -la");
        assert!(all("dir | Measure-Object -Line -Sum").unwrap().real.lines().any(|l| l.contains("-Line -Word") && !l.contains("-Sum")));
        assert_eq!(all("dir | Measure-Object -Line -Sum").unwrap().what, "Measure-Object does not accept these options together: -Line -Sum");
        let good = [
            "Get-Content a | Measure-Object -Line -Word", "Get-ChildItem -LiteralPath a -Recurse", "Stop-Process -Name a -Force -PassThru", "Select-String -Path *.js -Pattern x -SimpleMatch",
            "Get-ChildItem -Recurse -File | Sort-Object Length -Descending | Select-Object -First 5", "Get-Process -Id (Get-NetTCPConnection -LocalPort 3000).OwningProcess",
            "Expand-Archive -Path a.zip -DestinationPath out", "Stop-Process -Id 4120 -Force", "Write-Output '-la'", "gci -r | ? { $_.Length -gt 5 } | % Name", "netstat -ano", "git log --oneline -5",
        ];
        assert_eq!(all(&good.join("; ")), None);
    }
}
