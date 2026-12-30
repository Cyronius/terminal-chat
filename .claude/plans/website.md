# Website with a demo of `a` in the browser

**Status:** the page with a GIF is in `site/public`, and `.github/workflows/pages.yml` puts it online at `cyronius.github.io/terminal-chat`. The interactive demo in `blood/` waits until a real shell can replace it
**Date:** 2026-12-28
**Parent plan:** `ask-terminal-assistant.md`
**Spec impact:** adds `ASK-SITE` and `ASK-DEMO`. No change to the program.

## Decision of 2026-12-28: a GIF

The user: "i think the web page should just be a gif demo of the behavior", "at least until i can get a real shell going".

- `site/record.py` records the real `a` 0.1.2 with Ornith 1.5 9B, in a sandbox on Linux. `site/session.json` is the recording.
- `site/build.sh` draws `site/public/demo.gif` (sped up, the waits for the model are cut) and a still picture for "reduce motion".
- The story: port 8000 is in use. The second answer uses the process number from the output of the first command.
- We picked the best of seven takes. In others, the model offered `sudo`, which cannot work in the sandbox, `lsfd` with an address that it refused, or several commands, so there was no Tab.
- Checked in Chrome, Edge and Firefox. The page uses no JavaScript, no SerumUI and no Blood.
- SerumUI is MIT by its README. Only its `LICENSE` file is missing. This does not block the page.

Release 0.1.3 is public since 2026-12-29, and the page workflow followed on the same day.

The rest of this plan describes the interactive demo.

## Goal

A page at `cyronius.github.io/terminal-chat`. A visitor types in a small Unix-like terminal and sees in one minute why `a` is useful. No install, no account and no server.

## Decisions

| Decision | Reason |
|---|---|
| The page uses SerumUI | The user decided this. SerumUI is a set of components for Blood, not CSS, so the interactive part is a Blood program that runs in the browser through WebAssembly (`ui.web`). |
| Title, text, download links and license are normal HTML | They work without WebAssembly, search engines can read them, and phones load them at once. |
| No server and no API key | GitHub Pages serves only files. A key in a page is public. |
| The demo never claims to be a live model when it is not | Recorded answers have a visible label. |

## The demo

Three parts:

1. **The terminal.** SerumUI has a `terminal_window` component. Blood has a `vt` package, a terminal emulator without a window. The plan is to use both.
2. **The faux Unix.** A small program with files in memory and about 20 commands: `ls cd pwd cat echo grep find head tail wc sort mkdir touch rm mv cp clear history help git python`. Pipes and `>` work. `git` and `python` know only the prepared projects. An unknown command gives the usual "command not found".
3. **`a`.** The same rules as the real program: it sees the commands, output and exit codes, `clear` forgets, `a @name` selects a model, and a command in an answer waits for Tab.

### Where the answers come from

| Way | For it | Against it |
|---|---|---|
| A. Recorded | Starts at once, on every device | Only for prepared questions |
| B. A small model in the browser | Real, private, answers everything | Hundreds of MB to download, needs WebGPU, and small models make errors |
| C. A model on a server | Good answers | Costs money, needs protection against misuse, and is against "nothing leaves your computer" |

**Recommendation: A first, then B behind a button.** Three prepared stories, with answers that the real `a` and Ornith gave to the same session:

- A Python script fails. `a why`, then Tab puts the fix on the prompt.
- The disk is full. `a what uses the most space`, then `a and what can i delete`.
- `git push` is refused. `a` explains it and offers the next command.

For another question, the demo says: "This demo has recorded answers. Load a small model to ask anything." The button shows the size before it downloads. LFM2.5 1.2B already runs in a browser in a public Hugging Face demo.

### The same code in both places

The rules of `a` (timeline, `clear`, the size limit, the command check) must not be written two times. If the port to Blood goes ahead, these rules are its first part, and the demo is the first place that uses them. This makes the demo the test for the port. If the port does not go ahead, the Rust code of these rules can become WebAssembly.

## Requirements

### ASK-SITE: The page
**Applies to:** terminal-chat
**Verification:** manual

