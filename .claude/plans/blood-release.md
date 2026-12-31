# Release `a` from the Blood program

**Status:** 0.2.0 is public since 2026-12-31 (step 7). The user decided not to wait for the two weeks of step 6. Open: the tests of step 5 that need the user (a cloud provider with a key, sleep, gufo), and step 8 (remove the Rust source), which needs a yes from the user.
**Date:** 2026-12-30
**Parent plan:** `ask-terminal-assistant.md`. This plan takes over step 6 of `archive/blood-port.md`.
**Spec impact:** changes `ASK-RELEASE`. Adds `ASK-RELEASE-CPU` and `ASK-RELEASE-RETURN`. All other requirements stay the same, and the Blood program must meet them.

## Goal

The public installers for Windows and Arch Linux contain the Blood program, as version 0.2.0. Rust stays the public release until all gates below pass.

## Where we are

- The Blood program does everything that the Rust program does. It passes the same terminal checks on Windows and Linux.
- GitHub builds and tests only the Rust program.
- Blood 0.0.28 is our fixed version since step 1 (before: 0.0.25). Each Blood release still says "Early pre-alpha; no backward compatibility before 1.0". Its Windows support is "experimental".

**Found for this plan:** a normal Blood build needs a processor with AVX2 (Intel from 2013, AMD from 2017). On an older processor, the program would stop with an error at the start. Our Rust program does not have this limit. `BLOOD_CPU=-fno-vectorize` removes it, see the results of step 1.

## Requirements

### ASK-RELEASE (changed): Build on a tag
**Applies to:** terminal-chat
**Verification:** manual

- The build stops if the tag is not the version in `blood/app/package.blood`. `a --version`, the MCP client and `PKGBUILD` show the same version.
- The unit tests of the Blood program and the terminal checks pass on both systems before a release is made.
- The build uses one fixed Blood version, and it checks the SHA-256 of each download.
- The installer has the license texts of everything in the program: Blood, its packages, and the three tree-sitter parsers.
- The rest does not change: both installers, `SHA256SUMS`, and a draft that only the user makes public.

### ASK-RELEASE-CPU: Runs on each 64-bit Intel or AMD processor
**Applies to:** terminal-chat
**Verification:** test

- The released program starts on a processor without AVX2.
- The Linux build runs `a --version` and one recorded session in an emulator of a processor from 2008 (`qemu-x86_64 -cpu Nehalem`). Windows uses the same build setting.

### ASK-RELEASE-RETURN: The way back to 0.1.x
**Applies to:** terminal-chat
**Verification:** manual

- After the use of 0.2.0, the user can install 0.1.5 again. The models, the permissions, the skills and the MCP servers still work.
- The same is true for an update from 0.1.5 to 0.2.0 while `a` runs.

## Steps

All work is on a new branch `blood-release`. `main` stays ready for a Rust release.

| Step | Contents | Ready when |
|---|---|---|
| 1. New Blood version | Update from 0.0.25 to the newest version, one time, and then keep it. Version 0.0.27 changes the `Grant` lines in `workspace.blood`. | All unit tests and all terminal checks pass on Windows and Linux. The comparison of the 29,620 permission decisions with Rust is the same. |
| 2. Build without the Rust program | `syntax/get.sh` downloads the three parser packages with a fixed SHA-256. Today it copies them from the cargo folder. The terminal checks (`examples/drive.rs`) stay in Rust, in their own small package `checks/`. | A new clone builds and tests the program without `src/`. |
| 3. GitHub build | Install Blood on both systems, with a cache. Unit tests, terminal checks, `BLOOD_CPU=-fno-vectorize`, the emulator check. The Rust jobs stay and run too. | Both programs pass in the same run. |
| 4. Installers | `a.iss`, `PKGBUILD` and `licenses.py` for Blood. The build also lists the installed files and looks for private names in them, because the Windows installer cannot be opened later without an extra tool. | Install, update from 0.1.5, return to 0.1.5 and uninstall pass on Windows and Arch Linux. |
| 5. Tests with real services | See the next table. | Each line has a result in this plan. |
| 6. Daily use | The user installs a test installer from step 4 and uses it for two weeks. I correct what the user finds. | Two weeks without an error that stops the work or loses a session. |
| 7. Release 0.2.0 | Version, notes, tag, draft, check of the files. | The user says yes to the publication. |
| 8. Clean-up | Two weeks after 0.2.0: put the tag `rust-last` on the last commit with Rust, then remove `src/` and its dependencies. Archive this plan. | The user says yes to the removal. |

Steps 2 to 5 do not wait for step 6. The daily use can start as soon as step 4 is ready.

