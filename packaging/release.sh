#!/bin/bash
# Builds a blitzer release: source tarball, packages for the major Linux
# package managers, checksums, and optionally a draft GitHub release.
#
#   packaging/release.sh [options]
#
#   --only LIST     comma-separated subset of: arch,deb,rpm (default: all)
#                   (deb also produces the generic binary tarball)
#   --skip-tests    do not run the test suite inside the build containers
#   --no-verify     do not install the packages in fresh containers afterwards
#   --allow-dirty   build although the working tree has uncommitted changes
#                   (they are NOT included: the release is always HEAD)
#   --sign          GPG-sign SHA256SUMS (SHA256SUMS.asc)
#   --publish       tag v<version>, push the tag, and create a DRAFT GitHub
#                   release with every artefact attached (needs `gh`)
#   -h, --help      this text
#
# Output: dist/<version>/
#   blitzer-<v>.tar.gz                   source (git archive of HEAD)
#   blitzer-<v>-1-x86_64.pkg.tar.zst     Arch / Omarchy (pacman)
#   blitzer_<v>-1_amd64.deb              Debian 13+, Ubuntu 24.04+ (apt)
#   blitzer-<v>-1.fc<N>.x86_64.rpm       Fedora, openSUSE Tumbleweed (dnf, zypper)
#   blitzer-<v>-x86_64-linux.tar.gz      prebuilt binaries for anything else
#   aur/PKGBUILD, aur/.SRCINFO           ready to push to the AUR
#   SHA256SUMS[.asc]
#
# Every package is built inside a container of the distribution it targets
# (Docker), because a binary only runs where the glibc is at least as new as
# the one it was built against. The version comes from Cargo.toml.
set -euo pipefail

cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

# Oldest supported release of each family; packages run there and on newer.
ARCH_IMAGE=archlinux:base-devel
DEB_IMAGE=ubuntu:24.04
RPM_IMAGE=fedora:42
# Fresh containers the finished packages are installed into, to prove they
# resolve their dependencies and their binaries link.
VERIFY_DEB=(ubuntu:24.04 debian:trixie)
VERIFY_RPM=(fedora:42 opensuse/tumbleweed)
VERIFY_ARCH=(archlinux:latest)

only=arch,deb,rpm skip_tests=0 verify=1 allow_dirty=0 sign=0 publish=0
while (($#)); do
  case $1 in
    --only) only=${2:?--only needs a list}; shift ;;
    --skip-tests) skip_tests=1 ;;
    --no-verify) verify=0 ;;
    --allow-dirty) allow_dirty=1 ;;
    --sign) sign=1 ;;
    --publish) publish=1 ;;
    -h | --help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

say() { printf '\033[1;34m→\033[0m %s\n' "$*"; }
ok() { printf '\033[1;32m✓\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m✗\033[0m %s\n' "$*" >&2; exit 1; }
wants() { [[ ",$only," == *",$1,"* ]]; }

