use crate::config::home;
use crate::{shells, ui};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

const START: &str = "# >>> a >>>";
const NOTE: &str = "# Starts `a` in each new terminal window. `a --startup off` removes these lines.";
const END: &str = "# <<< a <<<";

struct Place {
    shell: &'static str,
    file: PathBuf,
    block: String,
    // Bash reads only this file in a login shell, so a new one must also load .bashrc.
    login: bool,
    // PowerShell ignores startup files on a new Windows until the user allows them.
    blocked: bool,
}

pub fn turn_on() -> Result<()> {
    let exe = std::env::current_exe()?;
    let (mut done, mut failed) = (vec![], false);
    for mut p in places(&exe) {
        if p.blocked && !allow_powershell(&p)? {
            ui::say(&format!("{} does not run startup files on this computer, so `a` does not start with it.", p.shell));
            ui::hint("  To allow your own files: Set-ExecutionPolicy -Scope CurrentUser RemoteSigned");
            continue;
        }
        match write(&p.file, |old| {
            let rest = without(old)?;
            if p.login && rest.trim().is_empty() {
                p.block = p.block.replace(END, &format!("[ -f ~/.bashrc ] && . ~/.bashrc\n{END}"));
            }
            Ok(with(&rest, &p.block))
        }) {
            Ok(_) => done.push(p),
            Err(e) => {
                failed = true;
                ui::say(&format!("{e:#}"));
            }
        }
    }
    let mut names: Vec<&str> = done.iter().map(|p| p.shell).collect();
    names.dedup();
    if names.is_empty() {
        bail!("no startup file was changed");
    }
    ui::say(&format!("`a` starts with each new window of {}.", names.join(" and ")));
    done.iter().for_each(|p| ui::hint(&format!("  {}", p.file.display())));
    if failed {
        bail!("some startup files were not changed");
    }
    Ok(())
}

pub fn turn_off() -> Result<()> {
    let mut changed = false;
    let mut failed = false;
    for p in places(Path::new("a")) {
        match write(&p.file, without) {
            Ok(true) => {
                changed = true;
                ui::hint(&format!("  {}", p.file.display()));
            }
            Ok(false) => {}
            Err(e) => {
                failed = true;
                ui::say(&format!("{e:#}"));
            }
        }
    }
    if failed {
        bail!("some startup files were not changed");
    }
    ui::say(if changed { "`a` does not start by itself now." } else { "`a` did not start by itself." });
    Ok(())
}

pub fn is_on() -> bool {
    places(Path::new("a")).iter().any(|p| std::fs::read(&p.file).is_ok_and(|b| decode(&b).0.contains(START)))
}

fn places(exe: &Path) -> Vec<Place> {
    let mut all = vec![];
    if cfg!(windows) {
        for (shell, program) in [("PowerShell", "powershell.exe"), ("PowerShell 7", "pwsh.exe")] {
            if let Some((file, blocked)) = powershell_file(program) {
                all.push(Place { shell, file, block: powershell_block(exe), login: false, blocked });
            }
        }
    }
    let shell = std::env::var("SHELL").unwrap_or_default();
    let has = |file: &Path, name: &str| file.exists() || shell.ends_with(name);
    let bashrc = home().join(".bashrc");
    let git_bash = cfg!(windows) && Path::new(&shells::git_bash()).exists();
    if git_bash || (cfg!(unix) && has(&bashrc, "/bash")) {
        let name = if cfg!(windows) { "Git Bash" } else { "Bash" };
        let place = |file, login| Place { shell: name, file, block: bash_block(exe), login, blocked: false };
        all.push(place(bashrc, false));
        // These systems open each window as a login shell.
        if cfg!(any(windows, target_os = "macos")) {
            let login = [".bash_profile", ".bash_login", ".profile"].map(|f| home().join(f));
            let first = login.iter().find(|f| f.exists()).unwrap_or(&login[0]);
            all.push(place(first.clone(), true));
        }
    }
    let zshrc = std::env::var_os("ZDOTDIR").map_or_else(home, PathBuf::from).join(".zshrc");
    if cfg!(unix) && has(&zshrc, "/zsh") {
        all.push(Place { shell: "Zsh", file: zshrc, block: zsh_block(exe), login: false, blocked: false });
    }
    all
}

