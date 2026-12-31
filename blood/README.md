# `a` in Blood

The port of `a` from Rust to [Blood](https://blood-lang.org/) 0.0.28. It does everything that the Rust program does, on Windows and Linux. It is the released program since 0.2.0. The Rust program 0.1.5 in `../src` stays for a short time, as the way back.

| Folder | What it is |
|---|---|
| `app` | The program: recorder, questions, wizard, suggested commands and the agent |
| `core` | The rules of `a`: what it remembers, when it forgets, and which command it offers |
| `syntax` | The parsers for Bash and PowerShell commands |
| `faux` | A small Unix in memory, the three stories, and the recorded answers |
| `demo` | The terminal in the browser, with parts of SerumUI |
| `context` | Prints what `a` knows after some commands. The recorder uses it. |
| `site` | The web page. `build.sh` writes it to `site/dist`. |
| `tools` | Records the answers, writes them as Blood code, and checks them |

Build and test the program. `get-blood.sh` and `get.sh` download fixed versions and check them:

```bash
bash ../packaging/blood/get-blood.sh ~/blood            # the compiler, about 150 MB. It also needs Clang and lld.
bash syntax/get.sh                                      # the C code of the parsers
export BLOOD_CPU=-fno-vectorize
blood build app.main --release -o ../target/blood/a     # a.exe on Windows
blood test app core syntax faux
cargo build --manifest-path ../checks/Cargo.toml        # the terminal checks are in Rust
cd .. && A_EXE=$PWD/target/blood/a bash packaging/checks.sh bash suggest-bash agent-bash
```

`BLOOD_CPU=-fno-vectorize` does two things. The program also runs on processors without AVX2. And it avoids an error in Clang 23.1.0 to 23.1.6, which can make wrong code for loops.

Build and test the browser demo:

```bash
export BLOOD_BIN=... BLOOD_SRC=... SERUM_SRC=...   # blood, its source, and the source of SerumUI
bash site/build.sh
"$BLOOD_BIN" test core faux
node site/serve.mjs site/dist 18431 &
python site/check.py chrome                        # needs Playwright; also msedge and firefox
```

The demo still needs Blood 0.0.25, because 0.0.28 has new browser files that `site/host.patch.mjs` does not fit. It has its own workspace, which `site/build.sh` makes in `vendor/work`. It copies four files from SerumUI. They are not in this repo, because SerumUI has no license file yet.

To record the answers again, start a real `a` and a model on Linux with `tools/record.py`. Then change `tools/recorded.json`, run `tools/answers.py`, and run `tools/check_answers.py`. The last one makes sure that each answer belongs to exactly its session.