- The text, install steps and download links work with WebAssembly and JavaScript turned off.
- The links go to the latest release.
- It works on a phone and with a keyboard only. The demo respects "reduce motion".
- The first view needs less than 200 KB, and the demo loads after it.
- It uses no tracking and no fonts from other servers.

### ASK-DEMO: The terminal in the page
**Applies to:** terminal-chat
**Verification:** test

- The three stories work from start to end, also with other correct commands between the steps.
- `clear` removes the earlier commands from what `a` knows.
- A recorded answer has the label "recorded".
- Nothing downloads a model without a click that shows the size first.

## Steps

1. **Done, see "Result of step 1".** Blood 0.0.25 builds one SerumUI component for the browser, in Chrome, Firefox and Safari, and on a phone. Measure the size and the start time.
2. The normal HTML page with a GitHub Pages workflow.
3. The faux Unix with its commands and tests.
4. `a` in the demo, with the three recorded stories.
5. The button for a small model. Compare two or three models with the same stories first.

If step 1 fails, the page uses normal web code in the SerumUI style, and the user decides if that is good enough.

## Result of step 1

Blood 0.0.25 builds `terminal_window` and `typing_animation` for the browser. They run in Chrome 159, Edge 160 and Firefox 153, all without a visible window. WebGPU is optional. The JavaScript uses no threads and needs no special headers. Not tested: Safari, a real phone, a screen reader, GitHub Pages, the `vt` package.

| | Chrome | Chrome, phone size, slow CPU and network | Firefox |
|---|---|---|---|
| First frame, median | 263 ms | 2.2 s | 105 ms |
| Work per typed key | 1.0 ms | 4.2 ms | 8 ms |

Download: 278 KB with gzip, after the normal page.

What we must add or change:

- `ui.web` does not give Enter and Tab in a text field to the program. Two lines in `host.js` correct this. Tab must still let keyboard users leave the terminal.
- `terminal_window` has no input line, a fixed width of 520, and shows only the first 24 lines. We need our own version.
- Blood guesses the text width, so the last letter of a line can be cut. `typing_animation` still has this error and does not wrap on a phone.
- The output is a picture. Nobody can select it, and screen readers cannot read it. A hidden HTML copy corrects the second problem.
- "Reduce motion" does nothing yet.
- `mechanical_keyboard` does not compile with 0.0.25.

The sources of the test are in `website-test/`. The build needs the unpacked Blood 0.0.25 and SerumUI.

## Result of steps 2 to 4

Sources: `blood/` on the branch `blood`, see its `README.md`. The rules of `a` in `blood/core` are the first part of the port.

- The page is 5 KB, the demo after it about 370 KB, both with gzip. No tracker, no font file, no other server.
- Checks: 22 Blood tests, and 24 browser checks each in Chrome, Edge and Firefox. In 98 starts with new browsers, all worked. One earlier start of Firefox did not finish in 15 seconds, cause unknown.
- 9 of the 12 recorded answers are the steps of the three stories. `tools/check_answers.py` proves that each of these was given to exactly that session. We picked each one from several samples.
- The host must be patched in more places than step 1 found: arrow keys, page keys, wheel, Ctrl+C, Ctrl+L, placeholder text and fonts.
- The page uses the terminal font of the visitor. The Cascadia Mono in Windows has no clear open license.
- Output in the terminal is still a picture. The panel "What `a` sees" has the same text, and it can be selected and read aloud.

Not tested: Safari, a real phone, a screen reader, GitHub Pages.

Before it goes public:
1. SerumUI needs its license file, or we write our own tabs, button and colors (about 250 lines).
2. A release must exist, because the button "Get the latest release" goes there. There is only a draft.
3. A GitHub Pages workflow, which must build with Blood or publish a finished `site/dist`.

## Risks

- **Blood and SerumUI are very new.** The Blood repo is 16 days old and SerumUI is one day old. We copy the components into our repo and use one fixed Blood version.
- **SerumUI has no license file.** Its README says MIT. We ask the author for the file before we publish a copy.
- **GitHub Pages cannot set the headers for WebAssembly threads.** This is from memory and needs a check. It matters only for models without WebGPU.
- **A demo that looks better than the program misleads.** The stories use only answers that the real program gave.