## Results of step 1 (2026-12-30)

- Only the `Grant` lines, the lock file and one place in the code needed a change.
- **Changed by Blood:** on Windows, its file functions now refuse a name with a colon, or with a dot or a space at the end. Before, such a name counted as a missing file. So `git show HEAD:a.txt` and `grep 'Done.' a.txt` asked for permission. `followed` in `permit.blood` corrects this, with new test cases.
- **Clang error:** Clang 23.1.0 to 23.1.6 can make wrong code for loops with `-O2`. This PC has 23.1.1 and Arch Linux has 23.1.5. Our 0.0.25 builds had this risk too, but no check ever failed because of it. `BLOOD_CPU=-fno-vectorize` turns that part off, and it also removes the need for AVX2. The C code of the parsers uses `-O1` for the same reason.
- Unit tests: 96 of 96 on Windows and Linux.
- Terminal checks, Windows: `bash` 36, `powershell` 36, `suggest-bash` 11, `suggest-powershell` 11, `wizard` 11, `wizard2` 9, `startup` 14, `agent-bash` 23, `agent-powershell` 23. Linux: `bash` 36, `zsh` 36, `suggest-bash` 11, `wizard` 12, `wizard2` 9, `startup` 13, `agent-bash` 23. None failed.
- Permissions against Rust on Windows: the 29,620 old decisions are the same. Of 2,492 new decisions about unusual names, 570 differ, and Blood is stricter in all of them.
- The browser demo stays on 0.0.25. Blood rewrote its browser files, and the web page does not use the demo.

## Results of step 2 (2026-12-31)

- A clean copy without `src/` and without the cargo files of the root builds, passes 96 of 96 unit tests, and passes a group of terminal checks.
- `checks/` has the terminal checks. They test the program in `A_EXE`. `packaging/blood/get-blood.sh` and `blood/syntax/get.sh` download fixed versions with a fixed SHA-256.
- **Found: `VCRUNTIME140.dll`.** The Windows program needed this file, and a new Windows does not have it. The checks could not show that, because developer computers have the file. `libvcruntime` in `app/package.blood` puts this part into the program. The GitHub build now stops if the program needs the file again. A small C program with the same libraries handles errors as before, also in a second thread.
- **Found: the path of the build folder.** The checks inside the tree-sitter code put it into the program. `blood/syntax/include/assert.h` keeps these checks without the path.
- Terminal checks on Windows with the new program: 174 of 174.
- Key delay on Windows, Rust and Blood, two rounds: at most 0.3 ms difference in the median (Git Bash 16.9 and 17.2 ms, PowerShell 16.0 and 16.0 ms). Linux Bash, Rust and Blood: 0.6 to 0.7 ms and 0.5 to 0.8 ms. Gate 3 passes.

## Results of steps 3 and 4 (2026-12-31)

- GitHub builds both programs in the same run. The jobs `blood-windows` and `blood-arch` build the test installers with the version `0.2.0-beta.1`. A tag still releases only the Rust program (`release-*`). Step 7 changes that.
- Both Blood jobs run the unit tests, the terminal checks, and the installer tests: install, update while `a` runs, uninstall, update from 0.1.5, and return to 0.1.5. `packaging/blood/return.sh` compares the models, the permissions and the MCP servers before and after. No installed file has a path of the build computer.
- **An old processor:** the Linux program passes `--version` and the group `suggest-bash` in an emulated processor from 2008 (Nehalem).
- **A key event as text:** in one run, the Rust job showed `;28;13;0;0;1_` in Bash after a separate session ended. The released Enter key arrived at the moment when the inner `a` stopped. Both programs have the same rule, so both now switch the detailed key events off as soon as the inner program ends. The error never came on this PC, in 60 rounds for each program. So the correction has no test that failed before. The public version 0.1.5 still has the old rule.
- The vim check waited for a fixed time, which was too short on a slow computer. It now waits for the text.

## Results of step 5 (started 2026-12-31)

The commands are modes of `checks/` (`drive <mode>`), so each test can run again.

