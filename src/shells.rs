use crate::console;
use anyhow::Result;
use base64::Engine;
use portable_pty::CommandBuilder;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Bash,
    Zsh,
    PowerShell,
    Other,
}

const BASH_RC: &str = r#"
if [ -n "$MSYSTEM" ]; then
  # The slow half of /etc/profile only sets variables, and the outer shell already has them.
  if [ -n "$ORIGINAL_PATH" ] && [ -d /etc/profile.d ]; then
    for __a_f in /etc/profile.d/*.sh /etc/bash.bashrc; do [ -f "$__a_f" ] && . "$__a_f"; done; unset __a_f
  elif [ -f /etc/profile ]; then . /etc/profile; fi
  if [ -f ~/.bash_profile ]; then . ~/.bash_profile; elif [ -f ~/.bashrc ]; then . ~/.bashrc; fi
else
  [ -f /etc/bash.bashrc ] && . /etc/bash.bashrc
  if [ -f ~/.bashrc ]; then . ~/.bashrc; elif [ -f ~/.bash_profile ]; then . ~/.bash_profile; fi
fi
# Some systems have their own `a`. In a session it is this program.
unalias a 2>/dev/null; unset -f a
__a_done() { local e=$?; printf '\e]133;D;%s\a' "$e"; return $e; }
__a_start() {
  local h; h=$(HISTTIMEFORMAT= history 1)
  h=${h#"${h%%[![:space:]]*}"}; h=${h#* }; h=${h# }
  # So that `a` also knows the aliases and functions of this shell.
  case $h in a|'a '*) compgen -abkA function >| "$A_SESSION/own" ;; esac
  h=${h//%/%25}; h=${h//$'\n'/%0A}
  printf '\e]133;C;%s\a' "$h"
}
# Last, because some tools write a new PS1 before each prompt.
__a_mark() { case $PS1 in *'133;B'*) ;; *) PS1="$PS1"'\[\e]133;B\a\]' ;; esac; }
PROMPT_COMMAND="__a_done${PROMPT_COMMAND:+
$PROMPT_COMMAND}"
if [ ${#PROMPT_COMMAND[@]} -gt 1 ]; then PROMPT_COMMAND+=(__a_mark); else PROMPT_COMMAND+='
__a_mark'; fi
PS0='$(__a_start)'
"#;

const ZSH_ENV: &str = r#"
__a_dir=$ZDOTDIR
ZDOTDIR=${A_ZDOTDIR:-$HOME}
[[ -f $ZDOTDIR/.zshenv ]] && . $ZDOTDIR/.zshenv
A_ZDOTDIR=$ZDOTDIR
ZDOTDIR=$__a_dir
"#;

const ZSH_RC: &str = r#"
ZDOTDIR=$A_ZDOTDIR
unset A_ZDOTDIR
[[ -f $ZDOTDIR/.zshrc ]] && . $ZDOTDIR/.zshrc
[[ $ZDOTDIR == $HOME ]] && unset ZDOTDIR
unalias a 2>/dev/null; unfunction a 2>/dev/null
__a_done() { printf '\e]133;D;%s\a' $? }
__a_start() {
  local h=${1//\%/%25}
  [[ $1 == a || $1 == 'a '* ]] && print -rl -- ${(k)aliases} ${(k)functions} ${(k)builtins} ${(k)reswords} >| $A_SESSION/own
  printf '\e]133;C;%s\a' "${h//$'\n'/%0A}"
}
# Last, because some themes write a new prompt each time.
__a_mark() { [[ $PS1 == *'133;B'* ]] || PS1+=$'%{\e]133;B\a%}' }
precmd_functions=(__a_done $precmd_functions __a_mark)
preexec_functions+=(__a_start)
"#;

const POWERSHELL_RC: &str = r#"
Remove-Item Alias:a, Function:a -Force -ErrorAction SilentlyContinue
$global:__a_e = [string][char]27 + ']133;'
$global:__a_prompt = $function:prompt
$global:__a_read = $function:PSConsoleHostReadLine
function global:prompt {
  $ok = $?; $last = $global:LASTEXITCODE
  $code = if ($ok) { 0 } elseif ($last) { $last } else { 1 }
  $global:__a_e + "D;$code" + [char]7 + (& $global:__a_prompt) + $global:__a_e + 'B' + [char]7
}
function global:PSConsoleHostReadLine {
  # PowerShell has no PSReadLine for a screen reader.
  $line = if ($global:__a_read) { & $global:__a_read } else { $Host.UI.ReadLine() }
  if ("$line" -match '^\s*a(\s|$)') { [IO.File]::WriteAllLines("$env:A_SESSION/own", [string[]](Get-ChildItem Alias:, Function:).Name) }
  [Console]::Write($global:__a_e + 'C;' + [uri]::EscapeDataString("$line") + [char]7)
  $line
}
"#;

impl Kind {
    fn of(program: &str) -> Kind {
        let stem = Path::new(program).file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        match stem.as_str() {
            "bash" => Kind::Bash,
            "zsh" => Kind::Zsh,
            "powershell" | "pwsh" => Kind::PowerShell,
            _ => Kind::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Bash => "bash",
            Kind::Zsh => "zsh",
            Kind::PowerShell => "PowerShell",
            Kind::Other => "not a shell",
        }
    }

    pub fn quote(self, s: &str) -> String {
        match self {
            Kind::PowerShell => format!("'{}'", s.replace('\'', "''")),
            _ => format!("'{}'", s.replace('\'', r"'\''")),
        }
    }
}

// Git can be in another folder, and inside Git Bash the PATH knows where.
pub fn git_bash() -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).filter(|d| d.ends_with("usr/bin")).find_map(|d| {
        let bash = d.parent()?.parent()?.join("bin").join("bash.exe");
        bash.is_file().then(|| bash.to_string_lossy().into_owned())
    });
    let git = || {
        let bash = which::which("git").ok()?.parent()?.parent()?.join("bin").join("bash.exe");
        bash.is_file().then(|| bash.to_string_lossy().into_owned())
    };
    found.or_else(git).unwrap_or(r"C:\Program Files\Git\bin\bash.exe".into())
}

// The shell of this session, or the one that started this program.
fn shell_path() -> String {
    if let Ok(p) = std::env::var("A_SHELL_PATH") {
        return p;
    }
    let parents = console::parents();
    if cfg!(windows) {
        // PowerShell inherits MSYSTEM when it starts from Git Bash, so the parent program decides first.
        let shell = parents.into_iter().map(|p| p.1).find(|p| ["bash.exe", "powershell.exe", "pwsh.exe"].contains(&p.as_str()));
        let in_git_bash = std::env::var_os("MSYSTEM").is_some();
        return match shell {
            Some(p) if p != "bash.exe" => p,
            _ if in_git_bash => git_bash(),
            _ => "powershell.exe".into(),
        };
    }
    // Only the nearest one, because a desktop can start from a login shell that the user does not use.
    let shell = parents.into_iter().next().map(|p| p.1).filter(|p| ["bash", "zsh", "fish"].contains(&p.as_str()));
    let usual = std::env::var("SHELL").unwrap_or("/bin/sh".into());
    match shell {
        Some(name) if Path::new(&usual).file_name().is_none_or(|u| u != name.as_str()) => {
            which::which(&name).map_or(usual, |p| p.to_string_lossy().into_owned())
        }
        _ => usual,
    }
}

pub fn current() -> Kind {
    Kind::of(&shell_path())
}

pub fn one_command(command: &str) -> std::process::Command {
    in_shell(&shell_path(), command)
}

// Version 5.1, which is part of Windows. Version 7 has the name pwsh.
pub fn is_old_powershell() -> bool {
    Path::new(&shell_path()).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("powershell"))
}

// The name for the model. PowerShell 5.1 has no `&&`, and Git Bash has no `del`.
pub fn current_name() -> &'static str {
    match current() {
        Kind::PowerShell if is_old_powershell() => "Windows PowerShell 5.1",
        Kind::Bash if cfg!(windows) => "Git Bash, with Unix commands",
        k => k.name(),
    }
}

// The aliases and functions of this session. The shell writes them when the user types `a`.
pub fn own_names() -> BTreeSet<String> {
    lines_of("own").unwrap_or_default()
}

fn session_file(name: &str) -> Option<PathBuf> {
    std::env::var_os(crate::SESSION).map(|d| Path::new(&d).join(name))
}

fn lines_of(name: &str) -> Option<BTreeSet<String>> {
    let text = std::fs::read_to_string(session_file(name)?).ok()?;
    Some(text.lines().map(str::to_string).collect())
}

// PowerShell needs a second for this list, so the recorder makes it when the session starts.
pub fn powershell_names() -> BTreeSet<String> {
    lines_of("names").unwrap_or_else(|| list_powershell(session_file("names").as_deref()))
}

pub fn list_powershell(file: Option<&Path>) -> BTreeSet<String> {
    let out = ask_powershell("(Get-Command -CommandType Alias,Function,Cmdlet).Name").stdin(Stdio::null()).stderr(Stdio::null()).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    if let Some(f) = file.filter(|_| !text.is_empty()) {
        let new = f.with_extension(std::process::id().to_string());
        let _ = std::fs::write(&new, &text).and_then(|_| std::fs::rename(&new, f));
    }
    text.lines().map(str::to_string).collect()
}

pub fn ask_powershell(command: &str) -> std::process::Command {
    let path = Some(shell_path()).filter(|p| Kind::of(p) == Kind::PowerShell);
    in_shell(path.as_deref().unwrap_or(if cfg!(windows) { "powershell.exe" } else { "pwsh" }), command)
}

pub fn in_shell(path: &str, command: &str) -> std::process::Command {
    let mut c = std::process::Command::new(path);
    if Kind::of(path) == Kind::PowerShell {
        // Encoded, because PowerShell 5.1 damages double quotes in arguments.
        let text = format!(
            "$ProgressPreference = 'SilentlyContinue'\n{command}\nif (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }}"
        );
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let text = base64::engine::general_purpose::STANDARD.encode(bytes);
        c.args(["-NoProfile", "-NonInteractive", "-OutputFormat", "Text", "-EncodedCommand", &text]);
    } else {
        c.args(["-c", command]);
    }
    c
}

pub fn command(program: &[String], dir: &Path) -> Result<(Kind, CommandBuilder)> {
    let default = shell_path();
    let name = program.first().map_or(default.as_str(), String::as_str);
    let kind = Kind::of(name);
    let mut cmd = CommandBuilder::new(name);
    match kind {
        Kind::Bash => {
            let rc = dir.join("rc.sh");
            std::fs::write(&rc, BASH_RC)?;
            cmd.arg("--rcfile");
            cmd.arg(rc.to_string_lossy().replace('\\', "/"));
            cmd.arg("-i");
        }
        Kind::Zsh => {
            std::fs::write(dir.join(".zshenv"), ZSH_ENV)?;
            std::fs::write(dir.join(".zshrc"), ZSH_RC)?;
            cmd.env("A_ZDOTDIR", std::env::var_os("ZDOTDIR").or(std::env::var_os("HOME")).unwrap_or_default());
            cmd.env("ZDOTDIR", dir);
            cmd.arg("-i");
        }
        Kind::PowerShell => {
            let rc = dir.join("rc.ps1");
            std::fs::write(&rc, POWERSHELL_RC)?;
            cmd.args(["-NoLogo", "-NoExit", "-Command"]);
            // Reads the file as text, so the script execution policy does not apply.
            cmd.arg(format!("Invoke-Expression ([IO.File]::ReadAllText('{}'))", rc.display()));
        }
        Kind::Other => {}
    }
    cmd.args(program.iter().skip(1));
    cmd.cwd(std::env::current_dir()?);
    let mut path = std::env::current_exe()?.parent().unwrap().as_os_str().to_owned();
    path.push(if cfg!(windows) { ";" } else { ":" });
    path.push(std::env::var_os("PATH").unwrap_or_default());
    cmd.env("PATH", path);
    if kind != Kind::Other {
        cmd.env("A_SHELL_PATH", name);
    }
    Ok((kind, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Traces: ASK-UNIX
    #[test]
    fn a_prompt_that_is_new_each_time_keeps_its_mark() {
        let bash = if cfg!(windows) { r"C:\Program Files\Git\bin\bash.exe" } else { "bash" };
        let marks = BASH_RC.find("__a_done").unwrap();
        for old in ["PROMPT_COMMAND='PS1=new;'", "PROMPT_COMMAND=('PS1=new' 'true')", "PS1=new"] {
            let script = format!("{old}\n{}\nfor i in 1 2; do for c in \"${{PROMPT_COMMAND[@]}}\"; do eval \"$c\"; done; done; printf %s \"$PS1\"", &BASH_RC[marks..]);
            let out = std::process::Command::new(bash).args(["-c", &script]).output().unwrap();
            let out = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.ends_with(r"new\[\e]133;B\a\]"), "{old}: {out}");
        }
    }
}
