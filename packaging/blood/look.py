# Lists the files of an installed package, and looks for paths of the computer that built it, 2026-12-31
import pathlib, re, sys

# A build computer can have more names, for example its user: look.py <folder or file>... -- <name>...
places, names = sys.argv[1:], []
if "--" in places:
    at = places.index("--")
    places, names = places[:at], places[at + 1:]
private = re.compile(rb"[A-Za-z]:[\\/]+(?:Users|a|code)[\\/]+[\w.-]+|/(?:home|__w|build|tmp/tmp)[./][\w./-]+" + b"".join(b"|" + re.escape(n.encode()) for n in names), re.I)
bad = 0
for place in map(pathlib.Path, places):
    for f in sorted(place.rglob("*")) if place.is_dir() else [place]:
        if f.is_file():
            data = f.read_bytes()
            print(f"{len(data):>10}  {f}")
            for text in {m.group() for d in (data, data.replace(b"\0", b"")) for m in private.finditer(d)}:
                print(f"            FAIL {text.decode(errors='replace')}")
                bad = 1
sys.exit(bad)