fn powershell_file(program: &str) -> Option<(PathBuf, bool)> {
    let program = which::which(program).ok()?;
    // The policy of this process does not count, because a new window does not have it.
    let ask = "[Console]::OutputEncoding = [Text.Encoding]::UTF8
$PROFILE
(Get-ExecutionPolicy -List | Where-Object { $_.Scope -ne 'Process' -and $_.ExecutionPolicy -ne 'Undefined' } | Select-Object -First 1).ExecutionPolicy";
    let out = shells::in_shell(&program.to_string_lossy(), ask).stdin(std::process::Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).replace('\u{feff}', "");
    let mut lines = text.lines().map(str::trim);
    let file = lines.next().unwrap_or_default().to_string();
    let policy = lines.next().unwrap_or_default();
    // Tests must not change the real file.
    let file = std::env::var_os("A_POWERSHELL_PROFILE").map_or_else(|| file.into(), PathBuf::from);
    if !file.is_absolute() {
        return None;
    }
    Some((file, matches!(policy, "" | "Restricted" | "AllSigned")))
}

fn allow_powershell(p: &Place) -> Result<bool> {
    if !crate::is_terminal() {
        return Ok(false);
    }
    let rows = [
        ui::row("", "No", "`a` does not start with PowerShell"),
        ui::row("", "Yes, allow my own files", "Set-ExecutionPolicy -Scope CurrentUser RemoteSigned"),
    ];
    let title = format!("Windows does not let {} run startup files. Do you want to allow them?", p.shell);
    if ui::choose(&title, &rows, 0)? != Some(1) {
        return Ok(false);
    }
    let program = if p.shell == "PowerShell" { "powershell.exe" } else { "pwsh.exe" };
    let _ = shells::in_shell(program, "Set-ExecutionPolicy -Scope CurrentUser RemoteSigned -Force").output();
    // A company policy can win, so the result decides.
    Ok(powershell_file(program).is_some_and(|(_, blocked)| !blocked))
}

fn bash_block(exe: &Path) -> String {
    let a = shells::Kind::Bash.quote(&exe.to_string_lossy().replace('\\', "/"));
    // `-c` runs one command, and a session would block it.
    format!("{START}\n{NOTE}\ncase $- in *c*) ;; *i*) [ -x {a} ] && {a} --init && exit ;; esac\n{END}\n")
}

fn zsh_block(exe: &Path) -> String {
    let a = shells::Kind::Zsh.quote(&exe.to_string_lossy());
    format!("{START}\n{NOTE}\n[[ -o interactive && -z $ZSH_EXECUTION_STRING && -x {a} ]] && {a} --init && exit\n{END}\n")
}

fn powershell_block(exe: &Path) -> String {
    // PowerShell 5.1 reads a file without a mark as ANSI, so a user name with an accent must not be in it.
    let a = match exe.strip_prefix(home()) {
        Ok(rest) => format!("\"$env:USERPROFILE\\{}\"", rest.to_string_lossy().replace('`', "``").replace('$', "`$")),
        Err(_) => shells::Kind::PowerShell.quote(&exe.to_string_lossy()),
    };
    // With other arguments, PowerShell runs one command, and a session would block it. `exit` does not close it here.
    format!(
        "{START}\n{NOTE}\n\
if ((Test-Path {a}) -and -not ([Environment]::GetCommandLineArgs() | Select-Object -Skip 1 | Where-Object {{ $_ -notmatch '^-(NoLogo|NoExit)$' }})) {{\n\
\x20   & {a} --init\n\
\x20   if ($?) {{ [Environment]::Exit(0) }}\n\
}}\n{END}\n"
    )
}

