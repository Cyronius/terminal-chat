# `a` in Blood

The start of a port from Rust to [Blood](https://blood-lang.org/) 0.0.25. The released program is still the Rust one in `../src`.

| Folder | What it is |
|---|---|
| `core` | The rules of `a`: what it remembers, when it forgets, and which command it offers |
| `faux` | A small Unix in memory, the three stories, and the recorded answers |
| `demo` | The terminal in the browser, with parts of SerumUI |
| `context` | Prints what `a` knows after some commands. The recorder uses it. |
| `site` | The web page. `build.sh` writes it to `site/dist`. |
| `tools` | Records the answers, writes them as Blood code, and checks them |

```bash
export BLOOD_BIN=... BLOOD_SRC=... SERUM_SRC=...   # blood, its source, and the source of SerumUI
bash site/build.sh
"$BLOOD_BIN" test core faux
node site/serve.mjs site/dist 18431 &
python site/check.py chrome                        # needs Playwright; also msedge and firefox
```

Run `site/build.sh` first: it copies the four files from SerumUI. They are not in this repo, because SerumUI has no license file yet.

To record the answers again, start a real `a` and a model on Linux with `tools/record.py`. Then change `tools/recorded.json`, run `tools/answers.py`, and run `tools/check_answers.py`. The last one makes sure that each answer belongs to exactly its session.
