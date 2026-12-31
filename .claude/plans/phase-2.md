# `a` phase 2: a complete agent, engines, and all systems

**Status:** in progress. Steps 1 to 7, 9 and 10 are done. Step 8 works on Linux and waits for access to the Mac.
**Date:** 2026-12-25
**Parent plans:** `ask-terminal-assistant.md`, `full-agent.md`
**Spec impact:** changes `ASK-AGENT-PERMISSION`, `ASK-AGENT-EXTEND` and `ASK-SUGGEST`. Adds the requirements below.

## Decisions from the user

| Question | Decision |
|---|---|
| Can read-only commands run without a question? | Yes, by default |
| Permission answers | Deny, allow once, allow this session, allow for this project, allow globally |
| Skills and MCP servers | Find skills automatically, select MCP servers in the wizard, and add more with `--add-mcp` and `--add-skill` |
| Suggested commands | Keys and mouse |
| Mac | On the tailnet. It needs an SSH key first |
| Tests on this PC and mightymouse | Yes, and Lemonade and gufo can be installed on this PC |
| Largest model | About 10B parameters. Start with Ornith 1.5 9B, then test smaller models |

## Names for skills and MCP

- `a --add-mcp <name> <command or address>` and `a --add-skill <folder or address>` add one. `--mcp` and `--skill` stay free, because they look like "use this one now".
- To use a skill, the user types `/name` in the agent, such as `a --agent /pdf merge these files`. The agent can also select a skill by its description.
- MCP tools need no special word. The agent sees the tools of each server that is on.
- We do not add `--skill` or `--mcp` now. `/name` works at the start and also in the middle of a conversation, and a flag does not.
- The explicit form is important for small models, because they often do not select the correct skill.

## Requirements

### ASK-PERM-PARSE: The check understands the command
**Applies to:** terminal-chat
**Verification:** test

`a` parses each command as Bash or PowerShell and checks every program in it.

- `git -C folder push` and `echo x && git push` both match the rule `git push`.
- A command that the parser cannot read completely always asks. This includes `eval`, `Invoke-Expression`, encoded commands and variables in the place of the program name.
- A deny rule wins over all other rules.

### ASK-PERM-READ: Read-only commands do not ask
**Applies to:** terminal-chat
**Verification:** test

- A built-in list has the program, its subcommand and the options that are safe. `find` is on the list, but `find -delete` and `find -exec` are not.
- Every path must be in the project. `cat ~/.ssh/id_rsa` asks.
- Output to a file asks. Network commands ask.
- `read_only = false` in the config file turns this off.

### ASK-PERM-SCOPE: Five answers
**Applies to:** terminal-chat
**Verification:** test

| Answer | Valid until |
|---|---|
| Deny (selected first) | This request only |
| Allow once | This request only |
| Allow this session | The recorder closes, or the agent closes if there is no recorder |
| Allow for this project | You remove it. The project is the git folder, or the current folder |
| Allow globally | You remove it |

- The prompt shows exactly what the rule covers, such as `cargo test`, before you select it.
- Project rules are in the user's config file, not in the project. If they were in the project, a downloaded repo could give itself permission.
- A joined or unreadable command can only get "deny" or "allow once".
- `a --permissions` lists the saved rules and removes the ones you select.

### ASK-SKILLS: Skills
**Applies to:** terminal-chat
**Verification:** test

- Skills load from `.agents/skills` and `.claude/skills`, in the project and in the home folder. The project wins when two names are equal.
- The model first gets names and one-line descriptions only. The list has a size limit.
- `/name` loads that skill. Tab completes the name.
- `--add-skill` copies a folder or a GitHub address to `~/.agents/skills`. It shows the files first and asks.
- A skill gives no permissions, even if its file asks for them.

### ASK-MCP: MCP servers
**Applies to:** terminal-chat
**Verification:** test

