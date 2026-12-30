# `a`: an AI assistant inside your normal shell

**Status:** in progress. The recorder, session log, profiles and wizard work on Windows. See "Built so far".
**Spec impact:** new feature, prefix `ASK`. After implementation, the requirements below move to `specs/ask/spec.md`.

## Goal

You work in your normal terminal and shell. When you need help, you type `a`. The assistant sees what happened in the session, answers, and returns you to the prompt.

It covers three needs with one command:

- Something broke, and you want help that can see the session.
- You have a quick question.
- You want to continue the conversation without leaving the shell.

`a` targets local models first. Cloud agents work, but they are not the default.

## Interface

```
a --init                start the recorder with your shell inside it
a --init <program>      run a program in a new conversation scope
a                       outside a recorder: same as a --init
                        inside: explain what just happened
a <question>            ask the last profile
a @                     list profiles, same as a --profile
a @codex                switch to codex
a @qwen4 "<question>"   switch to qwen4 and ask
a --setup               open the model wizard
cls / clear             forget
<hotkey>                open the input line in any program
```

`-p` and `@name` are both aliases for `--profile`. There is no chat mode, because each `a` call continues the same conversation. A full agent, `a --agent`, has its own plan in `full-agent.md`.

## Decisions

| Decision | Reason |
|---|---|
| `a` runs your shell inside it, and is not a terminal window | It sees input and output in every terminal. You keep Windows Terminal, kitty or foot. |
| A bare `a` outside a recorder is an alias for `a --init` | There is no history to explain yet, so it makes no model call. |
| A program to run goes after `--init`, not directly after `a` | `a python` could be a question or a launch. |
| `a --init <program>` inside a session starts a new scope | You choose: `mysql` shares the conversation, `a --init mysql` does not. |
| The command is `a`, for "ask" | It is free in Git Bash and PowerShell on this machine, and it is a legal file name everywhere. |
| Not `?` | Windows does not allow it in a file name. PowerShell uses it as an alias, and bash uses it as a wildcard. |
| `@` selects a profile only as the first argument after `a` | `a` stays the only command. `@` cannot start a PowerShell command. |
| Terminal output and chat are one timeline | "Still broken" then needs no explanation. |
| `cls` and `clear` reset the context | The model sees what your scrollback contains. No extra command is necessary. |
| The default profile is the last one used | It needs no setting, and people expect it from other agents. |
| Each answer starts with the profile name | You can see which model received your session. |
| Local models first | The audience prefers it, and the session stays on the machine. |
| Rust | It gives one small binary that starts quickly. |
| No automatic runs in version 1 | Version 2 adds allow and deny rules first. |
| Redaction comes after version 1 | An easy first use is more important. Cloud profiles are marked. |

## Version 1 requirements

All requirements apply to: `terminal-chat`.

### ASK-CONTEXT: One timeline
**Verification:** manual

Each question includes the commands, output, exit codes, questions and answers of the current shell session, in order.

- Run a command that fails, then `a why did that fail`. The answer refers to the actual error.
- Try a fix that also fails, then `a still broken`. The answer refers to the fix and to the new error.
- Two open shells do not share context.

### ASK-INIT: Start the recorder
**Verification:** manual

`a --init` starts your current shell inside the recorder. It never calls a model.

- Outside a recorder, a bare `a` does the same.
- Outside a recorder, `a <question>` starts the recorder and answers. The answer states that it cannot see earlier output.
- Inside a recorder, `a --init` with no program does nothing. It is therefore safe in a startup script, which runs again in the inner shell.
- Without a real terminal, such as in a script or an editor task, `a --init` does nothing.
- If the recorder cannot start, you stay in the normal shell.
- It reports success only when a session that it started has ended normally.
- A new window opened from inside a session gets its own recorder. `a` checks that its recorder is a parent process, because the window can inherit the environment variable.

### ASK-SCOPE: Separate conversations
**Verification:** test

`a --init <program>` runs the program in a new, empty scope.

- Inside `a --init mysql`, the context does not include the shell session.
- After `mysql` exits, the shell scope continues. It contains one entry for `mysql` with its exit code, but not its output.
- `clear` resets only the current scope.
- A new scope starts with the current profile. A profile change inside it does not change the outer scope.
- `a --init bash` in the startup file of bash does not start shells without end. If the scope is empty and already runs that program, it does nothing.
- The input line shows the program name when the scope is not the first one.

