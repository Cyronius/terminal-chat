# Check commands before the user sees them

**Status:** proposed, waits for a decision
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
- If no help text is available, the command passes, and no error is shown
- After an error, the model gets the error and the real options one time, and writes a new answer
- If the second command is also wrong, `a` shows the answer but offers no command

**Source of the options:**
- PowerShell: `Get-Command`, which does not run the command
- Linux and Mac: the man page
- Git Bash: `--help`, only for a fixed list of programs that are known to only print it

`--help` runs a program, and a quick question must never run anything that can change the system. For that reason, unknown programs are not started.

### ASK-CHECK-FORMAT: The model can write only commands that exist
**Applies to:** terminal-chat
**Verification:** test

Constrained decoding: the engine blocks every word that the format does not allow.

**Acceptance criteria:**
- The first word of a command, also after `|` and `&&`, is a program, built-in or alias on this computer
- When ASK-CHECK finds a wrong option, the second try uses a format with only the real options of that program
- "No command" is always allowed

**Limits:**
- It guarantees that a command exists, not that it is right. A blocked model takes the nearest allowed word, so a visible error can become an invisible one. ASK-CHECK therefore looks at the first answer without the limit on options.
- File names and values stay free.
- The list is long here: about 5700 names in Git Bash and 2100 in PowerShell. Measure the speed first.
- llama.cpp supports it. gufo ignored `grammar` in a test, and a test of its JSON schema did not end in 40 seconds. Without support, only ASK-CHECK works there.

### ASK-CHECK-SKILL: A skill for the agent
**Applies to:** terminal-chat
**Verification:** manual

A short skill, built into `a` and always loaded for the agent:
1. Before you use a program that you did not use yet, check that it exists.
2. Before you use an unusual option, read the help text.
3. After a change, read the file or run the test. Do not say "done" before that.

**Verification (manual):** run `drive trial` three times for each model, with and without the skill. Keep the skill only if it helps. It makes every request longer.

## Steps

1. ASK-CHECK for PowerShell, then Linux, then Git Bash.
2. Measure llama.cpp with the long name list. Find out what gufo supports. Then ASK-CHECK-FORMAT.
3. Ask the ten real questions again with Ornith, LFM3 and LFM2.5.
4. The skill, with the agent test.
