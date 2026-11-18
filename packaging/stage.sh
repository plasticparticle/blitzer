#!/bin/bash
# Installs blitzer's files into a staging root, laid out as they go on disk.
#
#   packaging/stage.sh DESTDIR [TARGET_DIR]
#
# DESTDIR     the root to install into (makepkg's $pkgdir, a .deb or .rpm
#             build root, a tarball tree)
# TARGET_DIR  where `cargo build --release` put the binaries
#             (default: target/release)
#
# Run from the repository root. Every package format calls this, so the file
# list lives in one place and the formats cannot drift apart.
set -euo pipefail

dest=${1:?usage: stage.sh DESTDIR [TARGET_DIR]}
bin_dir=${2:-target/release}
[[ -f Cargo.toml && -d packaging ]] || { echo "stage.sh: run from the repository root" >&2; exit 2; }

for bin in blitzer blitzer-daemon blitzer-overlay blitzer-editor blitzer-pin blitzer-cam; do
  install -Dm755 "$bin_dir/$bin" "$dest/usr/bin/$bin"
done
install -Dm755 scripts/blitzer-install "$dest/usr/bin/blitzer-install"

install -Dm644 packaging/blitzer.desktop "$dest/usr/share/applications/blitzer.desktop"
install -Dm644 packaging/org.omarchy.Blitzer.metainfo.xml "$dest/usr/share/metainfo/org.omarchy.Blitzer.metainfo.xml"
install -Dm644 packaging/org.omarchy.Blitzer.service "$dest/usr/share/dbus-1/services/org.omarchy.Blitzer.service"
install -Dm644 packaging/blitzer-daemon.service "$dest/usr/lib/systemd/user/blitzer-daemon.service"
install -Dm644 packaging/blitzer.svg "$dest/usr/share/icons/hicolor/scalable/apps/blitzer.svg"

install -Dm644 config/default.toml "$dest/usr/share/blitzer/config.toml"
for shim in omarchy-capture-screenshot omarchy-capture-screenrecording omarchy-capture-text; do
  install -Dm755 "scripts/$shim" "$dest/usr/share/blitzer/compat/$shim"
done
# Omarchy 4 renamed the command; ship the old name too so a pre-4 install keeps working.
install -Dm755 scripts/omarchy-capture-text "$dest/usr/share/blitzer/compat/omarchy-capture-text-extraction"
install -Dm644 scripts/bindings.lua "$dest/usr/share/blitzer/bindings.lua"
install -Dm644 scripts/bindings.conf "$dest/usr/share/blitzer/bindings.conf"
install -Dm644 scripts/omarchy-menu-extension.sh "$dest/usr/share/blitzer/omarchy-menu-extension.sh"
install -Dm644 scripts/waybar-module.jsonc "$dest/usr/share/blitzer/waybar-module.jsonc"

install -Dm644 LICENSE "$dest/usr/share/licenses/blitzer/LICENSE"
install -Dm644 README.md "$dest/usr/share/doc/blitzer/README.md"
install -Dm644 ARCHITECTURE.md "$dest/usr/share/doc/blitzer/ARCHITECTURE.md"
install -Dm644 docs/DBUS.md "$dest/usr/share/doc/blitzer/DBUS.md"
