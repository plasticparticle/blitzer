#!/usr/bin/env bash
# Exercises org.omarchy.Blitzer over a private session bus.
# Run as: dbus-run-session -- tests/dbus-integration.sh [target-dir]
set -uo pipefail

BIN_DIR="$(cd "${1:-target/debug}" && pwd)"
ROOT="$(mktemp -d)"
export HOME="$ROOT/home" XDG_RUNTIME_DIR="$ROOT/run"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$ROOT/bin"
# Isolate every per-user location, not just HOME: desktop sessions export
# XDG_*_HOME, and without this the test writes to the real history database.
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_CACHE_HOME="$HOME/.cache" XDG_STATE_HOME="$HOME/.local/state"
unset XDG_PICTURES_DIR XDG_VIDEOS_DIR || true
export PATH="$ROOT/bin:$PATH"

PASS=0 FAIL=0
ok()  { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n     %s\n' "$1" "${2:-}"; }
check(){ if [[ "$2" == *"$3"* ]]; then ok "$1"; else bad "$1" "wanted $3, got ${2:0:300}"; fi; }
bus() { busctl --user "$@" 2>&1; }

cat > "$ROOT/bin/gpu-screen-recorder" <<'EOF'
#!/usr/bin/env bash
out=""; while [[ $# -gt 0 ]]; do case "$1" in -o) out="$2"; shift;; esac; shift; done
echo started > "$out"
trap 'echo video > "$out"; exit 0' INT TERM
while true; do sleep 0.2; done
EOF
cat > "$ROOT/bin/pkill" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
chmod +x "$ROOT"/bin/*

# Only the stubs on the daemon's PATH, so "Capture reports missing tool" holds
# on a machine that has grim, slurp or blitzer-overlay installed.
PATH="$ROOT/bin" "$BIN_DIR/blitzer-daemon" > "$ROOT/daemon.log" 2>&1 &
DAEMON=$!
trap 'kill $DAEMON 2>/dev/null; rm -rf "$ROOT"' EXIT
for _ in $(seq 1 40); do bus status org.omarchy.Blitzer >/dev/null 2>&1 && break; sleep 0.25; done

intro=$(bus introspect org.omarchy.Blitzer /org/omarchy/Blitzer)
for iface in Capture Record History Pin; do
  check "interface $iface" "$intro" "org.omarchy.Blitzer.$iface"
done
check "StateChanged signal"  "$intro" '.StateChanged'
check "CaptureDone signal"   "$intro" '.CaptureDone'
check "State property"       "$intro" '.State'
check "Waybar property"      "$intro" '.Waybar'
check "idle at rest"         "$(bus get-property org.omarchy.Blitzer /org/omarchy/Blitzer org.omarchy.Blitzer.Record State)" '"idle"'

# Signals must reach subscribers when the CLI changes state out-of-band.
(timeout 12 busctl --user monitor org.omarchy.Blitzer > "$ROOT/signals.log" 2>/dev/null) &
MON=$!
sleep 0.5
"$BIN_DIR/blitzer" record start -g "0,0 320x240" --no-notify --json >/dev/null
check "recording via property" "$(bus get-property org.omarchy.Blitzer /org/omarchy/Blitzer org.omarchy.Blitzer.Record State)" '"recording"'
"$BIN_DIR/blitzer" record stop --json >/dev/null
wait $MON 2>/dev/null
check "StateChanged emitted"   "$(cat "$ROOT/signals.log")" 'StateChanged'
check "PropertiesChanged"      "$(cat "$ROOT/signals.log")" 'PropertiesChanged'

check "History.List"           "$(bus call org.omarchy.Blitzer /org/omarchy/Blitzer org.omarchy.Blitzer.History List u 5)" 'screenrecording-'
check "Pin.List empty"         "$(bus call org.omarchy.Blitzer /org/omarchy/Blitzer org.omarchy.Blitzer.Pin List)" 'au 0'
check "Capture reports missing tool" "$(bus call org.omarchy.Blitzer /org/omarchy/Blitzer org.omarchy.Blitzer.Capture Capture 'a{sv}' 1 mode s region)" 'not found'

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
