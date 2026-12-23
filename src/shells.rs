use anyhow::Result;
use base64::Engine;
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

    pub fn name(self) -> &'static str {
        match self {
            Kind::Bash => "bash",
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