### ASK-HOTKEY: Ask from any program
**Verification:** manual

One key opens the input line at any time, for example inside `psql`, `python` or a remote shell. The key can be changed in the config file.

- It works in programs without prompt marks. The context is then plain text, without exit codes.
- Full-screen programs such as `vim` are not included in version 1.

### ASK-EXPLAIN: Bare command
**Verification:** manual

Inside a recorder, `a` with no arguments explains the last command and its output. If the session is empty, it does nothing.

### ASK-CLEAR: Reset
**Verification:** test

`cls`, `clear` and `Clear-Host` start a new context.

- Log `[cmd1, clear, cmd2]` gives the context `[cmd2]`.
- A clear does not change the current profile.
- Ctrl+L, and programs that clear the screen such as `vim`, do not reset the context.

### ASK-LIMIT: Simple size limit
**Verification:** test

- A large output keeps its start and end, with a marker for the removed part.
- When the context is too large, the oldest entries go first.

### ASK-PROFILE-SELECT: Profile arguments
**Verification:** test

- `@codex`, `-p codex` and `--profile codex` give the same result.
- `@` or `--profile` with no name lists the profiles and marks the current one.
- `@codex` with no question switches the profile and sends nothing.
- `@codx why` with no `codx` profile gives an error and the list, and sends nothing.
- `what does @types/node do` is a question, not a profile selection.

### ASK-PROFILE-LAST: Last profile is the default
**Verification:** test

- After `a @codex why`, `a and then what` uses codex.
- A profile change in one open shell does not change another open shell.
- A new shell starts with the last profile used in any shell.
- If no profile was ever used, ASK-SETUP applies.

### ASK-SETUP: Wizard on the first request
**Verification:** manual

The first question with no model set up opens a one-screen wizard. `a --init` never opens it, and always works without a model. `a --setup` opens it again at any time.

- The first screen is a checklist. Space selects, and more than one choice is possible:
  1. Use a local model that you have.
  2. Download a local model for the built-in agent. The screen has a short list and a search of Hugging Face.
  3. Connect to a model server. The wizard finds its models, and asks for an API key only if the server requires one.
  4. Use other agents, and choose a model for each one. The row states that this sends the session to a provider.
- If a local model exists, choice 1 is selected. If not, choice 2 is selected.
- Each choice opens its own screen. Esc goes back.
- After the setup, `a` answers the original question with the first choice. You do not type it again.
- Downloads go to `~/.models`, continue after a stop, and are checked with SHA-256.
- If nothing can run a GGUF file, the wizard also downloads the official llama.cpp build, about 30 MB.
- `a @codex <question>` already names an agent, so it skips the wizard.
- If you cancel, nothing is sent and nothing is saved. The next question opens the wizard again.

### ASK-BRAND: The animated a
**Verification:** manual

The `a` is a lowercase letter in cyan, without a background color. It changes to its versions with accents, such as á, ẫ and å, and keeps its color, while `a` searches, downloads, starts a server or waits for an answer. It disappears when the answer starts. The cursor is hidden until the user can type again, also after Ctrl+C.

### ASK-WRAP: Answers wrap between words
**Verification:** test

A word that does not fit at the end of a line moves to the next line, also while the answer still arrives. Commands, code and tables keep their lines. An answer that goes to a file or another program does not change.

### ASK-PROFILE-DETECT: Find agents and models
**Verification:** test

The search reads folders and probes local ports. It does not start any program that loads a model.

| Source | Where | How it runs |
|---|---|---|
| Running servers | Default ports of Ollama, LM Studio, FastFlowLM, llama.cpp, vLLM, Jan and Docker | Used as is |
| `.models` | `~/.models` | `llama-server` |
| LM Studio | The folder in its settings, or `~/.lmstudio/models` | `lms server start` |
| Ollama | `$OLLAMA_MODELS`, or `~/.ollama/models` | `ollama serve` |
| FastFlowLM | `flm list` | `flm serve` |
| Hugging Face | `$HF_HUB_CACHE`, `$HF_HOME`, or `~/.cache/huggingface/hub` | `llama-server`, only GGUF files |
| llama.cpp | `$LLAMA_CACHE`, or its cache folder | `llama-server` |
| Agents | Known programs on `PATH` | Read-only, one question at a time |

