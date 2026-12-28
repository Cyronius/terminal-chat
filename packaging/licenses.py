# Writes the license texts of all crates in the program. 2026-12-27
import json, pathlib, subprocess, sys

target = sys.argv[2]
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
todo, used = [meta["resolve"]["root"]], set()
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
used.discard(meta["resolve"]["root"])

texts, missing = {}, []
for p in sorted((packages[i] for i in used), key=lambda p: p["name"]):
    name = f'{p["name"]} {p["version"]} ({p["license"]})'
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and f.name.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE"))]
    if not files:
        missing.append(name)
    for f in files:
        texts.setdefault(f.read_text(encoding="utf-8", errors="replace").strip(), []).append(name)

with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as out:
    out.write("The program `a` contains these open source packages.\n")
    if missing:
        out.write("\nPackages without a license file of their own:\n" + "".join(f"- {m}\n" for m in missing))
    for text, names in texts.items():
        out.write("\n" + "=" * 78 + "\n" + "".join(f"- {n}\n" for n in names) + "\n" + text + "\n")
print(f"{len(used)} packages, {len(texts)} texts, {len(missing)} without a file: {', '.join(missing)}")
