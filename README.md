# blitzer

**Screenshot, annotation and screen recording for Omarchy/Hyprland (Wayland).**

*Blitzer* is German for a speed camera: the thing that photographs you when
you least expect it. The notification after a capture reads **"Geblitzt."**

![A screenshot annotated with blitzer: a magnifier lens on a chart spike, a speech bubble, a thought bubble, numbered steps, an arrow with a label, and a blurred token field](docs/screenshots/annotated.png)

blitzer is not a cross-platform capture app ported to Linux. It is written for
one desktop — Arch + Hyprland as Omarchy assembles it — and it *composes*
that desktop's plumbing (grim, slurp, hyprpicker, gpu-screen-recorder,
Hyprland IPC, the bar's recording indicator, the active theme) rather than
replacing it.

## What it is, in Omarchy terms

Omarchy 4 moved Hyprland's config to Lua and the bar and menu to Quickshell.
blitzer supports both generations and picks at install and run time.

| Seam | How blitzer uses it |
|---|---|
| `~/.config/hypr/bindings.lua` (Omarchy 4) or `bindings.conf` (before) | your file, never touched by `omarchy-update`. The installer appends one block that rebinds `PRINT` and friends and, in `bindings.lua`, makes the editor window float, centred and pinned above your other windows |
| `OMARCHY_SCREENSHOT_EDITOR` | set to `blitzer-editor` (through `hl.env` on Omarchy 4), so Omarchy's own screenshot flow opens blitzer's annotation editor |
| Omarchy's capture menu | before Omarchy 4: `~/.config/omarchy/extensions/menu.sh`, set up by the installer. On Omarchy 4 the menu extends through `omarchy-menu.jsonc`; the installer does not edit it and tells you so |
| `~/.local/bin` shims (opt-in, `--shim`) | argument-compatible `omarchy-capture-screenshot` / `-screenrecording` / `-text-extraction` for scripts that call them by name |
| Recording indicator | blitzer runs the same `gpu-screen-recorder` binary and sends Waybar's `RTMIN+8` signal, so the stock Waybar indicator works. Omarchy 4's Quickshell bar is not refreshed yet |

Nothing under `~/.local/share/omarchy` is modified: `omarchy-update`
overwrites that directory, so anything written there would be silently
reverted on the next update. Everything the installer does is reversible with
`blitzer-install --remove`.

## Install

```sh
git clone https://github.com/plasticparticle/blitzer
cd blitzer/packaging && makepkg -si
blitzer-install            # bindings, config, editor hook, menu extension
blitzer-install --shim     # also shadow Omarchy's capture commands in ~/.local/bin
blitzer doctor             # what is installed, what is missing
```

Release packages, for other distributions too:

| Package manager | File | Runs on |
|---|---|---|
| pacman | `blitzer-<v>-1-x86_64.pkg.tar.zst` (also `PKGBUILD` for the AUR) | Arch, Omarchy |
| apt | `blitzer_<v>-1_amd64.deb` | Debian 13+, Ubuntu 24.04+ |
| dnf / zypper | `blitzer-<v>-1.fc42.x86_64.rpm` | Fedora 42+, openSUSE Tumbleweed |
| none | `blitzer-<v>-x86_64-linux.tar.gz` | any glibc 2.39+ distribution |

blitzer is written for Omarchy. On other Wayland compositors the CLI and the
editor work; window snapping and the desktop integrations need Hyprland.

### Building a release

`packaging/release.sh` builds all of the above from `HEAD` into
`dist/<version>/`, each inside a Docker container of the distribution it is
for, then installs every package into fresh containers to check that its
dependencies resolve and its binaries run. The version comes from
`Cargo.toml`.

```sh
packaging/release.sh                    # everything, tested and verified
packaging/release.sh --only deb,rpm     # a subset
packaging/release.sh --sign --publish   # sign checksums, tag, draft GitHub release
```

`--publish` pushes the tag `v<version>` and creates a *draft* release; nothing
is public until you publish it on GitHub. The AUR files land in
`dist/<version>/aur/`.

## Use

```sh
blitzer capture region              # select, save, copy, notify
blitzer capture window --edit       # active window, straight into the editor
blitzer capture --compat smart      # what the PRINT binding runs: save, copy, notify
blitzer record start region --audio both
blitzer record stop                 # or the same keybinding again
blitzer record start region --gif
blitzer ocr region --copy           # grab text
blitzer edit                        # annotate the last capture
blitzer history search invoice      # full-text over titles, apps, tags, OCR
blitzer pin                         # last capture floating on top
blitzer scroll --url https://…      # full-page browser capture
```

Every verb takes `--json` (machine-readable on stdout, nothing else) and
`--dry-run` (prints the plan, changes nothing), so blitzer scripts cleanly
from Hyprland bindings, walker, and shell.

## Editing

Captures stay editable. The editor writes a `.blitz` sidecar next to the PNG:
the pixels are never destroyed, the annotation layer graph is JSON, and
export flattens. Reopen a `.blitz` weeks later and move the arrow.

![The blitzer editor: the tool bar along the top, the annotated screenshot in the middle, and the settings of the active tool in the sidebar](docs/screenshots/editor.png)

**Getting there.** Add `"edit"` to `capture.actions` and every capture opens
the editor. Otherwise click the "Geblitzt." notification, or run
`blitzer edit` for the last capture. The window opens at the size of the
screenshot (capped to the screen, the bar left free) and, on Omarchy 4,
floats pinned above your other windows while you edit.