- Embedding, vision-part and speech models are not shown.
- Models that nothing on the machine can run are counted, with the reason.
- Only the built-in agent uses local models directly. To use a different agent with a local model, configure that agent.
- `model_dirs` in the config file adds more folders.

### ASK-CLOUD-NOTICE: Cloud profiles are marked
**Verification:** test

The wizard and the profile list mark each cloud profile. The first use of `@codex` without the wizard prints one line that the session goes to that provider. There is no approval question, because you selected the profile by name.

### ASK-PROFILE-LABEL: Visible profile
**Verification:** manual

Each answer starts with the profile name, such as `codex: ...`.

### ASK-RAW-INPUT: Questions need no quotes
**Verification:** manual

Inside a recorder, `a ` at an empty prompt opens the input line of `a`. The shell never reads the question.

- `a what's using port 3000?` sends exactly that text.
- In PowerShell, `a @qwen4 what is life` reaches qwen4. The profile name is not lost.
- `a ` in the middle of a command, or inside a program such as `vim`, does nothing special.

### ASK-TRANSPARENT: The shell feels normal
**Verification:** manual

Typing has no visible delay. `vim`, `less`, `claude`, window resize, colors, paste and Ctrl+C work as they do without the recorder.

### ASK-COMPLETE: Tab completion
**Verification:** manual

`a @q<Tab>` becomes `a @qwen4`, and `a @<Tab>` shows all profiles. It works the same in every shell.

### ASK-SUGGEST: Use a suggested command
**Verification:** manual

After an answer that contains a command, one key puts that command on your prompt. You then edit it, or press Enter to run it.

- `a` does not fill the prompt without the key. If it did, your next question would join the suggested command.

### ASK-SUGGEST-CHECK: Check a suggested command
**Verification:** test

Before `a` offers a command, it checks the syntax for the current shell and checks that the program exists.

- `git status` in bash passes.
- `if [ -f x ` in bash is marked as not valid.
- `notarealprogram --help` is marked as not installed.

### ASK-NO-AUTORUN: Suggestions only
**Verification:** manual

`a` never runs a command by itself. Agent profiles such as codex start in their read-only mode.

## Later versions

### Version 1.1: redaction

Replace known token patterns before the session goes to a cloud profile. It is less important than an easy first use, so version 1 marks cloud profiles but does not redact. It does not find every secret.

The session log on disk also contains secrets, even with a local model. Version 1 must limit the file to the current user and delete old sessions.

### Version 2: our own agent

- **Engine choice** before the model choice. Version 1 uses llama.cpp, and also LM Studio, Ollama or FastFlowLM when they are installed. Version 2 adds Lemonade, gufo, and MLX on Apple computers.
- **Tools, skills and MCP** in our agent. MCP tools are automatic runs, so they need the permission rules first.
- **Permission rules.** Allow certain folders and tools, and deny others. Users can override the rules. A deny rule wins over an allow rule. The check must use the parsed command, because a text match is easy to avoid.
- **Smarter compaction.** Possible methods, cheapest first:
  1. Collapse progress bars and repeated lines.
  2. Keep error lines from the removed middle part.
  3. Drop output that a later run of the same command replaced.
  4. Let the agent request the full text of an old entry.
  5. Summarize old turns with the local model.
- **Click to run and click to edit,** with keys for both. The recorder draws a small menu after the answer. The menu must close when you type anything else. Mouse capture also changes text selection in many terminals.
- **The hotkey in full-screen programs.** The input line must draw over the program and then restore the screen.
- **Constrained decoding.** See below.

### Version 3: knowledge

- **Command documentation as `.md` files.** Convert man pages, `--help` output and PowerShell `Get-Help`, and synchronize them with the installed versions. Windows has no man pages.
- **Hierarchical retrieval:** the model selects a command, then a section, then reads the text. Start with this as a skill. Add RAG only if it fails.
- **A fine-tuned model** for terminal questions. It needs the test questions from step 4 first, or we cannot tell if it is better.

## Constrained decoding

Constrained decoding prevents the model from a token choice that breaks a grammar. It helps small models most. The levels are:

1. **Shell syntax.** The command must parse in the current shell. bash and PowerShell need separate grammars. Full shell grammars are large, so start with simple commands, pipes and redirects.
2. **Program names.** The first word must be a program or built-in command that exists on this machine.
3. **Subcommands and flags.** For example, `git` accepts only real `git` flags. The data comes from the same source as the version 3 documentation.

