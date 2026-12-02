# Contributing

Bug reports, fixes and ideas are welcome. Please follow the
[code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities
[privately](SECURITY.md), not as an issue.

For anything larger than a fix, open an issue first. blitzer targets one
desktop on purpose, and some features are [deliberately not
here](README.md#deliberately-not-here).

## Building

Rust 1.88 or newer, plus:

```sh
# Arch
sudo pacman -S --needed base-devel rust gtk4 libadwaita libxkbcommon wayland sqlite ttf-dejavu
# Debian, Ubuntu
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
  libxkbcommon-dev libwayland-dev libsqlite3-dev libglib2.0-dev-bin fonts-dejavu-core

cargo build --workspace --all-features
```

## Before you open a pull request

CI treats warnings as errors and runs all of this:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-features --all-targets
cargo test --workspace --all-features
./tests/cli-integration.sh
dbus-run-session -- ./tests/dbus-integration.sh
./tests/editor-smoke.sh
./tests/install-test.sh
```

- [ARCHITECTURE.md](ARCHITECTURE.md) is the design contract. Change it along
  with the code.
- Golden images must match byte for byte. Regenerate them with
  `BLITZER_UPDATE_GOLDEN=1 cargo test -p blitzer-annotate`, only when the
  rendering change is intended, and say so in the pull request.
- Only `blitzer-editor` may depend on GTK.
- Never write under `~/.local/share/omarchy`, and make sure
  `blitzer-install --remove` undoes whatever the installer does.
- No automated test drives a pointer or a compositor. If you change something
  on screen, say what you tried by hand, and on which desktop.

Contributions are licensed under the [MIT license](LICENSE).