fn without(text: &str) -> Result<String> {
    let mut left = String::new();
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        match (line.trim_start_matches("ï»¿").trim(), inside) {
            (START, false) => {
                inside = true;
                left += if line.starts_with("ï»¿") { "ï»¿" } else { "" };
            }
            (END, true) => inside = false,
            (_, false) => left += line,
            (_, true) => {}
        }
    }
    if inside {
        bail!("the lines of `a` have no end. Remove them by hand");
    }
    Ok(left)
}

// First, so that the outer shell does not load what the session loads again.
fn with(text: &str, block: &str) -> String {
    let mark = if text.starts_with("ï»¿") { 6 } else { 0 };
    // PowerShell allows `using` only before all other lines.
    let mut at = mark;
    let mut end = mark;
    for line in text[mark..].split_inclusive('\n') {
        end += line.len();
        let l = line.trim().to_lowercase();
        if l.starts_with("using ") {
            at = end;
        } else if !l.is_empty() && !l.starts_with('#') {
            break;
        }
    }
    let new = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let gap = if at > 0 && !text[..at].ends_with('\n') && at > mark { new } else { "" };
    format!("{}{gap}{}{}", &text[..at], block.replace('\n', new), &text[at..])
}

// Every byte becomes one character, so text in an unknown encoding stays the same.
fn decode(b: &[u8]) -> (String, bool) {
    match b.strip_prefix(&[0xff, 0xfe]) {
        Some(b) => (String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()), true),
        None => (b.iter().map(|b| *b as char).collect(), false),
    }
}

fn encode(text: &str, wide: bool) -> Vec<u8> {
    if wide {
        return [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    }
    text.chars().map(|c| c as u8).collect()
}

// True when the file changed. A file that has only our lines goes away with them.
fn write(file: &Path, change: impl FnOnce(&str) -> Result<String>) -> Result<bool> {
    let old = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
    };
    let (text, wide) = decode(&old);
    let new = change(&text).with_context(|| file.display().to_string())?;
    // The path of the program can have other characters, and UTF-16 needs no change for them.
    let new = if wide { new } else { new.chars().flat_map(|c| if (c as u32) < 256 { vec![c] } else { c.to_string().bytes().map(|b| b as char).collect() }).collect() };
    if new == text {
        return Ok(false);
    }
    if new.trim_start_matches("ï»¿").trim().is_empty() {
        std::fs::remove_file(file)?;
        return Ok(true);
    }
    std::fs::create_dir_all(file.parent().context("no folder")?)?;
    std::fs::write(file, encode(&new, wide)).with_context(|| format!("cannot write {}", file.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Traces: ASK-STARTUP
    #[test]
    fn on_and_off_leave_the_other_text_as_it_was() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("new/profile");
        let block = powershell_block(Path::new("/opt/a"));
        let on = || write(&f, |t| Ok(with(&without(t)?, &block))).unwrap();
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain("Set-Alias é ls\r\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let old: [&[u8]; 6] = [b"alias x=y\n", b"no line end", b"\xef\xbb\xbfa\r\nb\r\n", b"caf\xe9\r\n", &wide, b"# c\nusing namespace System\nls\n"];
        for old in old {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, old).unwrap();
            assert!(on() && !on());
            assert_eq!(decode(&std::fs::read(&f).unwrap()).0.matches(START).count(), 1);
            assert!(write(&f, without).unwrap());
            assert_eq!(std::fs::read(&f).unwrap(), old);
        }
        std::fs::remove_file(&f).unwrap();
        assert!(on() && write(&f, without).unwrap() && !f.exists());
    }

    // Traces: ASK-STARTUP
    #[test]
    fn the_lines_go_to_a_legal_place() {
        assert_eq!(with("ls\r\n", "a\nb\n"), "a\r\nb\r\nls\r\n");
        assert_eq!(with("# c\nusing namespace System\nls\n", "a\n"), "# c\nusing namespace System\na\nls\n");
        assert_eq!(with("ï»¿ls", "a\n"), "ï»¿a\nls");
        assert!(without(&format!("{START}\nls\n")).is_err());
    }
}
