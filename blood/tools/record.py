# Records real answers of `a` for the web demo, on Linux, from cases on stdin, 2026-12-28.
import json, os, re, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
exe, port = sys.argv[1:3]
SHOP = {"README.md": "# Shop\n", "report.py": "import csv, sys\n", "data/sales.csv": "date,item,amount\n"}
def record(case):
    with tempfile.TemporaryDirectory() as t:
        # `a` accepts a session that belongs to one of its parents.
        s = f"{t}/a-session-{os.getpid()}"
        for p in (s, f"{t}/cfg", f"{t}/home/shop/data"): os.makedirs(p)
        for n, x in SHOP.items(): open(f"{t}/home/shop/{n}", "w").write(x)
        open(f"{s}/context", "w").write(case["context"])
        open(f"{t}/cfg/config.toml", "w").write(f'last = "ornith-1.5-9b"\nstartup = false\n[profiles."ornith-1.5-9b"]\nurl = "http://127.0.0.1:{port}/v1"\nmodel = "ornith"\nstart = ["llama-server"]\n')
        cwd = "/home/you" if case["scene"] == "disk" else "/home/you/shop"
        box = ["bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--bind", t, t, "--tmpfs", "/home", "--bind", f"{t}/home", "/home/you", "--ro-bind", exe, "/home/a", "--chdir", cwd]
        env = {"PATH": "/usr/bin:/bin", "HOME": "/home/you", "USER": "you", "LANG": "C.UTF-8", "A_SESSION": s, "A_SHELL_PATH": "/usr/bin/bash", "A_CONFIG_DIR": f"{t}/cfg"}
        try: r = subprocess.run(box + ["/home/a", *([case["question"]] if case["question"] else [])], env=env, capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL)
        except subprocess.TimeoutExpired: return json.dumps({**case, "answer": "", "notes": "no answer in 60 seconds", "offer": "", "code": 1})
        clean = lambda x: re.sub(r"\x1b\[[0-9;?]*[A-Za-z]|\r", "", x)
        offer = open(f"{s}/suggest").read() if os.path.exists(f"{s}/suggest") else ""
        return json.dumps({**case, "answer": clean(r.stdout).strip(), "notes": clean(r.stderr).strip()[-300:], "offer": offer, "code": r.returncode})
with ThreadPoolExecutor(3) as pool:
    for line in pool.map(record, json.load(sys.stdin)): print(line, flush=True)
