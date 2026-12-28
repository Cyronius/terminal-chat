# Installs, updates while `a` runs, and uninstalls. Only for a test computer: it changes the user's PATH. 2026-12-27
$ErrorActionPreference = 'Stop'
$setup = (Get-Item "$PSScriptRoot\a-setup-*.exe").FullName
$app = "$env:LOCALAPPDATA\Programs\a"
if (Test-Path $app) { throw "a is already installed in $app" }
function Need($what, $ok) { if ($ok) { "ok   $what" } else { throw "FAIL $what" } }
function Run($file) {
    $p = Start-Process $file '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
    Need "$(Split-Path $file -Leaf) ends without an error" ($p.ExitCode -eq 0)
}
function UserPath { (Get-Item HKCU:\Environment).GetValue('Path', '', 'DoNotExpandEnvironmentNames') }

$before = UserPath
Run $setup
Need 'the program starts' ((& "$app\a.exe" --version) -match '^a \d')
Need 'PATH has the folder once' (@((UserPath) -split ';' -eq $app).Count -eq 1)
$entry = "$env:LOCALAPPDATA\Microsoft\Windows Terminal\Fragments\a\terminal.json"
$own = (Get-Content -Raw $entry | ConvertFrom-Json).profiles[0]
$line = [Environment]::ExpandEnvironmentVariables($own.commandline)
Need 'Windows Terminal gets an entry that starts the program' ($own.name -eq 'a' -and $line -eq "`"$app\a.exe`" --init powershell.exe")
Need 'the entry has its icon' (Test-Path ([Environment]::ExpandEnvironmentVariables($own.icon)))
$menus = 'Directory\shell\a', 'Directory\Background\shell\a', 'Drive\shell\a' | ForEach-Object { "HKCU:\Software\Classes\$_" }
foreach ($m in $menus) { Need "the folder menu has the program: $m" ((Get-Item "$m\command").GetValue('') -eq "`"$app\a.exe`" --here `"%V\.`"") }

# A program that waits, so that the file is in use.
$busy = Start-Process "$app\a.exe" '--init cmd.exe' -PassThru
Start-Sleep 3
Need 'a session runs' (-not $busy.HasExited)
Run $setup
Need 'the session still runs after the update' (-not $busy.HasExited)
Need 'the old file has a new name' (Test-Path "$app\a.old-1.exe")
Need 'the new program starts' ((& "$app\a.exe" --version) -match '^a \d')
Need 'PATH still has the folder once' (@((UserPath) -split ';' -eq $app).Count -eq 1)
Stop-Process $busy.Id
Start-Sleep 2
Run $setup
Need 'the next update deletes the old file' (-not (Test-Path "$app\a.old-1.exe"))

$busy = Start-Process "$app\a.exe" '--init cmd.exe' -PassThru
Start-Sleep 3
Run "$app\unins000.exe"
# The uninstaller continues in a copy of itself.
for ($i = 0; $i -lt 40 -and (Test-Path $app); $i++) { Start-Sleep -Milliseconds 500 }
Need 'the session still runs after the uninstall' (-not $busy.HasExited)
Need 'the folder is gone' (-not (Test-Path $app))
Need 'the entry in Windows Terminal is gone' (-not (Test-Path $entry))
Need 'the folder menu is as before' (-not ($menus | Where-Object { Test-Path $_ }))
Need 'PATH is as before' ((UserPath).Trim(';') -eq $before.Trim(';'))
Stop-Process $busy.Id
