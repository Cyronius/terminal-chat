# Writes the license texts of everything in the Blood program, 2026-12-31. Use: licenses.py <output> <Blood folder> <parser folder>
import pathlib, sys

out, blood, parsers = (pathlib.Path(p) for p in sys.argv[1:])
parts = [
    ("Blood 0.0.28: its standard library and the packages html, http, pty, schedule, tls, toml, ui.tokens and vt", blood / "LICENSE"),
    ("Third-party work in Blood 0.0.28", blood / "THIRD-PARTY-NOTICES.md"),
    ("Unicode data in Blood 0.0.28", blood / "UNICODE-LICENSE.txt"),
    ("tree-sitter 0.26.13", parsers / "tree-sitter-0.26.13/LICENSE"),
    ("Unicode code in tree-sitter 0.26.13", parsers / "tree-sitter-0.26.13/src/unicode/LICENSE"),
    ("tree-sitter-bash 0.25.1", parsers / "tree-sitter-bash-0.25.1/LICENSE"),
    ("tree-sitter-powershell 0.26.6", parsers / "tree-sitter-powershell-0.26.6/LICENSE"),
]
text = "The program `a` contains this open source work.\n"
for name, file in parts:
    body = file.read_text(encoding="utf-8").strip()
    assert len(body) > 500, f"{file} is too short"
    text += "\n" + "=" * 78 + f"\n- {name}\n\n{body}\n"
out.write_text(text, encoding="utf-8", newline="\n")
print(f"{len(parts)} texts, {len(text)} characters")