Limits:

- It guarantees a valid command, not a correct one. `rm -rf .` is valid.
- Only the command part can be constrained. The explanation stays free text.
- If the program list is incomplete, the model cannot suggest a correct command. Level 2 therefore needs an exception for "install this first" answers.
- The model server must accept a custom grammar. llama.cpp does. Ollama, LM Studio and FastFlowLM need a check.
- It does not work through `claude` or `codex`.

ASK-SUGGEST-CHECK gives part of this benefit in version 1, and it works with every model.

## Design

```
your terminal window
└─ a (recorder) ── commands, output, exit codes ──► session log
   │                                                    ▲
   ├─ `a ` at an empty prompt ─► input line ─► profile ─┘
   └─ your shell
```

**Recorder.** `a` runs your shell in a PTY (a virtual terminal) and passes everything through. zellij and tmux work the same way. It can see all input and output, so it needs almost no code for each shell. It also sees the output of SSH sessions, with nothing installed on the remote machine.

The cost is that every keystroke goes through our code. A bug or delay affects the whole shell.

**Prompt marks.** `a` must know where each prompt and command starts and ends. It adds the standard OSC 133 marks when it starts the shell, so you do not edit your shell setup. A remote shell must send the marks too before `a ` can open the input line there.

**Scopes.** A new scope does not need a second recorder. The inner `a` tells the active recorder to open a scope, runs the program, and closes the scope when the program exits. This prevents a second delay on each keystroke.

**Start.** Use one of these:

- Set the terminal profile command to `a --init`. This is the simplest, because there is no outer shell.
- Add one line at the top of your shell startup file. The `exit` part prevents a second `exit` when you close the shell.

```bash
a --init && exit
```
```powershell
a --init; if ($?) { [Environment]::Exit(0) }   # `exit` in a profile does not close PowerShell
```

