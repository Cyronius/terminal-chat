#!/usr/bin/env bash
# Installs the Rust release, the Blood program over it, and the Rust release again. The settings must still work. 2026-12-31
# Only for a test computer. Use: return.sh <old installer> <new installer>
old=$1 new=$2 bad=0
work=$(mktemp -d)
[ "$OS" = Windows_NT ] && work=$(cygpath -m "$work")
export A_CONFIG_DIR=$work/config A_DATA_DIR=$work/data
need() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1"; echo "  now:    $2"; echo "  before: $3"; bad=1; fi; }
if [ "$OS" = Windows_NT ]; then
  a="$LOCALAPPDATA/Programs/a/a.exe"
  put() { MSYS2_ARG_CONV_EXCL='*' "$1" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART; }
  away() { MSYS2_ARG_CONV_EXCL='*' "$LOCALAPPDATA/Programs/a/unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART; }
  files() { cygpath -m "$LOCALAPPDATA/Programs/a"/[!u]*; }
else
  a=/usr/bin/a
  put() { pacman -U --noconfirm "$1" >/dev/null; }
  away() { pacman -R --noconfirm a-terminal >/dev/null; }
  files() { pacman -Qlq a-terminal | grep -v '/$'; }
fi
mkdir -p "$A_CONFIG_DIR"
cat > "$A_CONFIG_DIR/config.toml" <<'T'
last = "one"
allow = ["git push"]
deny = ["git reset"]

[profiles.one]
url = "http://127.0.0.1:9/v1"
model = "small"

[profiles.two]
command = ["echo", "hello"]

[mcp.tools]
command = ["no-such-server", "--here"]

[projects]
"/some/place" = ["echo hi"]
T
state() { "$a" @ </dev/null 2>&1; "$a" --permissions </dev/null 2>&1; grep -c 'no-such-server' "$A_CONFIG_DIR/config.toml"; }

put "$old"; need "the old program is installed" "$?" 0
first=$("$a" --version); echo "     $first"
"$a" @one </dev/null >/dev/null 2>&1
before=$(state); echo "$before" | sed 's/^/     /'
[[ $before == *@two*git\ reset*git\ push*echo\ hi* ]]; need "the old program reads the settings" "$?" 0
put "$new"; need "the new program goes over it" "$?" 0
second=$("$a" --version); echo "     $second"
[ "$first" != "$second" ]; need "the version changes" "$?" 0
mapfile -t list < <(files)
python "$(dirname "$0")/look.py" "${list[@]}"; need "no installed file names the computer that built it" "$?" 0
need "models, permissions and servers are the same after the update" "$(state)" "$before"
"$a" @two </dev/null >/dev/null 2>&1
"$a" @one </dev/null >/dev/null 2>&1
put "$old"; need "the old program goes over the new one" "$?" 0
need "the old version is back" "$("$a" --version)" "$first"
need "models, permissions and servers are the same after the return" "$(state)" "$before"
away; need "the program can be removed" "$?" 0
rm -rf "$work"
exit $bad
