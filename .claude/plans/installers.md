# Installers for Windows and Omarchy

**Status:** in progress
**Date:** 2026-12-27
**Parent plan:** `ask-terminal-assistant.md`
**Spec impact:** adds `ASK-CLEAN`, `ASK-STARTUP`, `ASK-PACKAGE-WINDOWS`, `ASK-PACKAGE-OMARCHY` and `ASK-RELEASE`. Changes `ASK-INIT` and `ASK-SETUP`.

## Goal

A version tag on GitHub builds both installers and puts them on a release page. After the install, a new terminal window has `a` in it, and no file must be edited by hand.

| System | File | Install |
|---|---|---|
| Windows | `a-setup-0.1.0.exe` | Double-click. No administrator is necessary. |
| Omarchy | `a-terminal-0.1.0-1-x86_64.pkg.tar.zst` | `sudo pacman -U <file>` |

## Decisions

| Decision | Reason |
|---|---|
| Inno Setup for Windows | It installs for one user, adds PATH and has an uninstaller. It can also rename a running `a.exe` before it copies the new one. |
| Not WiX/MSI | An MSI cannot easily replace a program that runs in every open terminal. WiX 7 also needs an accepted license agreement on each build computer. |
| A pacman package for Omarchy | Omarchy is Arch Linux. pacman then knows, updates and removes the files. |
| The package name is `a-terminal`, the command stays `a` | The AUR (the Arch user repository) already has a different package with the name `a`. The two packages must conflict if that one also installs `/usr/bin/a`. |
| `a` itself writes the startup lines, not the installers | pacman must not change files in a home folder. One tested implementation then serves both systems. |
| On Windows, `a` is an entry in Windows Terminal | The user decided this. A startup file opens a shell, then `a`, then a second shell. The entry opens only one. |

## Requirements

### ASK-CLEAN: No old session folders
**Applies to:** terminal-chat
**Verification:** test

At each start, `a` deletes the folders of sessions whose process no longer runs. It does not touch the folder of a session that runs.

### ASK-STARTUP: Start with each shell
**Applies to:** terminal-chat
**Verification:** test

`a --startup on` adds a marked block to the startup file of each shell that it finds. `a --startup off` removes exactly that block.

- Shells: Windows PowerShell 5.1, PowerShell 7, Git Bash, and Bash and Zsh on Linux.
- All other text in the file stays the same, also its line ends and encoding.
- Two runs of `on` leave one block.
- `powershell -Command ...`, `bash -c ...` and scripts never start a session.
- One `exit` closes the window.
- If `a` is removed, the block does nothing and shows no error.
- On Linux, the setup wizard asks once if `a` must start with each shell. The answer "no" is saved. On Windows it does not ask, because `a` has its own entry in Windows Terminal.

### ASK-INIT (changed): The current shell is the parent program
**Applies to:** terminal-chat
**Verification:** manual

- `a --init` starts the shell that called it. PowerShell opened from Git Bash gets PowerShell, and Zsh opened from Bash gets Zsh.
- Git Bash can be in any folder.
- A program that was opened from a session, such as an editor, gives its terminals their own sessions. The variables of the first session do not count there.

### ASK-PACKAGE-WINDOWS: The Windows installer
**Applies to:** terminal-chat
**Verification:** manual

- It installs `a.exe` in `%LOCALAPPDATA%\Programs\a` and adds that folder to the PATH of the user.
- An update works while `a` runs in other windows. It never closes a terminal. The old file gets a new name, and the next update deletes it.
- It adds an entry `a` to Windows Terminal, which opens PowerShell in a session. It changes no settings file and no startup file.
- It adds "Open a here" to the menu of folders and drives in Explorer. In Windows 11, this item is under "Show more options".
- Both are options of the installer, on by default.
- The uninstaller runs `a --startup off`, then removes the program and the PATH entry. It asks before it removes settings and downloaded models.

### ASK-PACKAGE-OMARCHY: The Omarchy package
**Applies to:** terminal-chat
**Verification:** manual

- It installs `/usr/bin/a` and the license.
- After the install, it shows one line: run `a` to start.
- `pacman -R a-terminal` leaves nothing outside the home folder. The startup block then does nothing.

### ASK-RELEASE: Build on a tag
**Applies to:** terminal-chat
**Verification:** manual

- A tag `v0.1.0` starts the build. The build stops if the tag is not the version in `Cargo.toml`.
- Unit tests and the end-to-end checks pass on both systems before a release is made.
- The release has both installers and a `SHA256SUMS` file. It starts as a draft, so nothing is public before you publish it.

## Limits to accept

- **Windows shows a SmartScreen warning.** The installer has no code signature. A certificate costs money each year.
- **The package needs a current Omarchy.** It is built against the newest Arch libraries.
- **No automatic updates.** You install the new file. AUR and winget can come later, and both need a public repo.

## Steps

1. Done: ASK-CLEAN.
2. Done: `a --startup`, with tests, and the question in the wizard.
3. Done: `ASK-INIT`.
4. Done: start time. `a` itself adds 0 to 65 ms. A window was slow because the startup file opened two shells. The entry in Windows Terminal opens one. PowerShell with `a` then takes about 0.41 s, the same as PowerShell with a profile and without `a`. On Linux, the time is not measured.
5. Done: `packaging/windows/a.iss`. The GitHub build tests install, update during use, and uninstall on a clean Windows. On this PC, only the install was tested.
6. Done: `packaging/arch/PKGBUILD`. The GitHub build installs and removes it in a clean Arch container. It also builds on Omarchy, but it is not installed there yet.
7. Done: `.github/workflows/release.yml`, with a draft release as the test. The draft v0.1.0 has both files and waits for the user.
8. Done: a README with the install steps, and a LICENSE file.
9. Done: replace the hand-made install on this PC with the real installer.

## Decisions from the user

- The repo stays public.
- The license is MIT or Apache 2.0, at the choice of the person who uses the code.
- New commits use the private GitHub address.