| Test | Mode | Result |
|---|---|---|
| Real MCP servers | `services` | Passed on Windows: `server-everything` 2.5.1 through `npx` and through a local address, and a public server through https. The real model used one tool of each. |
| A skill from GitHub | `services` | Passed on Windows: `internal-comms` from `anthropics/skills`. |
| Model and engine download | `download` | Passed on Windows: Ornith 1.5 9B, 5.8 GB, stopped with Ctrl+C and continued, checksum correct. llama.cpp from GitHub, and the model answers. Not done on Linux. |
| 200 sessions | `many` | Passed on Windows and Linux: no process and no folder stays. |
| Long session | `long` | Passed on Windows and Linux after 3 hours and 25 minutes. The plan was 8 hours, but the user decided on 2026-12-31 that 2 hours are enough. No output was lost, and all questions arrived. Memory: 11 to 15 MB on Windows, and 20 to 23 MB on Linux after the first 5 minutes, without steady growth. Threads, handles and key delay did not grow. |
| Ctrl+Z | `stop` | Passed on Linux. The test also stops `a` for 20 seconds and continues it, but this is not a real sleep of the computer. |
| Remote session through SSH | `remote` | Passed from Windows to Linux. A broken connection leaves no process and no folder. |
| Virus scanner of Windows | - | No finds in the installer and in `a.exe`. |
| Cloud provider with a key, a wrong key and a limit error | - | Open. The user types the key. |
| Sleep of the computer | - | Open. The user does it. |
| gufo | `gufo` | Open. |

**Found and corrected in both programs:**

- When a model wrote text and then used a tool, the status line replaced the last line of the text on the screen. The user could not read the end of the sentence. A new agent check failed before the correction. The public 0.1.5 has this error.
- The note about too many tools began with the words "MCP server".

**Found by the GitHub build of `main`, before the release (2026-12-31):**

- The Blood program started the list of all PowerShell commands in its own hidden window. The list continued after the window of `a` closed. On GitHub, one list needs 72 to 150 seconds, and many of them at the same time slowed the PowerShell checks down (107 to 171 seconds, Rust 71 to 75). In one run, a session stood still for more than 15 seconds. The list, downloads and help programs now end together with `a`. New check: `names`. Our earlier test of 200 sessions used only Bash, so it did not show this.
- In both programs: without PSReadLine, PowerShell printed its prompt without end. PowerShell does not load PSReadLine for a screen reader. New check: `plain-powershell`.

**Found in our checks:** `closes` did not really wait 8 seconds when a window was already closed, so some sessions seemed to stay open.

## Step 5: tests that were never done

| Test | What it needs from the user |
|---|---|
| A real MCP server, local and through a web address | Yes to the download of a public test server |
| A real skill from GitHub | Yes to the download |
| A real model download, stopped and continued, and a real engine download | Yes to the download, about 1 to 6 GB |
| A cloud provider through its web address, with a wrong key and a limit error too | The user types the key. I never see it. The questions cost a small amount. |
| A gufo server | Only if one is ready on a computer of the user |
| A session of 8 hours with much output: memory, speed and threads at the start and at the end | Nothing |
| 200 sessions, one after another and at the same time: no process and no folder stays | Nothing |
| Ctrl+Z on Linux, sleep and wake-up of the computer, a closed window, a remote session through SSH | The user does the sleep test |
| The virus scanner of Windows on the installer and on `a.exe` | Nothing |

## Gates for the release

1. All checks of steps 1 to 5 pass, and no known error loses text, a session or a file.
2. No difference to Rust in the permission decisions, except where Blood is stricter.
3. The delay for one key is at most 2 ms longer than in Rust, on both systems.
4. ~~The two weeks of step 6 are complete.~~ The user decided on 2026-12-31 not to wait.
5. The user says yes.

If a gate fails because of an error in Blood itself, Rust stays the release. We then report the error to the Blood project, if the user agrees.

## Errors during this plan

A security error goes into both programs, and the Rust release gets it first. Other corrections go into both only until step 7. New features wait until 0.2.0.

## Risks

- **Blood changes often.** It had three releases in three days. After step 1 we stay on one version. An update is then a small project with all checks, not a routine step.
- **Security corrections in Blood.** With a fixed version we must watch its releases ourselves. The risk is limited: the program uses `curl` for cloud models, so no encryption code of Blood is in it.
- **Few users of Blood on Windows.** Errors that only long use shows are probable. Step 6 is for that.
- **Virus scanners.** A program without a signature, from a rare compiler, can cause a false alarm. We test only the scanner of Windows.
- **The Arch package needs a larger build.** The Blood compiler is a download of about 150 MB. This affects only people who build the package themselves.
- **macOS.** Blood supports only Macs with Apple silicon. `a` was never tested on a Mac in either language, so macOS is not part of this plan.

## Decisions for the user

| Question | My recommendation |
|---|---|
| Update Blood now, or release with 0.0.25? | Decided on 2026-12-30: update now. Done in step 1. |
| How long is the daily use? | Two weeks. |
| When does the Rust source go away? | Two weeks after 0.2.0. The tag `rust-last` keeps it. |