**Existing recorder.** [backscroll](https://github.com/soren-achebe/backscroll) records in a similar way and has the MIT license. Use it only as a reference. It is written in Go, its recorder is not available as a library, and it has 7 GitHub stars. The `portable-pty` crate covers the Windows and Linux differences. Atuin also has a PTY proxy in its Rust project.

**Session log.** `a` owns one log per shell session, so you can change profiles without loss of context. `a` stores its own questions and answers as clean text. It must ignore the recorded copy of them, or they appear twice.

**Agent.** Version 1 needs only a conversation loop without tools. I recommend that we write it, because `a` already owns the log and the profiles. For version 2, the `rmcp` crate supplies the MCP client.

Before version 2, compare our loop with existing Rust agents. My search found these, but I did not evaluate them or their licenses:

- [pi_agent_rust](https://github.com/Dicklesworthstone/pi_agent_rust): reads skills and supports Ollama, llama.cpp and LM Studio.
- Ferrum: has MCP and skills, but it is listed as Linux only.
- killi: a 7 MB binary with MCP, but it targets Apple Silicon.

**Profiles.** There are two types:

- **API:** a model server that is compatible with the OpenAI API. It receives the full context each time.
- **Command:** an existing agent, such as `claude -p` or `codex exec`. It also receives the full context each time, and keeps no session. `clear` and profile changes then need no special handling.

Send context to agents through stdin, not as an argument. Windows limits the length of a command line.

## First model

The first candidate is [LFM2.5-8B-A1B](https://huggingface.co/LiquidAI/LFM2.5-8B-A1B). It has 8.3B parameters, but only about 1.5B are active for each token, so it is fast. It is made for tool use, has a GGUF version, and can be fine-tuned.

Check two things:

- **License.** Free commercial use reportedly stops at organizations with $10M in revenue. This matters if the tool ships with the model or with a fine-tuned version.
- **Delay.** It writes its reasoning before the answer. This can cancel the speed advantage for short questions.

I found almost nothing about LFM3. Liquid's docs reportedly list an LFM3-1.7B, so check it in step 4.

Ollama, LM Studio and FastFlowLM are installed on this machine. `llama-server` is not on `PATH`.

## Test results so far

Tested on this machine with Windows PowerShell 5.1 and Git Bash 5.2:

| Test | Result |
|---|---|
| `a` is free | Yes, in both shells |
| `?` as a bash function | Works until the folder contains a file with a one-character name |
| `@` as a command | Works in bash. PowerShell gives a parser error. |
| `a @codex` in PowerShell, outside a recorder | PowerShell silently removes the profile name. The input line of `a` prevents this inside a recorder. Outside, use `--profile codex`. |
| `a @q<Tab>` in bash | Works. The completion must return the name with `@`. |
| `a @<Tab>` in PowerShell | Works through the completion API. Not tested with a real Tab key. |

The two completion tests used shell completion. The recorder design replaces it.

**Step 1 recorder test,** 2026-12-22, in `spike/recorder`, which is now part of `src/`. It passed all 21 checks in PowerShell 5.1 and in Git Bash:

- `a ` and the hotkey (Alt+A) open the input line. `a ` inside a command or in `vim` does nothing.
- Quotes, `$`, `*`, `|`, `%` and `@name` arrive unchanged.
- Commands, exit codes and native output are recorded, also when the output is longer than the screen.
- Ctrl+C, resize, `vim`, the hotkey in `python`, and `exit` work.

| Median delay for each key | Direct | Recorded |
|---|---|---|
| PowerShell | 16.0 ms | 16.3 ms |
| Git Bash | 1.3 ms | 2.0 ms |

Lessons for the real recorder:

- The shell must print the answer, or its idea of the cursor becomes wrong. The recorder therefore types `a '<question>'` at the prompt, and passes the exact text in a file.
- In other programs, the hotkey opens a separate screen. The answer does not stay in the scrollback.
- The input line must pass `--init` through as a command, not as a question.
- Git Bash can lose the first key after a resize. This also happens without the recorder.

Not tested: a real Windows Terminal window, `less`, `claude`, mouse, PSReadLine predictions, prompt themes, SSH, PowerShell 7 and all Unix systems.

## Built so far

The code is in `src/`. `cargo test` runs the unit tests. `examples/drive.rs` tests the real program in a simulated terminal, with a fake model server and a fake Hugging Face.

- Real answers from LFM3-1.7B on llama.cpp and LM Studio, gemma3:4b on FastFlowLM, and from `claude`, `codex` and `opencode`.
- LFM3-1.7B Q8 runs at about 35 tokens per second on this machine (Radeon 890M). Its reasoning made a short answer take 18 s, so `a` turns reasoning off for models that it starts itself.
- `gemini` follows its documentation, but it was not tested. Copilot, Cursor and Goose are not included, because their read-only options are not confirmed.

Not built yet: `a --init <program>` inside a session, tab completion in the input line, the suggestion key, the command check, and everything on Unix. The hotkey is Alt+A for now.

## Steps for version 1

1. **Prove the recorder on Windows. Stop here if it fails.** (Automatic checks passed. The manual check remains.) Write a small Rust program that runs PowerShell and Git Bash, passes everything through, and detects `a ` at an empty prompt and the hotkey.
   - It meets ASK-TRANSPARENT.
   - It captures output, exit codes and command boundaries, also for native programs.
   - It does not confuse command suggestions from PSReadLine with typed text.
2. Add `--init`, with the checks in ASK-INIT.
3. Add the session log, with scopes, the simple size limit and clear detection.
   Select a default hotkey that common shells and programs do not use.
4. **Select the model.** Collect about 50 real terminal questions, some with session output. Compare LFM2.5-8B-A1B with two or three other small models for correctness and time to first word.
5. Add the conversation loop with that model.
6. Add profile selection, detection, the setup wizard, the last-used default, completion in the input line and the cloud notice.
7. Add command profiles for `claude` and `codex`, in read-only mode.
8. Add the suggestion key and the command check.
9. Test on Linux with bash, zsh and fish.
10. Create `specs/ask/spec.md`, move versions 1.1 to 3 to their own plans, and move this plan to `archive/`.

## Open question

Do you plan to publish this, or is it for you and your team? The answer decides how much the model license matters, and when redaction must be complete.

## Similar tools

- [Atuin AI](https://docs.atuin.sh/cli/ai/introduction/) binds `?` on an empty prompt. Its docs list zsh, bash and fish, but not PowerShell.
- [aichat](https://github.com/sigoden/aichat) is also in Rust, and has sessions, agents, RAG and shell integration.

Try Atuin AI on Linux before step 3. The gap that remains is Windows support, local models first, session output as context, and interchangeable agents.
