# blitzer

**Screenshot, annotation and screen recording for Omarchy/Hyprland (Wayland).**

*Blitzer* is German for a speed camera: the thing that photographs you when
you least expect it. The notification after a capture reads **"Geblitzt."**

blitzer is not a cross-platform capture app ported to Linux. It is written for
one desktop — Arch + Hyprland as Omarchy assembles it — and it *composes*
that desktop's plumbing (grim, slurp, hyprpicker, gpu-screen-recorder,
Hyprland IPC, Waybar signals, the active theme) rather than replacing it.

## What it is, in Omarchy terms

Omarchy has no plugin system, so this is not a plugin. It is a package plus a
setup script that hooks into the seams Omarchy leaves for users:

| Seam | How blitzer uses it |
|---|---|
| `~/.config/hypr/bindings.conf` | your file, never touched by `omarchy-update` — the installer adds one block that rebinds `PRINT` and friends |
| `OMARCHY_SCREENSHOT_EDITOR` | set to `blitzer-editor`, so Omarchy's own screenshot flow opens blitzer's annotation editor |
| `~/.config/omarchy/extensions/menu.sh` | Omarchy's sanctioned extension hook — the Capture submenu of `omarchy-menu` starts driving blitzer |
| `~/.local/bin` shims (opt-in, `--shim`) | argument-compatible `omarchy-capture-screenshot` / `-screenrecording` / `-text-extraction` for scripts that call them by name |
| Waybar signal `RTMIN+8` | the stock `custom/screenrecording-indicator` keeps working, because blitzer runs the same `gpu-screen-recorder` binary and sends the same signal |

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

## Use

```sh
blitzer capture region              # select, save, copy, notify
blitzer capture window --edit       # active window, straight into the editor
blitzer capture --compat smart      # exactly what Omarchy's PRINT binding does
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

Tools: arrow, line, rectangle, ellipse, freehand, highlighter, text with
background box, callout, auto-numbered step markers, blur and pixelate
redaction, sampled fill-remove, spotlight, crop, border, shadow, padding.

## Architecture

Five binaries over two toolkit-free libraries:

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
Wayland surfaces — overlay, pin, webcam — compile but have never run against
a compositor, because there is none in the environment this was built in.
ARCHITECTURE.md §8 says exactly what is proven and §10 lists the gaps.

Read [ARCHITECTURE.md](ARCHITECTURE.md) for the component diagram, the data
formats, the D-Bus and CLI surface, a feature-by-feature comparison against
commercial capture suites (native / composed / degraded / rejected, with
reasons), and — first — the three riskiest assumptions in the original spec
and what was done about them. [docs/DBUS.md](docs/DBUS.md) documents the
service for third parties.

## Configuration

TOML at `~/.config/blitzer/config.toml`; `blitzer config init` writes the
commented defaults. The UI palette is derived from the active Omarchy theme
(`~/.config/omarchy/current/theme/`), light or dark, with no brand identity
of its own — `blitzer theme` prints what it resolved.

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
