# Checks that each recorded answer in a story was given to exactly this session, 2026-12-28. Argument: the built context program.
import json, pathlib, subprocess, sys
R = {r["name"]: r for r in json.load(open(pathlib.Path(__file__).parent / "recorded.json", encoding="utf-8"))}
STORIES = {
    "script": ["python report.py", "MISSING", "find / -name sales.csv 2>/dev/null", "FOUND", "cd data && python ../report.py", "REPORT_OK"],
    "disk": ["df -h", "FULL", "du -ah / | sort -rh | head -20", "BIG_FILES", "rm -v /home/you/shop/debug.log", "df -h", "FREED"],
    "push": ["git push", "REJECTED", "git pull --rebase origin main", "REBASED", "git push", "PUSHED"],
}
bad = 0
for scene, steps in STORIES.items():
    done = []
    for step in steps:
        if step not in R: done.append(step); continue
        r = R[step]
        known = subprocess.run([sys.argv[1], scene, *done], capture_output=True, check=True).stdout.decode()
        same = known.strip() == r["context"].strip()
        bad += not same
        print("same" if same else "DIFFERENT", scene, step)
        if not same:
            k, c = known.splitlines(), r["context"].splitlines()
            print(next(((x, y) for x, y in zip(k, c) if x != y), (len(k), len(c))))
        done.append(("a '%s'" % r["question"] if r["question"] else "a") + "\nornith-1.5-9b: " + r["answer"])
sys.exit(bad > 0)
