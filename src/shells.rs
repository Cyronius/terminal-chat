use anyhow::Result;
use base64::Engine;
use portable_pty::CommandBuilder;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Bash,
    Zsh,
    PowerShell,
    Other,
}

const BASH_RC: &str = r#"
if [ -n "$MSYSTEM" ]; then
  [ -f /etc/profile ] && . /etc/profile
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
  $line = & $global:__a_read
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

// The shell of this session, or the usual one when there is no session.
fn shell_path() -> String {
    if let Ok(p) = std::env::var("A_SHELL_PATH") {
        return p;
    }
    let git_bash = std::env::var_os("MSYSTEM").is_some();
    match (cfg!(windows), git_bash) {
        (true, true) => r"C:\Program Files\Git\bin\bash.exe".into(),
        (true, false) => "powershell.exe".into(),
        _ => std::env::var("SHELL").unwrap_or("/bin/sh".into()),
    }
}

pub fn current() -> Kind {
    Kind::of(&shell_path())
}

pub fn one_command(command: &str) -> std::process::Command {
    let path = shell_path();
    let mut c = std::process::Command::new(&path);
    if Kind::of(&path) == Kind::PowerShell {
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
