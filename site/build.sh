# Draws the GIF in site/public from the recorded session, 2026-12-28. FONT=<Cascadia Mono .ttf> bash site/build.sh
set -euo pipefail
cd "$(dirname "$0")/.."
t=$(mktemp -d); trap 'rm -r "$t"' EXIT
cargo run -q --offline --example screens < site/session.json > "$t/screens.json"
python -I site/gif.py "$t/screens.json" "$FONT" site/public
