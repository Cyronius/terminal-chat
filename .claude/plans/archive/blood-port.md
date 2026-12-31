# Port `a` to Blood

**Status:** complete (2026-12-30). The user decided on step 6: Blood replaces Rust after more checks. See `../blood-release.md`.
**Date:** 2026-12-30
**Parent plan:** `ask-terminal-assistant.md`
**Spec impact:** none. The Blood program must meet the same requirements as the Rust program.

## Goal

The full `a`, written in Blood, on Windows and Linux. The port is ready when it passes the same terminal checks as the Rust program.

## What exists

Branch `blood`: `blood/core` has the timeline, the size limit, `clear` and the suggested command (about 240 lines, with tests). The browser demo is also there. Nothing in it runs in a real terminal.

## Test results of 2026-12-30, Windows, Blood 0.0.25

The sources are in `../blood-port-test/`.

| Question | Result |
|---|---|
| Can Blood run a shell in a hidden terminal? | Yes. Git Bash and PowerShell run, the screen and the exit code are correct, and Ctrl+C works. |
| Is typing fast enough? | Not yet for PowerShell. See the next table. |
| Can it stream an answer from a model server? | Yes. Six pieces, one each 200 ms, each arrived at once. This was a test server, not a model. |
| Does HTTPS work? | Yes, one page of example.com. |
| Size of the program | 1.4 MB for the recorder, 2.0 MB for the network test. The Rust `a.exe` has 7.6 MB, with all features. |

Delay for one typed key, median and 95%:

| | Without `a` | Rust | Blood |
|---|---|---|---|
| PowerShell | 16.5 / 19.8 ms | 16.3 / 18.7 ms | 37.8 / 51.6 ms |
| Git Bash | 1.1 / 1.6 ms | 16.8 / 17.6 ms | 18.5 / 34.5 ms |

A probable cause: the `pty` package of Blood checks for output with short sleeps. Our own thread that waits for output can replace that.

Not tested: Linux, a real model, tree-sitter, all keys of Windows Terminal, long sessions.

## Decisions

| Decision | Reason |
|---|---|
| The Rust program stays the release | Blood calls its Windows support experimental, and Blood is only weeks old. |
| All work is on the branch `blood` | `main` stays ready for a release. |
| The same terminal checks test both programs | `examples/drive.rs` starts any program with the name `a` and looks only at the screen. So the checks need no port. |
| Cloud models use `curl` for HTTPS | Blood says that its own encryption is "early pre-alpha and unaudited". An API key must not depend on it. Windows and Arch Linux have `curl`. Local models use the HTTP package of Blood. |
| One fixed Blood version | The language changes fast. We update only on purpose. |
| No new features in the port | Otherwise, the two programs drift apart. |

## Blood packages that replace Rust ones

`pty` (portable-pty), `vt` (vt100), `terminal` (crossterm), `http` (ureq), `toml`, `std.json` (serde), `tree_sitter`, `std.crypto` (sha2). Blood also has `mcp`, `grammar` and `diff`. We check in each step if they fit.

## Steps

Each step ends with a program that works, and with its checks.

| Step | Contents | Rust lines | Ready when |
|---|---|---|---|
| 1. Recorder | `a --init`, keys, window size, command marks, timeline, session folder | 1,850 | The shell checks without a model pass on Windows and Linux. A key takes at most 2 ms longer than in Rust. |
| 2. Questions | Config, `a <question>`, `a @name`, the streamed answer, line wrap, the animated `a`, Alt+A, a command agent such as Claude Code | 1,627 | Modes `bash`, `powershell` and `zsh` of the checks pass. One session with Ornith works. |
| 3. Commands | Tab for a suggested command, the check of the command, the limits for the second try | 1,033 | Modes `suggest-bash` and `suggest-powershell` pass. |
| 4. Setup | Wizard, search for models, downloads, `a --startup` | 1,552 | Modes `wizard`, `wizard2` and `startup` pass. |
| 5. Agent | `a --agent`, tools, permissions, MCP, skills | 2,853 | Modes `agent-bash` and `agent-powershell` pass, and the unit tests for permissions are ported. |
| 6. Decision | Compare speed, size, errors and build effort | | The user decides if Blood replaces Rust. |

