#!/usr/bin/env bash
# Starts blitzer-editor against a display-free GDK backend (broadway) and
# asserts that it constructs its window and survives.
#
# This is not an interaction test — nothing clicks anything. It guards the
# failure mode that GTK code written without a display is most prone to:
# panicking or exiting during construction (a bad icon name, a CSS parse
# error, a widget parented twice, a missing template). Everything past
# construction still needs a human on real hardware.
set -uo pipefail

BIN_DIR="$(cd "${1:-target/debug}" && pwd)"
EDITOR="$BIN_DIR/blitzer-editor"
[[ -x "$EDITOR" ]] || { echo "no blitzer-editor at $EDITOR — cargo build first" >&2; exit 1; }
command -v gtk4-broadwayd >/dev/null || { echo "gtk4-broadwayd not installed — skipping" >&2; exit 0; }

ROOT="$(mktemp -d)"
export HOME="$ROOT/home" XDG_RUNTIME_DIR="$ROOT/run"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
# Isolate every per-user location, not just HOME: desktop sessions export
# XDG_*_HOME, and without this the test writes to the real history database.
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_CACHE_HOME="$HOME/.cache" XDG_STATE_HOME="$HOME/.local/state"
unset XDG_PICTURES_DIR XDG_VIDEOS_DIR || true
DISPLAY_NUM=${BLITZER_BROADWAY_DISPLAY:-7}

PASS=0 FAIL=0
ok()  { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n     %s\n' "$1" "${2:-}"; }

gtk4-broadwayd ":$DISPLAY_NUM" > "$ROOT/broadwayd.log" 2>&1 &
BROADWAY=$!
trap 'kill $BROADWAY 2>/dev/null; rm -rf "$ROOT"' EXIT
sleep 2
kill -0 $BROADWAY 2>/dev/null || { echo "broadwayd did not start: $(cat "$ROOT/broadwayd.log")" >&2; exit 0; }

# A real PNG for the editor to open, generated the same way the golden tests do.
python3 - "$ROOT/shot.png" <<'PY'
import struct, sys, zlib
w = h = 96
raw = b''.join(b'\x00' + b''.join(bytes([(x*2) % 256, (y*2) % 256, 160, 255]) for x in range(w)) for y in range(h))
def chunk(t, d):
    c = t + d
    return struct.pack('>I', len(d)) + c + struct.pack('>I', zlib.crc32(c))
open(sys.argv[1], 'wb').write(
    b'\x89PNG\r\n\x1a\n'
    + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
    + chunk(b'IDAT', zlib.compress(raw))
    + chunk(b'IEND', b''))
PY

echo "== headless export (no display needed)"
"$EDITOR" "$ROOT/shot.png" --export "$ROOT/exported.png" > "$ROOT/export.log" 2>&1
[[ $? -eq 0 && -s "$ROOT/exported.png" ]] && ok "--export writes a PNG and exits 0" || bad "--export" "$(cat "$ROOT/export.log")"

echo "== window construction under broadway"
BROADWAY_DISPLAY=":$DISPLAY_NUM" GDK_BACKEND=broadway GSK_RENDERER=cairo BLITZER_EDITOR_TRACE=1 \
  "$EDITOR" "$ROOT/shot.png" > "$ROOT/editor.log" 2>&1 &
ED=$!
sleep 6
if kill -0 $ED 2>/dev/null; then
  ok "editor alive after construction"
else
  wait $ED; bad "editor alive after construction" "exited $? — $(head -20 "$ROOT/editor.log")"
fi
# Staying alive is not enough: the UI state was once dropped right after
# construction, which left a mapped window whose canvas never painted.
grep -q 'canvas painted 96x96' "$ROOT/editor.log" \
  && ok "canvas paints the image" \
  || bad "canvas paints the image" "no paint trace — $(head -5 "$ROOT/editor.log")"
grep -qiE 'panicked|GLib-GObject-CRITICAL|Gtk-CRITICAL' "$ROOT/editor.log" \
  && bad "no critical warnings" "$(grep -iE 'panicked|CRITICAL' "$ROOT/editor.log" | head -5)" \
  || ok "no panics or GTK criticals"

kill -TERM $ED 2>/dev/null
for _ in $(seq 1 20); do kill -0 $ED 2>/dev/null || break; sleep 0.25; done
kill -0 $ED 2>/dev/null && { kill -9 $ED 2>/dev/null; bad "exits on SIGTERM"; } || ok "exits on SIGTERM"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
