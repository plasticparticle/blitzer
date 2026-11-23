# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

blitzer is a Rust workspace for screenshots, annotation and screen recording. It targets one desktop only: Omarchy (Arch + Hyprland, Wayland). It *composes* that desktop's tools (grim, slurp, hyprpicker, gpu-screen-recorder, wl-copy, tesseract, ffmpeg, hyprctl) instead of replacing them. `ARCHITECTURE.md` is the design contract and is kept in sync with the code. Read §0 (spec challenges), §8 (what the tests prove) and §10 (known gaps) before making non-trivial changes. `docs/DBUS.md` documents the D-Bus service.

## Commands

CI (`.github/workflows/ci.yml`) runs with `RUSTFLAGS=-D warnings`, so warnings fail the build.

```sh
cargo fmt --all --check                               # rustfmt.toml: max_width 200
cargo clippy --workspace --all-features --all-targets
cargo test --workspace --all-features                 # unit + golden
cargo test -p blitzer-core --all-features capture::   # one module / one test by name filter
cargo test -p blitzer-annotate --test golden shapes   # a single golden test

# Integration scripts: run from the repo root after `cargo build --workspace --all-features`.
# Each takes an optional target dir (default ./target/debug).
./tests/cli-integration.sh                            # CLI with stubbed grim/slurp/gsr/wl-copy/pkill
dbus-run-session -- ./tests/dbus-integration.sh       # daemon on a private session bus
./tests/editor-smoke.sh                               # GTK editor under broadway (needs gtk4-broadwayd; skips if absent)
./tests/install-test.sh                               # blitzer-install against a fake HOME, both config layouts
```

Cargo features `ocr`, `redact` (implies `ocr`) and `scroll` exist on both `blitzer` and `blitzer-core`. They are off by default, so pass `--all-features` or the matching modules will not compile or be tested. The GUI binaries are separate crates, not features; select them with `-p`.

**Golden images** (`crates/blitzer-annotate/tests/golden/*.png`) must match byte for byte. On a mismatch the actual image goes to `tests/golden/actual/` (gitignored). Regenerate with `BLITZER_UPDATE_GOLDEN=1 cargo test -p blitzer-annotate`, and only when the rendering change is intended. The text test needs **DejaVuSans-Bold** (`ttf-dejavu` on Arch, `fonts-dejavu-core` in CI). Every text path renders at weight 700, so pinning the regular face breaks the match. An explicit `BLITZER_FONT_FILE` wins over the well-known paths. Without the font the test skips locally but fails when `CI` is set, so a local green run without the font does not prove text rendering is unchanged.

**Packaging**: `cd packaging && makepkg -si` builds the committed HEAD of this checkout (a `git+file://` source). Uncommitted changes are not included.

## Architecture

Two toolkit-free libraries sit under six binaries:

- **`blitzer-core`** (lib): config, paths/filenames, theme, Hyprland IPC, capture and record backends, history (SQLite), notify, clipboard, share, trim, Omarchy compat argument mapping. It has no GUI dependency so it can be tested without a display.
- **`blitzer-annotate`** (lib): the `.blitz` layer model and a deterministic tiny-skia renderer. It avoids cairo/GTK so that output is byte-identical in CI.
- **`blitzer`** (`crates/blitzer-cli`): the CLI. There is one module per verb in `src/verbs/`.
- **`blitzer-daemon`**: the `org.omarchy.Blitzer` session-bus service (zbus, async-io). It is optional.
- **`blitzer-overlay`**, **`blitzer-pin`**, **`blitzer-cam`**: smithay-client-toolkit layer-shell clients that draw with tiny-skia. `blitzer-cam` reads v4l2 with raw ioctls.
- **`blitzer-editor`**: GTK4/libadwaita. This is the *only* crate allowed to depend on GTK.

Cross-cutting rules that are not obvious from any single file:

- **The CLI never depends on the daemon.** Verbs run in-process, so a keybinding never waits on D-Bus. When the daemon is running, the CLI announces results to it fire-and-forget (`dbus_client::announce_capture` / `announce_record`) so subscribers still get signals. History rows are written by the CLI directly.
- **Recording state is a file**: `$XDG_RUNTIME_DIR/blitzer/recording.json` (`record::state_file`). The CLI and daemon share it, and the daemon polls it every 2 s to notice CLI-initiated changes. Every state change also refreshes the bar (`record::signal_waybar`): `pkill -RTMIN+8 waybar` for Omarchy's stock Waybar indicator, and `omarchy-shell -q omarchy.indicators refresh` for Omarchy 4's Quickshell bar. That indicator then runs `omarchy-capture-screenrecording --status`, so the shim must answer `--status` (exit 0 while recording) without starting anything.
- **External tools are resolved at runtime, never at build time.** A missing tool maps to `Error::ToolMissing` → exit code 4 / JSON `tool_missing`, and `blitzer doctor` reports it. Sibling binaries are found on `PATH`, or through `BLITZER_OVERLAY_BIN`, `BLITZER_PIN_BIN`, `BLITZER_DAEMON_BIN` and `BLITZER_EDITOR_BIN`. The integration tests rely on this, together with stub scripts prepended to `PATH`.
- **The CLI contract is stable.** Every verb supports `--json` (only JSON on stdout) and `--dry-run` (no side effects). Exit codes: 0 ok, 1 error, 2 usage, 3 selection cancelled, 4 tool missing, 5 daemon unreachable. The JSON shape may only grow; see ARCHITECTURE.md §3.
- **Omarchy compatibility is checked against real scripts.** `blitzer capture --compat` and `blitzer record --compat` accept the argument vocabulary of Omarchy's `omarchy-capture-screenshot` and `-screenrecording`, in both current and legacy spellings. The source of truth is the vendored copies in `compat/omarchy-reference/`, not the brief. Omarchy's filename conventions (`screenshot-%Y-%m-%d_%H-%M-%S.png` and `screenrecording-….mp4`) and its notification text `"Geblitzt."` are part of that contract.
- **Omarchy 4 changed most of the integration surface, and every mismatch fails silently.** Hyprland is configured in Lua (`~/.config/hypr/bindings.lua`, `hl.unbind`/`o.bind`/`hl.env`) and rejects `hyprctl keyword`; `omarchy-notification-send` takes the glyph as `-g` and errors on unknown options; the active theme is `~/.local/state/omarchy/current/theme`; the bar is Quickshell, not Waybar; the menu extends through `omarchy-menu.jsonc`, not `menu.sh`; `omarchy-capture-text-extraction` is now `omarchy-capture-text`. Support both shapes and choose at runtime rather than switching outright. When adding an integration, add a `doctor` check that exercises it: presence on PATH proves nothing, and that is exactly how three of these shipped broken.
- **Never write under `~/.local/share/omarchy`**, because `omarchy-update` overwrites it. Integration goes through user-owned seams only: the Hyprland bindings file (`bindings.lua`, or `bindings.conf` before Omarchy 4), `OMARCHY_SCREENSHOT_EDITOR`, the menu extension, and the opt-in shims in `~/.local/bin`. `scripts/blitzer-install --remove` must be able to undo every one of them.
- **Editor tool settings are template layers.** `blitzer-editor/src/templates.rs` keeps one styled `Layer` per tool, and drawing clones it and fills in the geometry. The sidebar (`panel.rs`) edits the selected layer or, with nothing selected, the active tool's template, through `EditorState::edit`. That one path gives undo coalescing and updates the template. Outline and drop shadow are layer-level fields rendered from the shape's silhouette (`render::draw_styled`), so every vector kind styles the same way. Add new style options there, not per shape.
- **The editor builds `blitzer-core` with `ocr`** for its Copy text tool. OCR language changes write `[ocr] lang` into the user's `config.toml` through `Config::set_ocr_lang` (toml_edit, comments kept); never rewrite that file with `toml::to_string`, which drops them.
- **Toolbar icons are bundled.** SVGs in `crates/blitzer-editor/resources/icons` are compiled into a gresource by `build.rs`, which needs `glib-compile-resources` at build time.
- **The integration scripts must stay hermetic.** Desktop sessions export `XDG_*_HOME`, and installed blitzer binaries sit on `PATH`. The scripts redirect every XDG dir into their temp root, and "missing tool" checks run with a stub-only `PATH`. Keep it that way, or a local run writes into the developer's real history database.
- **`.blitz` files are non-destructive JSON sidecars** next to the PNG. They record the source's SHA-256. Unknown layer kinds must survive a load/save round trip unchanged; the renderer skips them with a warning.
- **The GUI binaries are largely unverified at runtime.** The overlay, pin and cam binaries have not been verified against a compositor. The editor is the exception: the user works with it daily with a real mouse, but no automated test drives its pointer, so a change to its interaction is only proven once someone has used it. Say so honestly and do not claim a GUI change works because it compiles. The per-crate READMEs state this too.
- **MSRV is 1.88**, inherited by every crate from the workspace. It is set by the dependency graph (`image` needs 1.88), not measured: no CI job builds against it. Several clippy lints are MSRV-gated, so lowering the figure silences them rather than fixing anything.
- Logging: set `BLITZER_LOG=debug` (env_logger).