In step 5, the permission rules are the most important part for safety. Their Rust tests come first, before the code.

First of all, the Blood tools move from the temporary folder to `~/.blood-tools` or a place that the user selects, because Windows can delete the temporary folder.

## Results of step 1, 2026-12-30

- `blood/app` has the recorder. Until step 2, `a-rust` next to it answers the questions.
- Checks: Git Bash 35 of 36, PowerShell 35 of 36, Linux Bash 35 of 36, Linux Zsh 35 of 36. The one that failed was "Tab completes a @name". It needed the settings file of step 2.
- Key delay, median: PowerShell direct 15.7 ms, Blood 15.9 ms. Git Bash direct 1.2 ms, Blood 16.8 ms, Rust 16.8 ms. Linux Bash direct 0.2 ms, Blood 0.4 ms.
- The first measurement on Windows hung one time, directly after a build. On Linux, `write_text` of Blood waited for a busy disk (`fsync`) for up to 5 seconds. `Fs.write_atomic` does not wait, and the hang did not come back. That it was the same cause on Windows is probable, not proven.
- `Fs.stat` of Blood does not follow links.
- Not tested: macOS, long sessions.

## Results of step 2, 2026-12-30

- Checks: 36 of 36 in Git Bash, PowerShell, Linux Bash (two runs) and Linux Zsh, without the Rust program. Unit tests: 32 of 32.
- One session with Ornith works. `a` started the server, and three questions got correct answers. The time is the same as with Rust.
- `curl` and a command agent work with stand-ins on both systems. No real cloud provider was tested.
- No TLS package of Blood is in the program, because only local servers use the HTTP package.
- A second thread waits for the network, and only the main thread draws.
- Found and corrected: on the hotkey screen, the end of the status line could arrive after the answer and delete it. The recorder now shows the status first.
- Better than Rust: a change of the settings file keeps the comments of the user.
- Different from Rust: after Ctrl+Z, the recorder shows the cursor again at the next prompt. `a` itself does not do that, because Blood cannot catch this signal. Not tested.
- Until step 5, `a-rust` still does `--permissions`, `--add-skill`, `--add-mcp` and `--agent`.
- Until step 3, an answer offers no command after the prompt.

## Risks

- **Changes in Blood.** A new version can break our code. The fixed version limits this, but then we also miss corrections.
- **Errors in Blood itself.** On Windows, it is experimental. If an error blocks a step, we report it and use a direct call to Windows or Linux.
- **Double work.** Until step 6, each correction in Rust must also go into Blood.
- **Tree-sitter.** The grammars for Bash and PowerShell are C code. We have not built them with Blood yet. Step 3 tests that first.

## Results of step 3 (2026-12-30)

- New: `blood/syntax/` (the same C parsers as in Rust, through a small C file; `get.sh` copies them from the cargo folder), and in `blood/app/`: `command`, `suggest`, `limit`, `check`, with tests.
- The official Blood package `tree_sitter` does not fit: it has no scanners for Bash and PowerShell.
- Comparison with the Rust functions on Windows:
  - 1,877 texts in both shells: the parser and the search for a command give the same result for all.
  - The formats for llama.cpp and gufo are the same for 24 cases, also with all names of this computer.
  - 85 commands through the check: 84 are the same. One differs because the Rust test ran in Git Bash and thus did not see PowerShell 5.1.
  - Ten sessions with a stand-in server (gufo, a gufo that refuses, llama-server): the same requests and the same output.
- Drive: `suggest-bash` 12/12 and `suggest-powershell` 12/12 on Windows, `suggest-bash` 12/12 on Linux. The 36 checks of each shell pass again on both systems. Unit tests: 38 of 38.
- A real Ornith session in Git Bash gave three correct commands with `[Run] [Edit] Tab`.
- Size of the program: 5.7 MB (Rust 7.6 MB). The parsers are 2.7 MB of that.
- Not tested: a real gufo server.

