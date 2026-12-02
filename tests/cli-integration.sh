#!/usr/bin/env bash
# End-to-end CLI test that runs without a compositor.
#
# Real Wayland capture cannot be exercised in CI, so the external tools blitzer
# drives (grim, slurp, gpu-screen-recorder, wl-copy, pkill) are replaced with
# stubs that record how they were invoked. What this actually verifies:
# argument construction, the recording state machine and its signals, history,
# the .blitz render path, --json shapes and exit codes.
#
# Usage: tests/cli-integration.sh [path-to-target-dir]   (default: ./target/debug)
# No `set -e`: every check should run even after a failure; the exit code
# comes from the failure count at the end.
set -uo pipefail

BIN_DIR="$(cd "${1:-target/debug}" && pwd)"
BLITZER="$BIN_DIR/blitzer"
[[ -x "$BLITZER" ]] || { echo "no blitzer binary at $BLITZER — cargo build first" >&2; exit 1; }

ROOT="$(mktemp -d)"
trap 'rm -rf "$ROOT"' EXIT
export HOME="$ROOT/home" XDG_RUNTIME_DIR="$ROOT/run"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$ROOT/bin"
# Isolate every per-user location, not just HOME: desktop sessions export
# XDG_*_HOME, and without this the test writes to the real history database.
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_CACHE_HOME="$HOME/.cache" XDG_STATE_HOME="$HOME/.local/state"
unset XDG_PICTURES_DIR XDG_VIDEOS_DIR || true
export PATH="$ROOT/bin:$PATH"
unset HYPRLAND_INSTANCE_SIGNATURE WAYLAND_DISPLAY OMARCHY_SCREENSHOT_DIR OMARCHY_SCREENRECORD_DIR || true
# Pin the selector to the stubbed slurp. With the default `auto`, an installed
# blitzer-overlay on PATH (e.g. /usr/bin from the package) is preferred, needs a
# compositor, and every capture check fails.
mkdir -p "$HOME/.config/blitzer"
printf '[capture]\noverlay = "slurp"\n' > "$HOME/.config/blitzer/config.toml"

