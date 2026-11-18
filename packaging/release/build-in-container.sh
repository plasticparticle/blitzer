#!/bin/bash
# Builds one family of packages inside a container of the distribution it is
# for. Started by packaging/release.sh; not meant to be run by hand.
#
#   build-in-container.sh arch|deb|rpm
#
# Mounts:   /out    the release directory, holding the source tarball and
#                   receiving the packages
#           /cache  a per-family volume for cargo, rustup and build output
# Env:      VERSION, HOST_UID, HOST_GID, SKIP_TESTS, MAINTAINER, URL
#
# Each family is built on the oldest release it supports, because a binary
# runs on distributions with the same or a newer glibc, never an older one.
set -euo pipefail

kind=${1:?arch|deb|rpm}
: "${VERSION:?}" "${HOST_UID:?}" "${HOST_GID:?}" "${MAINTAINER:?}" "${URL:?}"
SKIP_TESTS=${SKIP_TESTS:-0}
tarball=/out/blitzer-$VERSION.tar.gz
FEATURES="blitzer/ocr blitzer/redact blitzer/scroll"
SUMMARY="Screenshot, annotation and screen recording for Omarchy/Hyprland (Wayland)"

say() { printf '\033[1;34m[%s]\033[0m %s\n' "$kind" "$*"; }

# Runs a noisy command silently, but shows everything it said if it fails.
quiet() {
  local log
  log=$(mktemp)
  if ! "$@" >"$log" 2>&1; then
    printf '\033[1;31m[%s] failed:\033[0m %s\n' "$kind" "$*" >&2
    tail -n 40 "$log" >&2
    exit 1
  fi
  rm -f "$log"
}

# Everything written to /out ends up owned by the user who ran the release.
hand_back() { chown -R "$HOST_UID:$HOST_GID" /out 2>/dev/null || true; }
trap hand_back EXIT

# ---------------------------------------------------------------- toolchain

install_deps() {
  case $kind in
    arch)
      quiet pacman -Syu --noconfirm --needed base-devel git rust gtk4 libadwaita sqlite libxkbcommon wayland grim wl-clipboard ttf-dejavu
      ;;
    deb)
      export DEBIAN_FRONTEND=noninteractive
      quiet apt-get update
      quiet apt-get install -y --no-install-recommends \
        build-essential pkg-config ca-certificates curl rustup dpkg-dev file \
        libgtk-4-dev libadwaita-1-dev libxkbcommon-dev libwayland-dev libsqlite3-dev \
        libglib2.0-dev-bin fonts-dejavu-core
      ;;
    rpm)
      quiet dnf install -y gcc pkgconf-pkg-config rustup rpm-build file binutils \
        gtk4-devel libadwaita-devel libxkbcommon-devel wayland-devel sqlite-devel \
        glib2-devel dejavu-sans-fonts
      ;;
  esac
}

# The distributions' own Rust is older than blitzer's MSRV (1.88), so deb and
# rpm builds use rustup's stable, from the distribution's rustup package.
rust_toolchain() {
  export RUSTUP_HOME=/cache/rustup CARGO_HOME=/cache/cargo
  export PATH=$CARGO_HOME/bin:$PATH
  if ! command -v cargo >/dev/null || ! cargo --version >/dev/null 2>&1; then
    if command -v rustup-init >/dev/null; then
      quiet rustup-init -y --no-modify-path --profile minimal --default-toolchain stable
    else
      # Debian's packaged rustup is not "installed" in CARGO_HOME, and its
      # self-update check fails the whole command over that.
      quiet rustup set auto-self-update disable
      quiet rustup toolchain install stable --profile minimal
      quiet rustup default stable
    fi
  fi
  quiet rustup update stable
  say "$(cargo --version)"
}

# Source paths are remapped so the binaries do not carry the build machine's
# directories (see packaging/PKGBUILD).
build_release() {
  local src=/build/blitzer-$VERSION
  rm -rf /build && mkdir -p /build
  tar -xzf "$tarball" -C /build
  cd "$src"
  export CARGO_TARGET_DIR=/cache/target
  export RUSTFLAGS="--remap-path-prefix=$src=/usr/src/debug/blitzer --remap-path-prefix=$CARGO_HOME=/usr/share/cargo --remap-path-prefix=$RUSTUP_HOME=/usr/lib/rustup"
  say "building $VERSION"
  quiet cargo build --locked --release --workspace --features "$FEATURES"
  if [[ $SKIP_TESTS != 1 ]]; then
    say "testing"
    CI=1 BLITZER_FONT_FILE=$(find /usr/share/fonts -name DejaVuSans-Bold.ttf | head -1) \
      quiet cargo test --locked --release -p blitzer-core -p blitzer-annotate --features blitzer-core/ocr,blitzer-core/redact,blitzer-core/scroll
  fi
}