## Results of step 4 (2026-12-30)

New files in `blood/app/`: `ui`, `run`, `find`, `fetch`, `mcp` (only the settings), `wizard`, `startup`, `setup_tests`.

- Unit tests: 44 of 44 on Windows and Linux.
- Session checks on Windows: `wizard` 11/11, `wizard2` 9/9, `startup` 13/14. The one that fails opens the agent (step 5).
- Session checks on Linux: `wizard` 12/12, `wizard2` 9/9, `startup` 13/13.
- `bash` 36/36, `powershell` 36/36, `suggest-bash` 12/12, `suggest-powershell` 12/12 again on Windows.
- Real computer: the lists of both programs have the same content (21 models, 3 agents, 3 engines, Hugging Face search). Search time: Blood 1.0 s, Rust 2.4 s.
- Downloads from a stand-in: damaged, missing, no ranges, already complete, too large, and Ctrl+C are correct.

**A race that existed since step 1:** the event channel closes for good when its last sender goes away. The clean-up thread could end before the next thread got a sender, and then the session ended at once. The main thread now keeps one sender. `a` without a program name in PowerShell always failed because of it.

Not tested: a real download of a model or an engine (needs the user's yes), a real gufo or FastFlowLM download, macOS.

## Results of step 5 (2026-12-30)

New files in `blood/app/`: `permit`, `tools`, `skills`, `link` (the MCP client), `agent`, and their tests. The program does not use `a-rust` any more.

- Unit tests: 81 of 81 on Windows and Linux. All Rust tests of `permit`, `tools`, `skills`, `mcp` and `agent` have a Blood version.
- Session checks on Windows: `agent-bash` 23/23, `agent-powershell` 23/23, `startup` 14/14, `bash` 36/36, `powershell` 36/36, `suggest-bash` 12/12, `suggest-powershell` 12/12, `wizard` 11/11, `wizard2` 9/9.
- Session checks on Linux: `agent-bash` 23/23, `startup` 13/13, `bash` 36/36, `zsh` 36/36, `suggest-bash` 12/12. The wizard modes were not repeated there after step 4.
- Permissions against Rust on Windows: 14,810 commands in two shells. All 29,620 decisions are the same. Of 62 paths for the file tools, 9 differ, and Blood is stricter in all 9 (names with a dot or a space at the end, and names with a colon).
- One real task with Ornith in PowerShell: it found an error in a Python file, asked, fixed it, and checked the result. Esc stopped a second answer.
- Size on Windows: 6.5 MB (Rust 7.6 MB). `a --version` takes 74 to 101 ms in Blood and 83 to 100 ms in Rust, so there is no clear difference.
- Known limit, the same in both programs: a terminal that sends arrow keys as plain sequences on Windows does not work in the lists inside a session. Windows Terminal uses another format, and that works.

Not tested: macOS, a real MCP server, a real skill from GitHub, a real gufo server, a cloud provider, long sessions.

## Errors in the public Rust program (0.1.4), found during step 5

Verified with a temporary test on Linux. Blood does not have them. A project with a prepared link is necessary for each one.

1. `cat link/../key` runs without a question and shows a file outside the project. `path_from` folds `..` before it follows the link, but the shell follows the link first.
2. `cat */key` and `cat l*/key` run without a question, although the star matches a link to a folder outside the project.
3. `write_file` through a link whose target does not exist yet counts as an edit in the project. With the rule "edits in the project", it creates a file outside without a question.

Corrected in `src/` on 2026-12-30, for version 0.1.5. On Windows, junctions had the same problem. Checks: the new tests failed before the correction. 29,620 decisions about commands stay the same. Of 9,541 random commands with links on Linux, the free ones (3,367 in Rust, 2,758 in Blood) never showed a file from outside.

## Where the port is

It is on `main` since 2026-12-30, as one merge commit. `git revert -m 1 <merge>` takes it back. The Rust program stays the release until step 6. The browser demo has its own workspace, because the program must build without SerumUI.
