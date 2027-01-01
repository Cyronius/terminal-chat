# Type-A

An AI assistant inside your normal terminal. You type `a` and a short question. It sees what happened in the window, so it knows what you mean.

```
$ cargo build
error[E0308]: mismatched types ...
$ a why
ornith: `len()` returns usize, but the function wants u32. Use `len() as u32`.
$ a and how do i find the other places
ornith: This lists all calls of the function:
  $ rg "parse_header\("
```

Your shell, your terminal and your prompt stay the same. `a` works in Windows PowerShell, Git Bash, Bash and Zsh.

## Install

Download the file for your system from the [releases](https://github.com/Cyronius/type-a/releases).

**Windows:** open `a-setup-<version>.exe`. It needs no administrator. Windows shows a warning, because the file has no paid signature: select "More info", then "Run anyway". Then open Windows Terminal again and select **a** in the menu of the new-tab button. It opens PowerShell with `a` in it. Any other shell also works: type `a` in it to start. In Explorer, right-click a folder and select **Open a here** (in Windows 11, it is under "Show more options"). Or type `a <question>` in the address bar of Explorer: a terminal opens in that folder with the answer.

**Omarchy and Arch Linux:**

```bash
sudo pacman -U a-terminal-<version>-1-x86_64.pkg.tar.zst
```

`SHA256SUMS` on the release page has the checksum of each file.

**From source:** `a` is written in [Blood](https://blood-lang.org/). [blood/README.md](blood/README.md) has the commands. They get the compiler, about 150 MB, and need Clang and lld.

## Use

| Command | What it does |
|---|---|
| `a <question>` | Asks the last model or agent. The first question opens a setup screen. |
| `a` | Explains what just happened. Outside a session, it starts one. |
| `a @name` | Selects a model or agent. `a @` lists them. |
| `a --agent <task>` | Opens an agent that can edit files and run commands. It asks first. |
| `a --startup on` | Starts `a` with each new window of your shells. `off` stops that. |
| `clear` or `cls` | Clears the window, and `a` forgets the conversation. |

Alt+A opens the question line in other programs, for example in `python` or `vim`.

`a <question>` never runs a command. When an answer has a command, press Tab to put it on your prompt. Then edit it, or press Enter to run it.

## Privacy

- With a local model, nothing leaves your computer. `a` can download a model and an engine for you.
- With a cloud model or an agent such as Claude Code, the text of your session goes to that provider. `a` does not remove passwords or keys from it.
- The session is in a folder that only you can read. `a` deletes it when the window closes.

## Status

This is an early version. It has tests for Windows and Linux. macOS is not tested.

## License

You can choose between the [MIT license](LICENSE-MIT) and the [Apache License 2.0](LICENSE-APACHE).

If you send a contribution, you agree that it has the same two licenses, without additional terms.