stage() {
  rm -rf /stage
  ./packaging/stage.sh /stage "$CARGO_TARGET_DIR/release"
  local elf
  for elf in /stage/usr/bin/*; do
    file -b "$elf" | grep -q ELF && strip --strip-unneeded "$elf"
  done
}

# ------------------------------------------------------------------- arch

# makepkg with the AUR PKGBUILD, as an unprivileged user, on the tarball
# already in /out (its name matches the PKGBUILD's source, so nothing is
# downloaded and the checksum is verified). Builds under /build, so the
# package metadata names no host directory.
package_arch() {
  id builder >/dev/null 2>&1 || useradd -m builder
  rm -rf /build && mkdir -p /build /cache/cargo
  cp /out/aur/PKGBUILD "$tarball" /build/
  chown -R builder: /build /cache/cargo
  local nocheck=""
  [[ $SKIP_TESTS == 1 ]] && nocheck=--nocheck
  say "makepkg"
  quiet su builder -c "cd /build && CARGO_HOME=/cache/cargo PKGDEST=/build/out makepkg -f --noconfirm $nocheck"
  su builder -c "cd /build && makepkg --printsrcinfo" > /out/aur/.SRCINFO
  cp /build/out/blitzer-"$VERSION"-*.pkg.tar.zst /out/
  rm -f /out/blitzer-debug-*.pkg.tar.zst
}

# -------------------------------------------------------------------- deb

package_deb() {
  local root=/tmp/deb/blitzer arch shlibs
  arch=$(dpkg --print-architecture)
  rm -rf /tmp/deb && mkdir -p "$root"
  cp -a /stage/. "$root/"
  # dpkg-shlibdeps reads the libraries the binaries link and names the
  # packages (and minimum versions) that provide them on this release.
  mkdir -p /tmp/deb/debian
  printf 'Source: blitzer\n\nPackage: blitzer\nArchitecture: any\n' > /tmp/deb/debian/control
  local elves=()
  for f in "$root"/usr/bin/*; do file -b "$f" | grep -q ELF && elves+=("$f"); done
  shlibs=$(cd /tmp/deb && dpkg-shlibdeps -O --warnings=0 "${elves[@]}" | sed -n 's/^shlibs:Depends=//p')
  mkdir -p "$root/DEBIAN"
  cat > "$root/DEBIAN/control" <<EOF
Package: blitzer
Version: $VERSION-1
Architecture: $arch
Maintainer: $MAINTAINER
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Depends: $shlibs, grim, wl-clipboard
Recommends: slurp, ffmpeg, libnotify-bin, wf-recorder
Suggests: hyprland, hyprpicker, tesseract-ocr, tesseract-ocr-eng, tesseract-ocr-deu, ydotool, satty
Section: graphics
Priority: optional
Homepage: $URL
Description: $SUMMARY
 Captures regions, windows and outputs, records the screen, and keeps every
 capture editable in a non-destructive annotation editor. Written for the
 Omarchy desktop (Arch + Hyprland); on other Wayland compositors the CLI and
 editor work, while window snapping and some integrations need Hyprland.
EOF
  (cd "$root" && find usr -type f -exec md5sum {} + > DEBIAN/md5sums)
  quiet dpkg-deb --root-owner-group -Zxz --build "$root" "/out/blitzer_${VERSION}-1_${arch}.deb"
  say "$(basename /out/blitzer_"${VERSION}"-1_"${arch}".deb)"
}

# Binary tarball from the same build as the .deb: the oldest glibc of the
# lot, so it runs on the widest range of distributions.
package_tarball() {
  local name=blitzer-$VERSION-$(uname -m)-linux
  rm -rf "/tmp/$name" && mkdir -p "/tmp/$name"
  cp -a /stage/usr "/tmp/$name/"
  cat > "/tmp/$name/INSTALL" <<EOF
blitzer $VERSION, prebuilt for $(uname -m) Linux (glibc $(ldd --version | head -1 | grep -oE '[0-9]+\.[0-9]+$') or newer).

Needs at run time: gtk4 (>= 4.12), libadwaita (>= 1.4), sqlite, libxkbcommon,
wayland, grim and wl-clipboard. Optional: slurp, hyprpicker, ffmpeg,
gpu-screen-recorder or wf-recorder, tesseract, libnotify.

Install system-wide:   sudo cp -r usr/. /usr/
Then, per user:        blitzer-install
EOF
  tar --owner=0 --group=0 -czf "/out/$name.tar.gz" -C /tmp "$name"
  say "$name.tar.gz"
}

# -------------------------------------------------------------------- rpm

package_rpm() {
  local top=/tmp/rpm
  rm -rf "$top" && mkdir -p "$top"/{SPECS,BUILD,RPMS}
  # The files the package owns, plus the directories that are blitzer's own.
  {
    (cd /stage && find usr -type f -o -type l) | sed 's|^|/|'
    printf '%%dir %s\n' /usr/share/blitzer /usr/share/blitzer/compat /usr/share/doc/blitzer /usr/share/licenses/blitzer
  } > "$top/files.list"
  cat > "$top/SPECS/blitzer.spec" <<EOF
# Binary package: the build and tests ran before rpmbuild, from the
# release tarball; this only packages the staged tree.
%global debug_package %{nil}
%global __brp_strip %{nil}
Name:           blitzer
Version:        $VERSION
Release:        1%{?dist}
Summary:        $SUMMARY
License:        MIT
URL:            $URL
Requires:       grim
Requires:       wl-clipboard
Recommends:     slurp
Recommends:     libnotify
Suggests:       hyprland
Suggests:       hyprpicker
Suggests:       tesseract
Suggests:       wf-recorder
Suggests:       ydotool

%description
Captures regions, windows and outputs, records the screen, and keeps every
capture editable in a non-destructive annotation editor. Written for the
Omarchy desktop (Arch + Hyprland); on other Wayland compositors the CLI and
editor work, while window snapping and some integrations need Hyprland.

%install
cp -a /stage/. %{buildroot}/

%files -f $top/files.list
EOF
  quiet rpmbuild -bb --define "_topdir $top" "$top/SPECS/blitzer.spec"
  find "$top/RPMS" -name '*.rpm' -exec cp {} /out/ \;
  say "$(cd "$top/RPMS" && find . -name '*.rpm' -printf '%f\n')"
}

# ------------------------------------------------------------------- main

install_deps
case $kind in
  arch)
    package_arch
    ;;
  deb)
    rust_toolchain
    build_release
    stage
    package_deb
    package_tarball
    ;;
  rpm)
    rust_toolchain
    build_release
    stage
    package_rpm
    ;;
  *)
    echo "unknown kind $kind" >&2
    exit 2
    ;;
esac