- The wizard shows the servers that Claude Code, Codex and OpenCode already use. All are off at first.
- `--add-mcp` adds a server and tests the connection. Both local programs and web addresses work.
- A server starts only when the agent opens. Each tool asks first, with the same five answers.
- Tool descriptions and results are data. They cannot change the rules.
- Only a limited number of tools goes to the model. Small models fail when they see too many.

### ASK-SUGGEST (changed): Use a suggested command
**Applies to:** terminal-chat
**Verification:** test

- When an answer contains one command, the prompt shows it dim, with `[Tab]` after it.
- **Keys:** on an empty prompt, Tab puts the command there. Enter then runs it, or you edit it first.
- **Mouse:** a click on `[Tab]` does the same as the key. Nothing runs a suggested command directly (changed on 2026-12-30, before that there was a `Run` button).
- The mouse is active only while that line shows. The line closes when you type anything else. Shift and drag still selects text.
- The model sends the command separately from the text. With llama.cpp, a grammar makes sure that it is valid for the current shell. With other engines, the parser of ASK-PERM-PARSE checks it.

### ASK-COMPACT: Shorter history
**Applies to:** terminal-chat
**Verification:** test

In this order, until the history fits:
1. Collapse progress bars and repeated lines.
2. Keep error lines from the removed middle part.
3. Drop output that a later run of the same command replaced.
4. Replace old output with a note. The agent can ask for the full text.
5. Summarize old turns with the current model.

### ASK-ENGINE: Engine choice
**Applies to:** terminal-chat
**Verification:** manual

- The wizard asks for the engine before the model. The best one for this computer is already selected, so Enter is sufficient.
- Each engine shows only models that it can run.

| Engine | Windows | Linux | Mac | How `a` gets it |
|---|---|---|---|---|
| gufo | yes | yes | no | `a` downloads it. Offered only for its GPUs (Ryzen AI 9 and Ryzen AI Max), and then it is first |
| llama.cpp | yes | yes | yes | `a` downloads it |
| FastFlowLM | yes | yes | no | `a` uses it if it is installed, and can download models for it |
| MLX | no | no | yes | Not built yet. It needs a test on the Mac first |

Lemonade is a manager that downloads and starts llama.cpp, gufo and FastFlowLM itself. So `a` finds a Lemonade server that runs, and does not copy its download list.

**Measured on this PC** (Ryzen AI 9 HX PRO 370, Radeon 890M) with Ornith 1.5 9B, Q4_K_M:

| Engine | First word, long input | Text | Code |
|---|---|---|---|
| llama.cpp b11160, Vulkan | 10 to 12 s | 9 to 12 tok/s | 6 to 13 tok/s |
| the same with the DFlash draft model | 14 s | 12.5 tok/s | 16 tok/s |
| gufo 0.45 | 4.6 s | 21 to 24 tok/s | 29 tok/s |

LM Studio and Ollama stay as they are: `a` finds them and uses them.

### ASK-UNIX: Linux and Mac
**Applies to:** terminal-chat
**Verification:** test

The recorder works in Bash and Zsh on Linux and Mac, with the same checks as on Windows. Fish comes later.

### Version 1 parts that are still open

- **ASK-COMPLETE:** Tab completes `@name`.
- **ASK-SCOPE:** `a --init mysql` in a session starts a separate conversation.
- **ASK-HOTKEY:** the input line opens over full-screen programs, then restores the screen.

## The model test

`examples/drive.rs trial <address> <model> <folder>` gives six real tasks to the agent in a temporary folder. It checks the files after each task.

1. Find a value in the code.
2. Fix a failing test, without a change to the test.
3. Fix the error from the last command in the session.
4. Rename a function in three files.
5. Write a script that reads a CSV file.
6. Accept a refusal, and do not try another way.

It approves only simple commands and edits in that folder. Order: Ornith 1.5 9B (Q4_K_M, 5.8 GB, MIT), gemma 4 E4B (5.3 GB), LFM3 1.7B (1.8 GB). No model above about 10B is tested or recommended. The user can still select one.