PASS=0 FAIL=0
ok()   { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad()  { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n' "$1"; [[ -n ${2:-} ]] && printf '       %s\n' "$2"; }
check(){ if [[ "$2" == *"$3"* ]]; then ok "$1"; else bad "$1" "expected to contain: $3 — got: ${2:0:400}"; fi; }
# `blitzer … | grep` would trip pipefail on the (expected) nonzero exit, so
# capture first and match on the text.
fails_with(){ local out; out=$("${@:3}" 2>/dev/null); local rc=$?; if [[ $out == *"$2"* ]]; then ok "$1"; else bad "$1" "rc=$rc out=${out:0:200}"; fi; }
exits(){ local want=$1 name=$2; shift 2; "$@" >/dev/null 2>&1; local rc=$?; [[ $rc -eq $want ]] && ok "$name" || bad "$name" "exit $rc, wanted $want"; }

# ---------------------------------------------------------------- stubs
cat > "$ROOT/bin/grim" <<'EOF'
#!/usr/bin/env bash
echo "grim $*" >> "$XDG_RUNTIME_DIR/grim.log"
out="${!#}"; geom=""
while [[ $# -gt 0 ]]; do case "$1" in -g) geom="$2"; shift;; esac; shift; done
w=64; h=48
[[ $geom =~ ([0-9]+)x([0-9]+) ]] && { w=${BASH_REMATCH[1]}; h=${BASH_REMATCH[2]}; }
# Minimal valid P6 PPM, converted by whatever reads it.
if [[ $out == *.ppm || $* == *"-t ppm"* ]]; then
  { printf 'P6\n%d %d\n255\n' "$w" "$h"; head -c $((w*h*3)) /dev/zero; } > "$out"
else
  python3 -c "
import struct,zlib,sys
w,h=$w,$h
raw=b''.join(b'\x00'+b''.join(bytes([(x*4)%256,(y*4)%256,128,255]) for x in range(w)) for y in range(h))
def chunk(t,d):
    c=t+d
    return struct.pack('>I',len(d))+c+struct.pack('>I',zlib.crc32(c))
png=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',w,h,8,6,0,0,0))+chunk(b'IDAT',zlib.compress(raw))+chunk(b'IEND',b'')
open('$out','wb').write(png)
"
fi
EOF
cat > "$ROOT/bin/slurp" <<'EOF'
#!/usr/bin/env bash
cat > "$XDG_RUNTIME_DIR/slurp.stdin"
echo "slurp $*" >> "$XDG_RUNTIME_DIR/slurp.log"
echo "${BLITZER_TEST_SELECTION:-10,20 300x200}"
EOF
cat > "$ROOT/bin/wl-copy" <<'EOF'
#!/usr/bin/env bash
echo "wl-copy $*" >> "$XDG_RUNTIME_DIR/wl-copy.log"
cat > "$XDG_RUNTIME_DIR/clipboard.bin"
EOF
cat > "$ROOT/bin/pkill" <<'EOF'
#!/usr/bin/env bash
echo "pkill $*" >> "$XDG_RUNTIME_DIR/pkill.log"
EOF
# Omarchy 4's bar IPC: logged, so the refresh is checked and the bar of the
# developer's own session is never poked.
cat > "$ROOT/bin/omarchy-shell" <<'EOF'
#!/usr/bin/env bash
echo "omarchy-shell $*" >> "$XDG_RUNTIME_DIR/omarchy-shell.log"
EOF
cat > "$ROOT/bin/gpu-screen-recorder" <<'EOF'
#!/usr/bin/env bash
echo "gsr $*" >> "$XDG_RUNTIME_DIR/gsr.log"
out=""; while [[ $# -gt 0 ]]; do case "$1" in -o) out="$2"; shift;; esac; shift; done
echo "started" > "$out"
trap 'echo "video" > "$out"; exit 0' INT TERM
trap 'echo paused >> "$XDG_RUNTIME_DIR/gsr.log"' USR2
while true; do sleep 0.2; done
EOF
chmod +x "$ROOT"/bin/*

echo "== capture"
out=$("$BLITZER" capture region --json)
check "capture succeeds"           "$out" '"ok":true'
check "capture copies"             "$out" '"copied":true'
check "geometry from slurp"        "$out" '"geometry":{"h":200,"w":300,"x":10,"y":20}'
png=$(python3 -c "import json,sys;print(json.loads(sys.argv[1]).get('path',''))" "$out")
[[ -f $png ]] && ok "png written: $(basename "$png")" || bad "png written"
[[ $(basename "$png") =~ ^screenshot-[0-9]{4}-[0-9]{2}-[0-9]{2}_[0-9]{2}-[0-9]{2}-[0-9]{2}\.png$ ]] \
  && ok "Omarchy filename convention" || bad "filename convention" "$(basename "$png")"
check "grim got the geometry"      "$(cat "$XDG_RUNTIME_DIR/grim.log")" '-g 10,20 300x200'
check "clipboard is the png"       "$(od -An -tx1 -N4 "$XDG_RUNTIME_DIR/clipboard.bin" | tr -d ' \n')" '89504e47'

out=$("$BLITZER" capture region --no-save --json)
check "copy-only leaves no file"   "$out" '"copied":true'
p=$(python3 -c "import json,sys;print(json.loads(sys.argv[1]).get('path','/nonexistent'))" "$out")
[[ ! -f $p ]] && ok "temporary capture removed" || bad "temporary capture removed"

out=$("$BLITZER" capture region -g "1,2 30x40" --json)
check "explicit geometry skips slurp" "$out" '"geometry":{"h":40,"w":30,"x":1,"y":2}'

echo "== unsaved captures"
cat > "$ROOT/bin/fake-editor" <<'EOF'
#!/usr/bin/env bash
echo "$*" > "$XDG_RUNTIME_DIR/editor.args"
EOF
chmod +x "$ROOT/bin/fake-editor"
cp "$HOME/.config/blitzer/config.toml" "$ROOT/config.saved"
printf '[capture]\noverlay = "slurp"\nactions = ["notify", "edit"]\n[paths]\nscreenshots = "%s/shots"\n' "$ROOT" > "$HOME/.config/blitzer/config.toml"
out=$(BLITZER_EDITOR_BIN="$ROOT/bin/fake-editor" "$BLITZER" capture --compat smart --json)
for _ in $(seq 20); do [[ -s $XDG_RUNTIME_DIR/editor.args ]] && break; sleep 0.1; done
check "PRINT follows capture.actions"   "$out" '"copied":false'
check "nothing is saved"                "$out" '"saved":false'
check "nothing enters the history"      "$out" '"history_id":null'
check "the editor gets a draft"         "$(cat "$XDG_RUNTIME_DIR/editor.args")" "--draft-target $ROOT/shots/screenshot-"
p=$(python3 -c "import json,sys;print(json.loads(sys.argv[1]).get('path','/nonexistent'))" "$out")
[[ -f $p && $p == "$XDG_RUNTIME_DIR"/* ]] && ok "the draft is left for the editor" || bad "the draft is left for the editor" "$p"
[[ ! -d $ROOT/shots ]] && ok "the screenshot folder is untouched" || bad "the screenshot folder is untouched"
out=$(BLITZER_EDITOR_BIN="$ROOT/bin/no-such-editor" "$BLITZER" capture --compat smart --json)
check "no editor: the shot is kept"     "$out" '"saved":true'
ls "$ROOT"/shots/screenshot-*.png >/dev/null 2>&1 && ok "in the configured folder" || bad "in the configured folder" "$out"
rm -f "$XDG_RUNTIME_DIR/editor.args"
out=$(BLITZER_EDITOR_BIN="$ROOT/bin/fake-editor" "$BLITZER" capture region --no-save --json)
check "--no-save copies"                "$out" '"copied":true'
check "--no-save opens no editor"       "$out" '"edited":false'
check "--no-save saves nothing"         "$out" '"saved":false'
cp "$ROOT/config.saved" "$HOME/.config/blitzer/config.toml"

echo "== compat"
out=$("$BLITZER" capture --compat windows copy --dry-run --json)
check "compat windows→pick"        "$out" '"mode":"pick"'
check "compat copy→clipboard only" "$out" '"actions":["copy"]'
out=$("$BLITZER" capture --compat fullscreen --dry-run --json)
check "compat fullscreen→output"   "$out" '"mode":"output"'

echo "== record"
check "start does not confuse the compat parser" "$("$BLITZER" record start region --dry-run --json)" '"mode":"region"'
out=$("$BLITZER" record start -g "0,0 640x480" --json --no-notify)
check "record starts"              "$out" '"ok":true'
mp4=$(python3 -c "import json,sys;print(json.loads(sys.argv[1]).get('final_path',''))" "$out")
check "gsr region argument"        "$(cat "$XDG_RUNTIME_DIR/gsr.log")" '-w 640x480+0+0'
check "gsr omarchy flags"          "$(cat "$XDG_RUNTIME_DIR/gsr.log")" '-fm cfr -fallback-cpu-encoding yes'
check "waybar signalled"           "$(cat "$XDG_RUNTIME_DIR/pkill.log")" '-RTMIN+8 waybar'
check "quickshell bar refreshed"   "$(cat "$XDG_RUNTIME_DIR/omarchy-shell.log")" '-q omarchy.indicators refresh'
exits 0 "--status: 0 while recording" "$BLITZER" record --compat --status
check "status is recording"        "$("$BLITZER" record status --json)" '"state":"recording"'
check "waybar payload"             "$("$BLITZER" record status --json)" '"class":"recording"'
fails_with "second start refused" already_recording "$BLITZER" record start -g "0,0 10x10" --json
check "pause"                      "$("$BLITZER" record pause --json)" '"paused":true'
check "resume"                     "$("$BLITZER" record resume --json)" '"paused":false'
out=$("$BLITZER" record stop --json)
check "record stops"               "$out" '"action":"stop"'
[[ -f $mp4 ]] && ok "video written" || bad "video written"
check "idle after stop"            "$("$BLITZER" record status --json)" '"state":"idle"'
fails_with "stop when idle errors" not_recording "$BLITZER" record stop --json
exits 1 "--stop-recording exits nonzero when idle" "$BLITZER" record --compat --stop-recording
exits 1 "--status: 1 when idle, starts nothing" "$BLITZER" record --compat --status
check "still idle after --status"  "$("$BLITZER" record status --json)" '"state":"idle"'
check "--fullscreen records the output" "$("$BLITZER" record --compat --fullscreen --dry-run --json)" '"mode":"output"'

echo "== history"
check "history lists both"         "$("$BLITZER" history --json -n 20)" "$(basename "$mp4")"
id=$(python3 -c "import json,sys;e=json.load(sys.stdin)['entries'];print(e[0]['id'] if e else 0)" <<<"$("$BLITZER" history --json -n 1)")
"$BLITZER" history tag "$id" invoice --json >/dev/null
check "tag then search"            "$("$BLITZER" history search invoice --json)" '"tags":["invoice"]'
check "search miss is empty"       "$("$BLITZER" history search zzzznope --json)" '"entries":[]'

echo "== editor render path"
blitz="${png%.png}.blitz"
python3 - "$png" "$blitz" <<'PY'
import json, sys, os
png, blitz = sys.argv[1], sys.argv[2]
json.dump({
  "blitz": 1,
  "source": {"path": os.path.basename(png), "width": 300, "height": 200},
  "canvas": {"padding": 8.0, "radius": 6.0, "background": "#1e1e2e"},
  "layers": [
    {"id": "l1", "kind": "arrow", "from": [10, 10], "to": [120, 90], "stroke": {"color": "#ff5555", "width": 5}},
    {"id": "l2", "kind": "pixelate", "rect": {"x": 20, "y": 120, "w": 100, "h": 30}, "block": 8},
    {"id": "l3", "kind": "unknown-future-shape", "whatever": True}
  ]}, open(blitz, "w"))
PY
out=$("$BLITZER" edit "$blitz" --export "$ROOT/export.png" --json)
check "renders .blitz"             "$out" '"layers":3'
[[ -f $ROOT/export.png ]] && ok "flattened png written" || bad "flattened png written"
python3 -c "
import struct,sys
d=open('$ROOT/export.png','rb').read()
assert d[:8]==b'\x89PNG\r\n\x1a\n'
w,h=struct.unpack('>II',d[16:24])
assert (w,h)==(316,216), (w,h)
print('  \033[32mok\033[0m   crop+padding size %dx%d'%(w,h))
" || bad "export dimensions"

echo "== misc"
check "doctor json"                "$("$BLITZER" doctor --json)" '"verb":"doctor"'
check "theme falls back"           "$("$BLITZER" theme --json)" '"source":"builtin"'
check "menu entries"               "$("$BLITZER" menu-entries --json)" '"exec":"blitzer capture region"'
fails_with "bad mode → usage error" '"code":"usage"' "$BLITZER" capture nonsense --json
exits 2 "usage exit code 2" "$BLITZER" capture nonsense
rm -f "$ROOT/bin/slurp"
# Only the stubs on PATH: a slurp or blitzer-overlay installed on the host
# would otherwise satisfy the lookup this checks for.
fails_with "missing tool reported" '"code":"tool_missing"' env PATH="$ROOT/bin" "$BLITZER" capture region --json
exits 4 "tool_missing exit code 4" env PATH="$ROOT/bin" "$BLITZER" capture region

echo
printf '%d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
