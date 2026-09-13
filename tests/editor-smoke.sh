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
# The gallery reads the history DB and the thumbnail cache; pin both so a
# developer's real captures never show up in the test.
export XDG_DATA_HOME="$HOME/.local/share" XDG_CACHE_HOME="$HOME/.cache"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CACHE_HOME"
# Broadway display :N listens on TCP 8080+N. A fixed number collides with a
# parallel CI job, a second copy of this test, or a developer who already has
# one running — and a collision must not look like a pass.
#
# Probing the port first is not sufficient and is actively misleading: two
# runs can both find it free before either binds, and then "the port is now
# occupied" means *somebody's* daemon is up, not ours. The daemon's own log is
# the only authoritative answer, so start it and read what it says.
PASS=0 FAIL=0
ok()  { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n     %s\n' "$1" "${2:-}"; }

BROADWAY=""
DISPLAY_NUM=""

start_broadway() {
    local candidates n i log
    if [[ -n ${BLITZER_BROADWAY_DISPLAY:-} ]]; then
        candidates="$BLITZER_BROADWAY_DISPLAY"
    else
        # Start somewhere random so concurrent runs rarely contend at all;
        # the log check below makes it correct even when they do.
        candidates="$(seq $((20 + RANDOM % 40)) 80) $(seq 20 59)"
    fi
    for n in $candidates; do
        log="$ROOT/broadwayd-$n.log"
        : > "$log"
        gtk4-broadwayd ":$n" > "$log" 2>&1 &
        local pid=$!
        for i in $(seq 1 20); do
            if grep -qiE 'address already in use|unable to listen' "$log"; then
                break
            fi
            kill -0 $pid 2>/dev/null || break
            # It stays quiet once it is up, so a live process with no error
            # after a moment is a working daemon.
            if ((i >= 4)); then
                BROADWAY=$pid
                DISPLAY_NUM=$n
                cp "$log" "$ROOT/broadwayd.log"
                return 0
            fi
            sleep 0.25
        done
        kill $pid 2>/dev/null
        wait $pid 2>/dev/null
    done
    return 1
}

trap '[[ -n $BROADWAY ]] && kill $BROADWAY 2>/dev/null; rm -rf "$ROOT"' EXIT

# gtk4-broadwayd exists (checked above), so failing to start it at all is a
# real failure, not a reason to skip: a silent skip would hide every
# regression this file guards against.
start_broadway || { echo "could not start gtk4-broadwayd on any display 20-80" >&2; exit 1; }
echo "broadway display :$DISPLAY_NUM (port $((8080 + DISPLAY_NUM)))"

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
BROADWAY_DISPLAY=":$DISPLAY_NUM" GDK_BACKEND=broadway GSK_RENDERER=cairo \
  "$EDITOR" "$ROOT/shot.png" > "$ROOT/editor.log" 2>&1 &
ED=$!
sleep 6
if kill -0 $ED 2>/dev/null; then
  ok "editor alive after construction"
else
  wait $ED; bad "editor alive after construction" "exited $? — $(head -20 "$ROOT/editor.log")"
fi
grep -qiE 'panicked|GLib-GObject-CRITICAL|Gtk-CRITICAL' "$ROOT/editor.log" \
  && bad "no critical warnings" "$(grep -iE 'panicked|CRITICAL' "$ROOT/editor.log" | head -5)" \
  || ok "no panics or GTK criticals"

kill -TERM $ED 2>/dev/null
for _ in $(seq 1 20); do kill -0 $ED 2>/dev/null || break; sleep 0.25; done
kill -0 $ED 2>/dev/null && { kill -9 $ED 2>/dev/null; bad "exits on SIGTERM"; } || ok "exits on SIGTERM"

# ---------------------------------------------------------------------------
# The capture-history gallery gets the same construction guard: it is a second
# window with its own CSS, its own icon names and a background load, none of
# which the editor window above exercises.
# ---------------------------------------------------------------------------

# gallery_case LABEL [editor args...] — start the editor, assert it constructs,
# survives, logs nothing alarming and exits on SIGTERM.
gallery_case() {
  local label="$1"; shift
  local log="$ROOT/gallery-${label//[^a-zA-Z0-9]/_}.log"
  BROADWAY_DISPLAY=":$DISPLAY_NUM" GDK_BACKEND=broadway GSK_RENDERER=cairo \
    "$EDITOR" "$@" > "$log" 2>&1 &
  local pid=$!
  sleep 6
  if kill -0 $pid 2>/dev/null; then
    ok "$label: alive after construction"
  else
    wait $pid; bad "$label: alive after construction" "exited $? — $(head -20 "$log")"
  fi
  grep -qiE 'panicked|GLib-GObject-CRITICAL|Gtk-CRITICAL' "$log" \
    && bad "$label: no critical warnings" "$(grep -iE 'panicked|CRITICAL' "$log" | head -5)" \
    || ok "$label: no panics or GTK criticals"
  # A typo in the tile CSS is silent at runtime; the parser is not.
  grep -qiE 'parsing error|Theme parser' "$log" \
    && bad "$label: CSS parses" "$(grep -iE 'parsing error|Theme parser' "$log" | head -5)" \
    || ok "$label: no CSS parse errors"
  kill -TERM $pid 2>/dev/null
  for _ in $(seq 1 20); do kill -0 $pid 2>/dev/null || break; sleep 0.25; done
  kill -0 $pid 2>/dev/null && { kill -9 $pid 2>/dev/null; bad "$label: exits on SIGTERM"; } || ok "$label: exits on SIGTERM"
}

echo "== gallery, empty history, no file argument (the status page)"
gallery_case "no-arg gallery"

# Seeding needs the schema, and the only honest source of it is blitzer-core:
# any `blitzer history` call creates the database. Without that binary the rows
# are skipped rather than testing against a hand-copied schema that can drift.
echo "== gallery with captures in the history (--gallery)"
if [[ -x "$BIN_DIR/blitzer" ]] && "$BIN_DIR/blitzer" history list >/dev/null 2>&1; then
  python3 - "$XDG_DATA_HOME/blitzer/history.db" "$ROOT/shot.png" "$XDG_CACHE_HOME/blitzer/thumbs" <<'SEED'
import os, shutil, sqlite3, sys, time
db_path, shot, thumbs = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(thumbs, exist_ok=True)
thumb = os.path.join(thumbs, "1.png")
shutil.copy(shot, thumb)          # a real PNG, so the tile decodes a texture
now = int(time.time())
here = os.path.dirname(shot)
rows = [
    # an image with a thumbnail, a video (icon + duration), a missing file
    (1, shot, "image", now - 120, 96, 96, 0, "Terminal", "foot", thumb),
    (2, os.path.join(here, "clip.mp4"), "video", now - 7200, 1920, 1080, 95000, "Recording", None, None),
    (3, os.path.join(here, "deleted.png"), "image", now - 900000, 800, 600, 0, "Gone", None, None),
]
db = sqlite3.connect(db_path)
db.executemany(
    "INSERT OR REPLACE INTO captures(id,path,kind,created_at,width,height,duration_ms,title,app_class,thumb_path)"
    " VALUES(?,?,?,?,?,?,?,?,?,?)", rows)
db.execute("INSERT OR IGNORE INTO tags(capture_id, tag) VALUES(1, 'work')")
db.commit()
db.close()
SEED
  ok "seeded 3 history rows (image with thumbnail, video, missing file)"
else
  printf '  \033[33mskip\033[0m %s\n' "history seeding (no blitzer binary in $BIN_DIR) — gallery runs against an empty DB"
fi
gallery_case "--gallery" --gallery

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