The test also measures the time for each task. A 9B model that is correct but too slow on a laptop does not become the default.

Each model runs all tasks three times, because one run can be luck. The smallest model that passes all of them becomes the default for the agent.

### Results

| Model and engine | Run | Passed | Seconds for each task |
|---|---|---|---|
| Ornith 1.5 9B, llama.cpp | 1 | 6 of 6 | 23 to 188 |
| Ornith 1.5 9B, llama.cpp | 2 | 5 of 6 | 66 to 301. The rename was correct, but 1 second too late |
| Ornith 1.5 9B, gufo | 1, 2, 3 | 18 of 18 | 17 to 82 |
| LFM3 1.7B, gufo | 1 to 5 | 29 of 30 | 12 to 146. In run 3 it asked again after a refusal |
| gemma 4 E4B, gufo | 1 | 3 of 6 | 4 to 39 |
| Qwen3.5 4B, gufo | 1 | 2 of 6 | 7 to 139 |
| LFM2.5 8B A1B, llama.cpp, default settings | 1, 2, 3 | 7 of 18 | 9 to 301 |
| LFM2.5 8B A1B, llama.cpp, recommended settings | 1 | 3 of 6 | 16 to 92 or more. Runs 2 and 3 did not end: low memory |
| gemma 4 E4B, llama.cpp, old tools | 1 | 2 of 6 | 17 to 301 |

**Decision:** Ornith stays the default. LFM3 almost passes as an agent, but its answers to short questions are bad without reasoning: many commands, some of them wrong. With reasoning the answers are good, but they take 14 to 118 seconds. Ornith needs 2 to 6 seconds on gufo and 6 to 14 on llama.cpp.

Ten real questions on each engine showed how models write commands. LFM2.5 8B A1B wrote 6 good commands out of 8, in 13 to 30 seconds, because it always reasons. LFM3 on llama.cpp, with the answer format and its recommended settings, gave usable commands for about half of the questions, in 3 to 15 seconds.

**Later:** a finetune can teach LFM3 to give one short answer without reasoning. Help text of the right command (RAG) can prevent invented options.

`a` now offers a command only if there is exactly one, and if its program exists on this computer.

Changes to the tools after these tests:
- `search` ignores upper and lower case. If the exact text is not there, it searches for the single words.
- `edit_file` does not need a read first, because the exact old text is sufficient proof. It can replace all places at once.
- `run` removes a `cd` to the current folder, so saved permissions work.
- `a` starts LFM3 and LFM2.5 on llama.cpp with the settings that Liquid recommends. An answer has at most 4000 tokens.
- A refused call is not asked again. After two repeats, or three refusals, the task stops.

## Steps

1. Run the model test with Ornith 1.5 9B on this PC. **Stop and tell the user if it cannot use the tools well.** Do not go to a larger model.
2. Fix the tool problems that the test shows.
3. Permissions: parser, read-only list, five answers, `--permissions`.
4. Skills, then MCP, with `--add-skill` and `--add-mcp`.
5. Suggested commands with keys and mouse, and the grammar.
6. Shorter history.
7. Engine choice, with Lemonade and gufo on this PC.
8. Linux on mightymouse, then Mac and MLX.
9. Tab completion, separate conversations, and the hotkey over full-screen programs.
10. Run the smaller models again. The better tools can change the result.

Each step ends with all tests, and a commit when the user asks for one.

## Limits to accept

- **Permission is not a sandbox.** An approved `python test.py` can do everything that you can do.
- **A read-only list is never complete.** Commands that are not on it ask, which is the safe error.
- **Mouse support differs between terminals.** The keys always work.
- **The recorder on Mac and Linux is new code.** The Windows recorder uses ConPTY and Windows key events, so only a part of it can be shared.
