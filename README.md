# blitzer

[![CI](https://github.com/plasticparticle/blitzer/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/plasticparticle/blitzer/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Linux screenshot, annotation and screen recording tool for Omarchy/Hyprland (Wayland).**

blitzer captures a region, a window or a whole screen, lets you mark it up
with arrows, text bubbles, blur and magnifiers, and records the screen as
video or GIF. Every capture stays editable: reopen it weeks later and move
the arrow. It is built for one desktop, Arch + Hyprland as
[Omarchy](https://omarchy.org) sets it up, and it uses that desktop's own
tools and theme instead of bringing its own.

*Blitzer* is German for a speed camera: the thing that photographs you when
you least expect it. The notification after a capture reads **"Geblitzt."**

![The blitzer editor: the tool bar along the top, the annotated screenshot in the middle, and the settings of the active tool in the sidebar](docs/screenshots/editor.png)

## Install

On Omarchy or Arch:

```sh
git clone https://github.com/plasticparticle/blitzer
cd blitzer/packaging && makepkg -si
blitzer-install            # key bindings, config, editor hook
blitzer doctor             # checks what is installed and what is missing
```

After `blitzer-install`, `PRINT` takes a screenshot with blitzer, and
Omarchy's own screenshot flow opens blitzer's editor. Undo all of it with
`blitzer-install --remove`. `blitzer-install --shim` additionally replaces
Omarchy's capture commands in `~/.local/bin`, for scripts that call them by
name.

There is no published release yet. `packaging/release.sh` builds packages for
other distributions too ([how](#building-a-release)):

| Package manager | File | Runs on |
|---|---|---|
| pacman | `blitzer-<v>-1-x86_64.pkg.tar.zst` (also `PKGBUILD` for the AUR) | Arch, Omarchy |
| apt | `blitzer_<v>-1_amd64.deb` | Debian 13+, Ubuntu 24.04+ |
| dnf / zypper | `blitzer-<v>-1.fc42.x86_64.rpm` | Fedora 42+, openSUSE Tumbleweed |
| none | `blitzer-<v>-x86_64-linux.tar.gz` | any glibc 2.39+ distribution |

On Wayland compositors other than Hyprland the CLI and the editor work;
window snapping and the desktop integrations need Hyprland.

## What it can do

**Capture**
- Region, window or whole output, with a native selection overlay that
  freezes the screen and snaps to windows.
- Saved, copied to the clipboard and announced with a notification in one
  step. Optionally straight into the editor.
- Text recognition (OCR): select an area, get its text on the clipboard,
  from a key binding or with the editor's Copy text tool.
- Full-page capture of a web page.
- Pin a capture as a floating window on top of everything.

**Annotate**

![What an export looks like: a screenshot annotated with blitzer: a magnifier lens on a chart spike, a speech bubble, a thought bubble, numbered steps, an arrow with a label, and a blurred token field](docs/screenshots/annotated.png)

- Arrows, lines, rectangles, ellipses, freehand, highlighter.
- Text typed directly on the image, exactly as it will be exported.
- Text bubbles in six styles: speech, oval, thought, shout, box with arrow,
  and arrow with text.

  ![The six bubble styles: speech, oval, thought, shout, box with arrow, and arrow with text](docs/screenshots/bubbles.png)

- Numbered steps that count themselves.
- Blur, pixelate and fill/remove to hide what should not be seen; a
  redaction assist that finds emails, tokens, IBANs and card numbers.
- Spotlight to darken everything but one area, and a magnifier lens.
- Crop, padding, rounded corners, border and drop shadow for the whole
  image, and outline and shadow for every shape.
- Non-destructive: the original pixels are never changed.

**Record**
- Screen recordings of a region or output, with desktop audio, microphone
  or both, as video or GIF.
- A webcam picture-in-picture overlay.
- The bar's recording indicator shows it, as with Omarchy's own recorder:
  Waybar, and Omarchy 4's Quickshell bar.

**Find again**
- A history of every capture, searchable by title, app, tag and recognised
  text.

## How to use it

### From the keyboard

`blitzer-install` binds `PRINT` and friends; its block at the end of your
Hyprland bindings file lists them.
Press the same recording binding again to stop a recording.

### The editor

**Opening it.** Click the "Geblitzt." notification, run `blitzer edit` for
the last capture, or switch on "Open the editor" in its settings so that
every capture opens it. The window opens at the size of the screenshot,
tall enough to show every tool's settings and never larger than the screen,
and floats above your other windows while you edit.

**Tools** (key in brackets): select (`V`), arrow (`A`), line (`L`),
rectangle (`R`), ellipse (`E`), freehand (`P`), highlighter (`H`), text with
a background box (`T`), text bubble (`U`), auto-numbered step (`S`), blur
(`B`), pixelate (`X`), sampled fill/remove (`F`), spotlight (`O`), magnifier
(`M`), copy text (`G`), crop (`C`).

- **Drawing.** Drag on the image. What you see while dragging is what you
  get.
- **Text.** Type on the canvas, with a caret. Arrows, `Home`/`End`,
  `Backspace`/`Delete`, `Enter` for a new line, a click to place the caret;
  dead keys and compose work. `Escape`, `Ctrl+Enter` or a click elsewhere
  finishes. One edit is one undo step.
- **Text bubbles.** Drag from the spot to point at to where the bubble goes,
  or just click. The bubble grows with its text; a handle moves the tail.
- **Copy text.** Drag over text in the screenshot and it is on the
  clipboard; click without dragging for all of it. The words found are
  highlighted. The sidebar picks the languages: switching on one that is not
  installed installs it (your password is asked for), and the choice is
  what the OCR key binding uses too.
- **Moving and resizing.** Drag a layer's corner handles (or a line's ends)
  whatever tool is active. Text, steps, bubbles and the area tools
  (magnifier, blur, pixelate, fill/remove, spotlight) also move when you
  press on them, without switching to Select.

**Settings sidebar** (`F9`). It shows the selected layer or, with nothing
selected, the settings for the next shape of the active tool. What you set
there becomes that tool's default and is remembered.

**Settings** (`Ctrl+,`, or the menu) decide what `PRINT` does with each
screenshot: save it, copy it, open it in the editor, and which folder it is
saved in. With saving off, the editor holds the only copy: `Ctrl+S` keeps the
screenshot and its annotations, `Ctrl+E` or `Enter` the finished image, and
closing the editor without saving discards it. `SUPER+SHIFT+PRINT` always
copies to the clipboard only, whatever the settings say.

**Colours.** Each colour row has swatches; the selected one is ringed and
ticked. The `⋯` button switches the palette: Default (your `editor.colors`,
red first), My colors, Omarchy theme, Catppuccin Mocha, Dracula, Nord,
Gruvbox, Solarized, Tokyo Night, Rosé Pine, Material, Pastel, Grayscale.
`+` adds the current colour to My colors.

**Keys.** `Ctrl+S` save project, `Ctrl+E` export PNG, `Ctrl+C` copy (also the
first button in the header), `Ctrl+Z` / `Ctrl+Shift+Z` undo/redo, `Delete`
removes the selected layer, `Ctrl+scroll` zooms, `Enter` exports, copies and
closes, `Escape` closes (asking first when there are unsaved changes).

**Projects.** The editor saves a `.blitz` file next to the PNG. It holds the
annotations as JSON and refers to the untouched original; exporting
flattens them into a new PNG.

### From the command line and scripts

```sh
blitzer capture region              # select, save, copy, notify
blitzer capture region --no-save    # clipboard only: no file, no editor
blitzer capture window --edit       # active window, straight into the editor
blitzer record start region --audio both
blitzer record stop
blitzer record start region --gif
blitzer record start output --webcam # with the webcam picture-in-picture
blitzer ocr region --copy           # grab text
blitzer edit                        # annotate the last capture
blitzer history search invoice      # full-text over titles, apps, tags, OCR
blitzer pin                         # last capture floating on top
blitzer scroll --url https://…      # full-page browser capture
```

Every command takes `--json` (machine-readable output on stdout, nothing
else) and `--dry-run` (prints what it would do, changes nothing), so blitzer
fits into Hyprland bindings, walker and shell scripts. Exit codes are
stable: 0 ok, 1 error, 2 usage, 3 selection cancelled, 4 tool missing,
5 daemon unreachable.

### Webcam overlay

Recording with `--webcam` puts your camera in a corner of the screen, where
the recording picks it up; it closes when the recording stops. Omarchy's own
"with webcam" screen recording goes through blitzer too once
`blitzer-install --shim` is set up. Drag the overlay to move it, scroll to
resize, `m` mirrors, `s` cycles rounded/circle/square, `Escape` closes it.
`record.webcam = true` makes it the default, and `record.webcam_corner` and
`record.webcam_size` set where and how big it opens. The overlay
(`blitzer-cam`) has not been verified on a compositor yet; without it,
blitzer falls back to an `ffplay` window as Omarchy does.

### Configuration

TOML at `~/.config/blitzer/config.toml`; `blitzer config init` writes the
commented defaults. Worth knowing:

- `capture.actions`: what a capture does, e.g. `["save", "copy", "notify", "edit"]`.
  The editor's settings switch `save`, `copy` and `edit` here, and set
  `paths.screenshots`. With `edit` but not `save`, other editors than
  blitzer's are still given a saved file.
- `editor.colors`: the Default swatch palette. The first entry is the colour
  new tools draw with; `theme:accent` and other `theme:` names resolve
  through the active theme.
- `share.command`: your own upload command, `{file}` substituted, prints a URL.

The look follows the active Omarchy theme, light or dark; `blitzer theme`
prints what it found. The editor keeps its own state in
`~/.local/share/blitzer/`: per-tool settings in `editor-tools.json`, the
palette and My colors in `editor-swatches.json`.

## How it is built

### Part of Omarchy, not on top of it

blitzer composes the desktop's plumbing (grim, slurp, hyprpicker,
gpu-screen-recorder, wl-copy, tesseract, ffmpeg, Hyprland IPC, the bar's
recording indicator, the active theme) rather than replacing it. Omarchy 4
moved Hyprland's config to Lua and the bar and menu to Quickshell; blitzer
supports both generations and picks at install and run time.

| Seam | How blitzer uses it |
|---|---|
| `~/.config/hypr/bindings.lua` (Omarchy 4) or `bindings.conf` (before) | your file, never touched by `omarchy-update`. The installer appends one block that rebinds `PRINT` and friends and, in `bindings.lua`, makes the editor window float, centred and pinned |
| `OMARCHY_SCREENSHOT_EDITOR` | set to `blitzer-editor` (through `hl.env` on Omarchy 4), so Omarchy's own screenshot flow opens blitzer's editor |
| Omarchy's capture menu | before Omarchy 4: `~/.config/omarchy/extensions/menu.sh`, set up by the installer. On Omarchy 4 the menu extends through `omarchy-menu.jsonc`; the installer does not edit it and tells you so |
| `~/.local/bin` shims (opt-in, `--shim`) | argument-compatible `omarchy-capture-screenshot` / `-screenrecording` / `-text-extraction` |
| Recording indicator | blitzer runs the same `gpu-screen-recorder` and, on every start and stop, sends Waybar's `RTMIN+8` signal and Omarchy 4's `omarchy-shell -q omarchy.indicators refresh`, so either bar's stock indicator follows it. With `--shim`, the indicator's `--status` query is answered by blitzer |

Nothing under `~/.local/share/omarchy` is modified: `omarchy-update`
overwrites that directory, so anything written there would be silently
reverted.

### Components

Six binaries over two libraries without a GUI toolkit:

| Binary | Role |
|---|---|
| `blitzer` | the CLI; works in-process, so a key binding never waits on a daemon |
| `blitzer-daemon` | `org.omarchy.Blitzer` on the session bus: capture, record, history, pins, with signals |
| `blitzer-overlay` | native selection overlay (layer-shell, frozen frame, window snapping) |
| `blitzer-editor` | GTK4/libadwaita annotation editor |
| `blitzer-pin` | pin-to-screen floating preview |
| `blitzer-cam` | webcam picture-in-picture overlay for recordings |

`blitzer-core` (config, theme, Hyprland IPC, capture and record backends,
history) and `blitzer-annotate` (layer model, deterministic tiny-skia
renderer) carry no GUI toolkit, so both are unit- and golden-tested without
a display.

[ARCHITECTURE.md](ARCHITECTURE.md) has the component diagram, the data
formats, the D-Bus and CLI surface, a feature-by-feature comparison against
commercial capture suites, and the three riskiest assumptions in the
original spec and what was done about them. [docs/DBUS.md](docs/DBUS.md)
documents the service for third parties.

### Status

The libraries and the CLI are tested end to end: unit, golden image,
stubbed-tool CLI runs, a live D-Bus session, editor startup. The editor is
in daily use on Omarchy 4 with a real mouse; its interactions are also
covered by unit tests of the editor state, though no automated test drives
the pointer. The other Wayland surfaces (overlay, pin, webcam) compile but
have not been verified against a compositor. ARCHITECTURE.md §8 says exactly
what is proven and §10 lists the gaps.

### Deliberately not here

No cloud service, no account, no telemetry, no template store. Sharing is
`wl-copy`, a file, or your own upload command.

Generic scrolling capture is **experimental** and says so: Wayland has no
cross-application scroll API, so it injects wheel events through `ydotool`
and stitches frames. Full-page browser capture is the reliable path for the
common case. Face detection for redaction is not implemented; pattern-based
detection of emails, tokens, IBANs and card numbers is.

### Building a release

`packaging/release.sh` builds every package above from `HEAD` into
`dist/<version>/`, each inside a Docker container of the distribution it is
for, then installs each one into fresh containers to check that its
dependencies resolve and its binaries run. The version comes from
`Cargo.toml`.

```sh
packaging/release.sh                    # everything, tested and verified
packaging/release.sh --only deb,rpm     # a subset
packaging/release.sh --sign --publish   # sign checksums, tag, draft GitHub release
```

`--publish` pushes the tag `v<version>` and creates a *draft* release;
nothing is public until you publish it on GitHub. The AUR files land in
`dist/<version>/aur/`.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the
[code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities privately, as
[SECURITY.md](SECURITY.md) describes. Changes are listed in
[CHANGELOG.md](CHANGELOG.md).

## License

MIT, for the code. The name and logo are covered by
[TRADEMARKS.md](TRADEMARKS.md). blitzer is an independent project, not
affiliated with Omarchy or Hyprland. Reference material from [Omarchy](https://github.com/basecamp/omarchy)
(MIT, © David Heinemeier Hansson) is vendored under `compat/omarchy-reference/` for
compatibility testing, with attribution.