**Tools** (key in brackets): select (`V`), arrow (`A`), line (`L`),
rectangle (`R`), ellipse (`E`), freehand (`P`), highlighter (`H`), text with
a background box (`T`), text bubble (`U`), auto-numbered step (`S`), blur
(`B`), pixelate (`X`), sampled fill/remove (`F`), spotlight (`O`), magnifier
(`M`), crop (`C`). Canvas border, shadow and padding are document settings.

- **Text is typed on the canvas**, rendered exactly as it will export, with a
  caret. Arrows, `Home`/`End`, `Backspace`/`Delete`, `Enter` for a new line,
  a click to place the caret; dead keys and compose work. `Escape`,
  `Ctrl+Enter` or a click elsewhere finishes. One edit is one undo step.
- **Text bubbles**: speech, oval speech, thought, shout, text box with arrow,
  and arrow with text. Drag from the spot to point at to where the bubble
  goes, or click. The bubble grows with its text; a handle moves the tail.

  ![The six bubble styles: speech, oval, thought, shout, box with arrow, and arrow with text](docs/screenshots/bubbles.png)

- **Magnifier**: a square or round lens that shows the area under it
  enlarged, with zoom, border colour and width, and a drop shadow.
- **Move and resize** any layer: drag its corner handles (or a line's ends)
  whatever tool is active. Text, steps, bubbles and the area tools
  (magnifier, blur, pixelate, fill/remove, spotlight) also grab their own
  layers on a press, so you can move one without switching to Select.
- **Every vector layer** can take an outline and a drop shadow from the
  sidebar's Style group.

**Settings sidebar** (`F9`): the selected layer, or with nothing selected the
next shape of the active tool. What you set there becomes that tool's
default and is remembered across sessions.

**Colours.** Each colour row has swatches; the selected one is ringed and
ticked. The `⋯` button switches the palette: Default (your
`editor.colors`, red first), My colors, Omarchy theme, Catppuccin Mocha,
Dracula, Nord, Gruvbox, Solarized, Tokyo Night, Rosé Pine, Material, Pastel,
Grayscale. `+` adds the current colour to My colors.

**Keys**: `Ctrl+S` save project, `Ctrl+E` export PNG, `Ctrl+C` copy (also the
first button in the header), `Ctrl+Z` / `Ctrl+Shift+Z` undo/redo, `Delete`
removes the selected layer, `Ctrl+scroll` zooms, `Enter` exports, copies and
closes, `Escape` closes (asking first when there are unsaved changes).

## Architecture

Six binaries over two toolkit-free libraries:

| Binary | Role |
|---|---|
| `blitzer` | the CLI; executes in-process so a keybinding never waits on a daemon |
| `blitzer-daemon` | `org.omarchy.Blitzer` on the session bus — capture, record, history, pins, with signals |
| `blitzer-overlay` | native selection overlay (layer-shell, frozen frame, window snapping) |
| `blitzer-editor` | GTK4/libadwaita annotation editor |
| `blitzer-pin` | pin-to-screen floating preview |
| `blitzer-cam` | webcam picture-in-picture overlay for recordings |

`blitzer-core` (config, theme, Hyprland IPC, capture and record backends,
history) and `blitzer-annotate` (layer model, deterministic tiny-skia
renderer) carry no GUI toolkit, so both are unit- and golden-tested without a
display.

**Status:** the libraries and the CLI are tested end to end (unit, golden
image, stubbed-tool CLI runs, a live D-Bus session, editor startup). The
editor runs on Omarchy 4 and has been checked by screenshot there, but its
mouse interactions (dragging handles, typing on the canvas) are covered by
unit tests of the editor state, not by driving a real pointer. The other
Wayland surfaces — overlay, pin, webcam — compile but have never run against
a compositor.
ARCHITECTURE.md §8 says exactly what is proven and §10 lists the gaps.

Read [ARCHITECTURE.md](ARCHITECTURE.md) for the component diagram, the data
formats, the D-Bus and CLI surface, a feature-by-feature comparison against
commercial capture suites (native / composed / degraded / rejected, with
reasons), and — first — the three riskiest assumptions in the original spec
and what was done about them. [docs/DBUS.md](docs/DBUS.md) documents the
service for third parties.

## Configuration

TOML at `~/.config/blitzer/config.toml`; `blitzer config init` writes the
commented defaults. Worth knowing:

- `capture.actions`: what a capture does, e.g. `["save", "copy", "notify", "edit"]`.
- `editor.colors`: the Default swatch palette. The first entry is the colour
  new tools draw with; `theme:accent` and other `theme:` names resolve
  through the active theme.

The UI palette is derived from the active Omarchy theme
(`~/.local/state/omarchy/current/theme/` on Omarchy 4,
`~/.config/omarchy/current/theme/` before), light or dark, with no brand
identity of its own. `blitzer theme` prints what it resolved.

The editor keeps its own state in `~/.local/share/blitzer/`: per-tool
settings in `editor-tools.json`, the swatch palette and My colors in
`editor-swatches.json`.

## Deliberately not here

No cloud service, no account, no telemetry, no cross-platform build, no
template store. Sharing is `wl-copy`, a file, or your own upload command
(`share.command` in the config, `{file}` substituted, prints a URL).

Generic scrolling capture is **experimental** and says so: Wayland has no
cross-application scroll API, so it injects wheel events through `ydotool`
and stitches frames. The reliable path for the common case is full-page
browser capture. Face detection for redaction assist is not implemented;
pattern-based detection of emails, tokens, IBANs and card numbers is.

## License

MIT. Reference material from [Omarchy](https://github.com/basecamp/omarchy)
(MIT, © Basecamp) is vendored under `compat/omarchy-reference/` for
compatibility testing, with attribution.
