use anyhow::Result;
use portable_pty::CommandBuilder;
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Bash,
    PowerShell,
    Other,
}

const BASH_RC: &str = r#"
[ -f /etc/profile ] && . /etc/profile
if [ -f ~/.bash_profile ]; then . ~/.bash_profile; elif [ -f ~/.bashrc ]; then . ~/.bashrc; fi
__a_done() { local e=$?; printf '\e]133;D;%s\a' "$e"; return $e; }
__a_start() {
  local h; h=$(HISTTIMEFORMAT= history 1)
  h=${h#"${h%%[![:space:]]*}"}; h=${h#* }; h=${h# }
  h=${h//%/%25}; h=${h//$'\n'/%0A}
  printf '\e]133;C;%s\a' "$h"
}
PROMPT_COMMAND="__a_done${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
PS1="$PS1"'\[\e]133;B\a\]'
PS0='$(__a_start)'
"#;

const POWERSHELL_RC: &str = r#"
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
            "powershell" | "pwsh" => Kind::PowerShell,
            _ => Kind::Other,
        }
    }

    pub fn quote(self, s: &str) -> String {
        match self {
            Kind::PowerShell => format!("'{}'", s.replace('\'', "''")),
            _ => format!("'{}'", s.replace('\'', r"'\''")),
        }
    }
}

pub fn command(program: &[String], dir: &Path) -> Result<(Kind, CommandBuilder)> {
    let default = if std::env::var_os("MSYSTEM").is_some() {
        r"C:\Program Files\Git\bin\bash.exe"
    } else {
        "powershell.exe"
    };
    let name = program.first().map_or(default, String::as_str);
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
    Ok((kind, cmd))
}
