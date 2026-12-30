# `a --agent`: a full agent in the terminal

**Status:** all steps are done, most of them in `phase-2.md`. Only the fine-tuned model is open.
**Date:** 2026-12-22
**Parent plan:** `ask-terminal-assistant.md`
**Spec impact:** new requirements `ASK-AGENT`, `ASK-AGENT-HANDOFF`, `ASK-AGENT-TOOLS`, `ASK-AGENT-PERMISSION`, `ASK-AGENT-EXTEND`. Changes `ASK-NO-AUTORUN`.

## Goal

`a <question>` stays quick and safe. `a --agent` opens an agent that can do the work: read files, run commands and edit files. It already knows what happened in your session.

```
a --agent                          open the agent with the current model
a --agent fix the failing test     open it and start this task
a --agent @claude                  open Claude Code with your session as context
a -a                               short form
```

## Decisions

| Decision | Reason |
|---|---|
| A flag, not a new default | A question must never start to change files. The mode must be your choice. |
| It runs in the normal scrollback, not on a separate screen | The work stays visible after you leave, and later `a` questions can refer to it. |
| Other agents open their own interface | Claude Code, Codex and OpenCode already have good ones. We only give them the session. |
| The built-in agent asks before each change | Small local models make more mistakes. |

## Requirements

### ASK-AGENT: Open the agent
**Applies to:** terminal-chat
**Verification:** manual

- `a --agent` opens a prompt that stays open for more than one turn. Esc stops the current step. Ctrl+D or `/exit` returns to the shell.
- With a task, it starts immediately.
- It has the current session as context. Your shell, folder and environment are the same when you return.
- After you leave, the session has the task and the final answer of the agent, but not each step.
- With no model set up, the wizard opens first.

### ASK-AGENT-HANDOFF: Open another agent
**Applies to:** terminal-chat
**Verification:** test

`a --agent @claude` starts that agent's own interface.

- The session goes into a file that only the current user can read. The starting prompt names that file.
- The agent uses its own permission rules, not the read-only options of `a @claude <question>`.
- The file is deleted when the agent exits.

| Agent | Starting prompt |
|---|---|
| `claude` | `claude "<prompt>"` |
| `codex` | `codex "<prompt>"` |
| `opencode` | `opencode --prompt "<prompt>"` |

### ASK-AGENT-TOOLS: Tools of the built-in agent
**Applies to:** terminal-chat
**Verification:** test

| Tool | Asks first |
|---|---|
| Read a file, list a folder, search text | Only outside the current folder |
| Edit or create a file, with a diff | Yes |
| Run a command in your shell | Yes |

- An edit fails if the file changed after the agent read it.
- A command has a time limit, and its output has the same size limit as the session.
- The agent stops after 25 steps and asks if it must continue.

### ASK-AGENT-PERMISSION: Permission
**Applies to:** terminal-chat
**Verification:** test

- Each request shows the exact command or diff. The answers are: once, always in this session, or no.
- "Always" covers the exact command. For programs with subcommands, such as `git status`, it covers that subcommand. It never covers a command with `;`, `&&`, `|`, `>` or a substitution.
- A deny list in the config file wins over every other rule.
- Without a real terminal, every request is refused.
- A command or a file tool never leaves the project through a link without a question. This is also true for `..` after a link, for `*` that matches a link, and for a link without a target.

### ASK-AGENT-EXTEND: Skills and MCP
**Applies to:** terminal-chat
**Verification:** manual

- Skills load from `.agents/skills` and `.claude/skills`, in the project and in the home folder. The model first sees only names and descriptions.
- MCP servers come from the config file. Each MCP tool asks first, with the same choices.

### ASK-NO-AUTORUN (changed)

`a <question>` never runs a command. Only `a --agent` can, and only with permission.

## Limits to accept

- **Small models are weak agents.** We allow every model anyway. The user decides.
- **Context.** `a` now starts llama.cpp with 32,768 tokens, and removes old tool results first when the context is full.
- **Permission is not a sandbox.** An approved command has all of your rights.

## Steps

1. Done: handoff to `claude`, `codex`, `opencode` and `gemini`.
2. Done: the built-in agent with read, list, search, edit and run.
3. Done: permission, with "once", "always" and the deny list.
4. Done: six real tasks with real local models. The results are in `phase-2.md`. The user set a maximum of about 10B, so Qwen3.6-35B-A3B is not tested.
5. Done: skills and MCP, with our own MCP client.

## Fine-tuned model

A small model for terminal questions, trained on commands, errors and man pages.

1. Collect about 50 real questions with correct answers. Do not train on them.
2. Measure existing models with this set. This shows if fine-tuning is necessary, and which base model to use.
3. Train, then measure with the same set.

## Later

The Agent Client Protocol lets one interface control different agents. OpenCode has it (`opencode acp`). It could give all agents the same `a` interface, but it is not necessary now.
