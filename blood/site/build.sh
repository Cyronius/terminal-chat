# Builds the web page with the demo into site/dist, 2026-12-28.
# Needs Blood 0.0.25 with its source, and the source of SerumUI: BLOOD_BIN, BLOOD_SRC, SERUM_SRC.
set -euo pipefail
cd "$(dirname "$0")/.."
# Its own workspace, so that the program builds without SerumUI.
work=vendor/work
rm -rf "$work"
mkdir -p "$work/vendor/serumui/src/components" site/dist/demo
cp -r core faux demo site/workspace.blood site/package.lock "$work/"
cp "$SERUM_SRC/package.blood" "$work/vendor/serumui/"
cp "$SERUM_SRC"/src/{tokens,theme}.blood "$work/vendor/serumui/src/"
cp "$SERUM_SRC"/src/components/{tabs,button}.blood "$work/vendor/serumui/src/components/"
(cd "$work" && "$BLOOD_BIN" build demo --cdylib --target wasm32-unknown-unknown --opt z -o surface.wasm)
cp "$work/surface.wasm" site/dist/demo/
cp "$BLOOD_SRC"/pkg/ui/web/js/{abi,trap,host,window,render,editor}.js site/dist/demo/
cp "$BLOOD_SRC/pkg/ui/linux/shaders.wgsl.inc" site/dist/demo/ui.wgsl
node site/host.patch.mjs site/dist/demo
cp site/index.html site/page.css site/page.js site/dist/