for k in ${only//,/ }; do
  [[ $k =~ ^(arch|deb|rpm)$ ]] || die "--only: unknown package family '$k'"
done

# ---------------------------------------------------------------- preflight

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
[[ -n $version ]] || die "no [workspace.package] version in Cargo.toml"
repo_url=$(sed -n 's/^repository *= *"\(.*\)"/\1/p' Cargo.toml)
maintainer=$(sed -n 's/^# Maintainer: //p' packaging/PKGBUILD)
[[ -n $repo_url && -n $maintainer ]] || die "Cargo.toml repository and the PKGBUILD Maintainer line are needed"
tag=v$version

command -v docker >/dev/null || die "docker is required"
docker info >/dev/null 2>&1 || die "docker is installed but not usable by $(id -un) (daemon down, or not in the docker group)"

if [[ -n $(git status --porcelain --untracked-files=no) ]]; then
  ((allow_dirty)) || die "uncommitted changes; commit them, or pass --allow-dirty to release HEAD without them"
  say "uncommitted changes are NOT part of this release (it is HEAD, $(git rev-parse --short HEAD))"
fi
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null && [[ $(git rev-list -n1 "$tag") != $(git rev-parse HEAD) ]]; then
  die "$tag already exists and points at $(git rev-parse --short "$tag"), not HEAD; bump the version in Cargo.toml"
fi
if ((publish)); then
  command -v gh >/dev/null || die "--publish needs the GitHub CLI (gh)"
  gh auth status >/dev/null 2>&1 || die "--publish: gh is not logged in (gh auth login)"
fi

out=dist/$version
rm -rf "$out"
mkdir -p "$out/aur"
say "blitzer $version from $(git rev-parse --short HEAD) → $out/"

# ------------------------------------------------------------------- source

# git archive stamps files with the commit time, and gzip -n leaves the name
# and time out of the header: the same commit gives the same bytes.
git archive --format=tar --prefix="blitzer-$version/" HEAD | gzip -n -9 > "$out/blitzer-$version.tar.gz"
ok "blitzer-$version.tar.gz"

# The AUR PKGBUILD is the in-tree one, pointed at the release tarball
# instead of the local checkout. Built from here too, so what goes to the
# AUR is exactly what was tested.
src_sum=$(sha256sum "$out/blitzer-$version.tar.gz" | cut -d' ' -f1)
sed -e '/^# Builds the committed HEAD/,/^# clone, cd packaging/d' \
    -e "s|^pkgver=.*|pkgver=$version|" \
    -e "s|^source=.*|source=(\"\$pkgname-\$pkgver.tar.gz::$repo_url/releases/download/v\$pkgver/\$pkgname-\$pkgver.tar.gz\")|" \
    -e "s|^sha256sums=.*|sha256sums=('$src_sum')|" \
    -e 's|cd "\$pkgname"$|cd "$pkgname-$pkgver"|' \
    -e "/^makedepends=/s/ 'git'//" \
    packaging/PKGBUILD > "$out/aur/PKGBUILD"
grep -q "sha256sums=('$src_sum')" "$out/aur/PKGBUILD" && ! grep -q 'git+file' "$out/aur/PKGBUILD" ||
  die "could not derive the AUR PKGBUILD from packaging/PKGBUILD (did its source= or sha256sums= line change shape?)"

# -------------------------------------------------------------------- build

build() {
  local kind=$1 image=$2
  say "$kind: building in $image"
  docker pull -q "$image" >/dev/null
  docker run --rm \
    -v "$PWD/$out:/out" \
    -v "$PWD/packaging/release/build-in-container.sh:/build.sh:ro" \
    -v "blitzer-release-cache-$kind:/cache" \
    -e VERSION="$version" -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
    -e SKIP_TESTS="$skip_tests" -e MAINTAINER="$maintainer" -e URL="$repo_url" \
    "$image" bash /build.sh "$kind"
}

wants arch && build arch "$ARCH_IMAGE"
wants deb && build deb "$DEB_IMAGE"
wants rpm && build rpm "$RPM_IMAGE"
# Without an Arch build the .SRCINFO was never generated; ship no half AUR dir.
[[ -f $out/aur/.SRCINFO ]] || rm -rf "$out/aur"

# ------------------------------------------------------------------- verify

# Installs the package with the distribution's own package manager, which
# resolves the declared dependencies from its repositories, then checks that
# every binary finds its libraries and that the CLI runs.
verify() {
  local image=$1 install=$2
  docker pull -q "$image" >/dev/null
  if docker run --rm -v "$PWD/$out:/dist:ro" "$image" bash -c "
      set -e
      $install >/tmp/install.log 2>&1 || { cat /tmp/install.log; exit 1; }
      for b in /usr/bin/blitzer /usr/bin/blitzer-*; do
        [ \"\$(head -c4 \"\$b\")\" = \$'\\x7fELF' ] || continue
        if ldd \"\$b\" | grep 'not found'; then echo \"\$b: missing libraries\"; exit 1; fi
      done
      blitzer --version >/dev/null
      blitzer-editor --help >/dev/null
      test -f /usr/share/dbus-1/services/org.omarchy.Blitzer.service"; then
    ok "installs and runs on $image"
  else
    die "the package does not install or run on $image"
  fi
}

if ((verify)); then
  for image in "${VERIFY_ARCH[@]}"; do
    wants arch && verify "$image" "pacman -Sy --noconfirm >/dev/null && pacman -U --noconfirm /dist/blitzer-$version-*.pkg.tar.zst"
  done
  for image in "${VERIFY_DEB[@]}"; do
    wants deb && verify "$image" "export DEBIAN_FRONTEND=noninteractive; apt-get update -qq && apt-get install -y -qq /dist/blitzer_${version}-1_*.deb"
  done
  for image in "${VERIFY_RPM[@]}"; do
    case $image in
      opensuse/*) cmd="zypper -n --no-gpg-checks install --allow-unsigned-rpm /dist/blitzer-$version-1.*.rpm" ;;
      *) cmd="dnf install -y -q /dist/blitzer-$version-1.*.rpm" ;;
    esac
    wants rpm && verify "$image" "$cmd"
  done
fi

# ---------------------------------------------------------------- checksums

(cd "$out" && find . -maxdepth 1 -type f ! -name 'SHA256SUMS*' -printf '%f\n' | sort | xargs sha256sum > SHA256SUMS)
ok "SHA256SUMS"
if ((sign)); then
  gpg --batch --yes --armor --detach-sign --output "$out/SHA256SUMS.asc" "$out/SHA256SUMS"
  ok "SHA256SUMS.asc"
fi

# ------------------------------------------------------------------ publish

if ((publish)); then
  if ! git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    git tag -a "$tag" -m "blitzer $version"
    ok "tagged $tag"
  fi
  git push origin "$tag"
  prev=$(git describe --tags --abbrev=0 "$tag^" 2>/dev/null || true)
  {
    echo "## blitzer $version"
    echo
    echo "| Package manager | File |"
    echo "|---|---|"
    for f in "$out"/*; do
      case $(basename "$f") in
        *.pkg.tar.zst) echo "| pacman (Arch, Omarchy) | \`$(basename "$f")\` |" ;;
        *.deb) echo "| apt (Debian 13+, Ubuntu 24.04+) | \`$(basename "$f")\` |" ;;
        *.rpm) echo "| dnf / zypper (Fedora, openSUSE Tumbleweed) | \`$(basename "$f")\` |" ;;
        *-linux.tar.gz) echo "| any (prebuilt binaries) | \`$(basename "$f")\` |" ;;
      esac
    done
    echo
    echo "Verify downloads with \`sha256sum -c SHA256SUMS --ignore-missing\`."
    echo
    echo "### Changes"
    git log --no-merges --format='- %s' ${prev:+"$prev.."}"$tag"
  } > "$out/RELEASE_NOTES.md"
  # Draft: nothing is public until you press "Publish" on GitHub.
  gh release create "$tag" --draft --title "blitzer $version" --notes-file "$out/RELEASE_NOTES.md" \
    $(find "$out" -maxdepth 1 -type f ! -name RELEASE_NOTES.md | sort)
  ok "draft release $tag created; review and publish it on GitHub"
  [[ -d $out/aur ]] && say "AUR: copy $out/aur/PKGBUILD and .SRCINFO into your aur.archlinux.org/blitzer.git clone after publishing"
fi

echo
ls -lh "$out" | tail -n +2
