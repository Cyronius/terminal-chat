# Check commands before the user sees them

**Status:** ASK-CHECK, ASK-CHECK-FORMAT and ASK-CHECK-SKILL are built
**Date:** 2026-12-26
**Parent plan:** `phase-2.md`
**Spec impact:** changes `ASK-SUGGEST`. Adds `ASK-CHECK`, `ASK-CHECK-FORMAT` and `ASK-CHECK-SKILL`.

## Problem

In the model tests, small models wrote commands and options that do not exist: `Get-NetTcp`, `du -path`, `del` in Git Bash. `a` checks only that a program exists. It accepts every word that looks like a PowerShell command, and it does not check options.

## Three parts

A quick question has no tools, so the model cannot check anything itself. `a` must do it. The agent has tools, so a skill can tell it what to do.

### ASK-CHECK: `a` checks the command in an answer
**Applies to:** terminal-chat
**Verification:** test

**Acceptance criteria:**
- `Get-NetTcp` in PowerShell is reported as unknown
- `du -path` is reported with the unknown option
- `git log --oneline -5` passes
- `&&` is reported in PowerShell 5.1, which does not know it
- Options that exist but do not go together are reported, such as `Measure-Object -Line -Sum`
- A marked line that is not one complete command is reported
- If no help text is available, the command passes, and no error is shown
- After an error, the model gets the error and the real options one time, and writes a new answer
- If the second command is also wrong, `a` shows the answer but offers no command

**Source of the options:**
- PowerShell: `Get-Command`, which does not run the command
- Linux and Mac: the man page
- Git on Windows: the HTML pages that Git for Windows installs
- Git Bash: `--help`, only for a fixed list of programs that are known to only print it, and only from the folders of Git

**Limits:** The check finds commands that cannot work. It does not find a correct command for the wrong task. In PowerShell it takes 1 to 2 seconds. `Get-Command` can load an installed module.

`--help` runs a program, and a quick question must never run anything that can change the system. For that reason, unknown programs are not started.

### ASK-CHECK-FORMAT: The model can write only commands that exist
**Applies to:** terminal-chat
**Verification:** test

Constrained decoding: the engine blocks every word that the format does not allow.

**Acceptance criteria:**
- The first word of a command, also after `|` and `&&`, is a program, built-in or alias on this computer
- When ASK-CHECK finds a wrong option, the second try uses a format with only the real options of that program
- "No command" is always allowed

**How it works:**
- The names come from the `PATH` folders, `Get-Command` and the shell itself. The shell writes its aliases and functions to the session folder when the user types `a`. The recorder makes the PowerShell list when the session starts.
- llama.cpp gets a grammar. The first answer can start only real programs. The second try can write only the command or "No command."
- gufo gets no limit for the first answer. The second try uses a JSON schema with one text for each program. gufo accepts 16,384 bytes for one pattern and limits its states, so one pattern has at most 250 names.
- Options that go together are one group for each PowerShell parameter set.
- Other servers, such as LM Studio and Ollama, get no limit. ASK-CHECK works there.

**Result:** six known wrong commands, then the second try of the real model:

| Model | Without the limit | With the limit |
|---|---|---|
| LFM3 1.7B, llama.cpp | 2 of 6 | 5 of 6 |
| Ornith 9B, llama.cpp | not measured | 6 of 6 |
| Ornith 9B, gufo | 5 of 6 | 5 of 6 |

In llama.cpp the limit takes no visible time. In gufo a second try takes 13 to 19 seconds, and 8 to 15 without the limit.

**Limits:**
- It guarantees that a command exists, not that it is right. A blocked model takes the nearest allowed word, so a visible error can become an invisible one. ASK-CHECK therefore looks at the first answer without the limit on options.
- File names and values stay free.
- gufo writes only about 6 tokens per second with a limit. For that reason, its first answer has none.

### ASK-CHECK-SKILL: A skill for the agent
**Applies to:** terminal-chat
**Verification:** manual

A short skill in `skills/check-commands/SKILL.md`, built into `a` and always loaded for the agent. It tells the agent to check a program or option that it does not know, and to look at the result after a change.

The agent also has the tool `check_command`. It uses ASK-CHECK, runs nothing that can change the system, and needs no permission. The user can replace the skill with one of the same name in the home folder. A project cannot, because a downloaded project could then change the rules of the agent.

**Verification (manual):** run `drive trial` three times for each model, with and without the skill. 

**Result:** the user decided to keep it. The test shows no advantage until now:

| Model, gufo | Without the skill | With the skill |
|---|---|---|
| Ornith 9B | 7 of 7 | 6 of 7, the test refused a harmless command |
| LFM3 1.7B | 14 of 14 | 11 of 12 |
| Qwen3.5 4B | 2 of 7 | not measured |

LFM3 used `check_command` 2 times, both in the task "write a script", which then took 6 and 7 calls and not 2. The test stopped early two times, because one Ornith run takes 13 minutes and the computer had too little memory. The tasks need few unusual commands, so they do not show well what the skill can do.

## Results with real questions

| Model | Questions | Command offered | Second try |
|---|---|---|---|
| Ornith, gufo, first version | 10 | 8 | 2 |
| Ornith, gufo, better prompts | 10 | 10 | 0 |
| Ornith, gufo, ten new questions | 10 | 9 | 0 |
| LFM3, llama.cpp, first grammar | 10 | 6 | 2 |
| LFM3, llama.cpp, only real names | 10 | 6 | 2 |
| Ornith, gufo, final code | 10 | 10 | 0 |

"Offered" does not mean correct. In the ten new questions, three commands work but do not do the correct thing. One example is `WorkingSet64`, which `Win32_Process` does not have.

## Steps

1. ASK-CHECK for PowerShell, then Linux, then Git Bash.
2. Measure llama.cpp with the long name list. Find out what gufo supports. Then ASK-CHECK-FORMAT.
3. Ask the ten real questions again with Ornith, LFM3 and LFM2.5.
4. The skill, with the agent test.
