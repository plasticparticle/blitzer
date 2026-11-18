#!/usr/bin/env bash
# Exercises scripts/blitzer-install against a fake HOME.
#
# The installer writes into the user's Hyprland config, so it is the one piece
# of blitzer that can silently do nothing: Omarchy 4 moved from bindings.conf
# to bindings.lua, and for a while the installer kept appending to a file
# nothing reads. These checks assert that it targets the layout the fake HOME
# presents, and that --remove reverses it.
#
# hyprctl, systemctl and blitzer are stubbed: a real run would reload the
# user's compositor and enable their daemon.
set -uo pipefail

SCRIPT="$(cd "$(dirname "$0")/.." && pwd)/scripts/blitzer-install"
[[ -x "$SCRIPT" ]] || { echo "no installer at $SCRIPT" >&2; exit 1; }

ROOT="$(mktemp -d)"
trap 'rm -rf "$ROOT"' EXIT
mkdir -p "$ROOT/bin"
for stub in hyprctl systemctl blitzer; do
  printf '#!/usr/bin/env bash\nexit 0\n' > "$ROOT/bin/$stub"
  chmod +x "$ROOT/bin/$stub"
done
export PATH="$ROOT/bin:$PATH"
export BLITZER_SHARE="$(dirname "$SCRIPT")"

PASS=0 FAIL=0
ok()  { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n     %s\n' "$1" "${2:-}"; }
has()    { if grep -qF "$3" "$2" 2>/dev/null; then ok "$1"; else bad "$1" "$2 lacks: $3"; fi; }
hasnt()  { if grep -qF "$3" "$2" 2>/dev/null; then bad "$1" "$2 still has: $3"; else ok "$1"; fi; }
absent() { if [[ -e "$2" ]]; then bad "$1" "$2 exists"; else ok "$1"; fi; }

# A fake HOME. With `lua`, it looks like Omarchy 4.
new_home() {
  export HOME="$ROOT/home-$1"
  rm -rf "$HOME"; mkdir -p "$HOME/.config/hypr"
  export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
  if [[ $1 == lua ]]; then
    echo 'require("hypr.bindings")' > "$HOME/.config/hypr/hyprland.lua"
    printf -- '-- my own bindings\no.bind("SUPER + G", "Game", "steam")\n' > "$HOME/.config/hypr/bindings.lua"
  fi
}

echo "== Omarchy 4 (Lua config)"
new_home lua
"$SCRIPT" >/dev/null 2>&1
LUA="$HOME/.config/hypr/bindings.lua"
has   "binds PRINT to blitzer"        "$LUA" 'o.bind("PRINT", "Screenshot", "blitzer capture --compat smart")'
has   "unbinds Omarchy's PRINT first" "$LUA" 'hl.unbind("PRINT")'
has   "sets the editor with hl.env"   "$LUA" 'hl.env("OMARCHY_SCREENSHOT_EDITOR", "blitzer-editor")'
has   "floats, pins, opaque editor"   "$LUA" 'o.window("^org\\.omarchy\\.Blitzer\\.Editor$", { float = true, center = true, pin = true, opacity = "1.0 override 1.0 override" })'
has   "keeps the user's own bindings" "$LUA" 'o.bind("SUPER + G", "Game", "steam")'
absent "writes no envs.conf"          "$HOME/.config/hypr/envs.conf"
absent "writes no bindings.conf"      "$HOME/.config/hypr/bindings.conf"

# Every o.bind must come after the unbind of the same key, or Omarchy's
# default wins and the whole block is a no-op.
if [[ $(grep -n 'hl.unbind("PRINT")' "$LUA" | cut -d: -f1) -lt $(grep -n 'o.bind("PRINT"' "$LUA" | cut -d: -f1) ]]; then
  ok "unbind precedes the rebind"
else
  bad "unbind precedes the rebind"
fi

before=$(cat "$LUA")
"$SCRIPT" >/dev/null 2>&1
[[ $(grep -c 'hl.unbind("PRINT")' "$LUA") -eq 1 ]] && ok "re-running does not duplicate the block" || bad "re-running does not duplicate the block" "$(grep -c 'hl.unbind' "$LUA") unbinds"
[[ "$before" == "$(cat "$LUA")" ]] && ok "re-running is idempotent" || bad "re-running is idempotent"

"$SCRIPT" --remove >/dev/null 2>&1
hasnt "--remove takes the block out"   "$LUA" 'blitzer capture'
has   "--remove keeps the user's own"  "$LUA" 'o.bind("SUPER + G", "Game", "steam")'

echo "== pre-4 Omarchy (.conf config)"
new_home conf
"$SCRIPT" >/dev/null 2>&1
CONF="$HOME/.config/hypr/bindings.conf"
has   "binds PRINT to blitzer"        "$CONF" 'bindd = , PRINT, Screenshot, exec, blitzer capture --compat smart'
has   "sets the editor in envs.conf"  "$HOME/.config/hypr/envs.conf" 'OMARCHY_SCREENSHOT_EDITOR,blitzer-editor'
absent "writes no bindings.lua"       "$HOME/.config/hypr/bindings.lua"

# A user line that merely ends in "# blitzer" must survive --remove.
echo 'env = SOMETHING,else  # blitzer' >> "$HOME/.config/hypr/envs.conf"
"$SCRIPT" --remove >/dev/null 2>&1
hasnt "--remove takes the block out"       "$CONF" 'blitzer capture'
hasnt "--remove drops the editor line"     "$HOME/.config/hypr/envs.conf" 'OMARCHY_SCREENSHOT_EDITOR'
has   "--remove spares look-alike lines"   "$HOME/.config/hypr/envs.conf" 'env = SOMETHING,else  # blitzer'

echo "== migrated install (block left in the old file)"
new_home lua
printf '# --- blitzer begin ---\nbindd = , PRINT, Screenshot, exec, blitzer capture --compat smart\n# --- blitzer end ---\n' > "$HOME/.config/hypr/bindings.conf"
"$SCRIPT" >/dev/null 2>&1
hasnt "stale .conf block is cleaned up" "$HOME/.config/hypr/bindings.conf" 'blitzer capture'
has   "and the Lua block is written"    "$HOME/.config/hypr/bindings.lua" 'blitzer capture --compat smart'

echo "== --shim"
new_home lua
"$SCRIPT" --shim >/dev/null 2>&1
for s in omarchy-capture-screenshot omarchy-capture-screenrecording omarchy-capture-text; do
  [[ -x "$HOME/.local/bin/$s" ]] && ok "installed $s" || bad "installed $s"
done
"$SCRIPT" --remove >/dev/null 2>&1
absent "--remove deletes the renamed OCR shim" "$HOME/.local/bin/omarchy-capture-text"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
