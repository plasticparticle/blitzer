# blitzer

**Screenshot, annotation and screen recording for Omarchy/Hyprland.**

A *Blitzer* is the roadside camera that photographs you at the exact moment
you would rather it did not. This one is on your side, is considerably faster,
and does not mail you anything three weeks later.

```
┌──────────────────────────────────────────┐
│  Geblitzt.                               │
│  screenshot-2026-09-13_22-04-11.png      │
│  1920×1080 · copied to clipboard         │
└──────────────────────────────────────────┘
```

That is the entire user interface for the common case. You press `PRINT`, you
drag a box, it is on your clipboard. Everything below is what happens when the
common case is not enough.

---

## Why this exists

Omarchy already takes screenshots. It calls `grim`, pipes a rectangle through
`slurp`, hands the result to `satty`, and it works. So the honest question is
what a whole application adds, and the honest answer is four things:

1. **Your edits stay editable.** `satty` flattens. blitzer writes a `.blitz`
   sidecar next to the PNG, so the arrow you drew last Tuesday is still an
   arrow you can move today, not a permanent red smear.
2. **Captures stop disappearing into `~/Pictures`.** There is a searchable
   history with thumbnails, tags, and optional full-text search over text
   found *inside* your screenshots.
3. **One gesture decides photo or video.** Drag a region, press `V`, and the
   same rectangle becomes a recording instead of a still.
4. **It is one thing instead of five.** One config file, one D-Bus service,
   one CLI, one theme.

What it does *not* do is replace anything. `grim` still takes the picture.
`gpu-screen-recorder` still encodes the video. `hyprctl` still knows where the
windows are. blitzer is the part that was missing, not a rewrite of the parts
that were not.

---

## Try it without installing anything

The fastest path from `git clone` to a screenshot on your clipboard. No
`makepkg`, no `sudo`, nothing written outside the repo.

```sh
git clone https://github.com/plasticparticle/blitzer
cd blitzer
cargo build --workspace          # a few minutes cold; the gtk4 bindings
                                 # dominate. Incremental builds are seconds.
./dev capture region
```

That is it. The binaries find each other by looking in their own directory, so
nothing needs to be on `PATH` and nothing needs to be installed. A build in
`target/debug` drives *its own* overlay and editor — never an installed copy,
which is the kind of confusion that eats an afternoon.

`./dev` is a thin wrapper that builds first and then runs:

| Command | What it does |
|---|---|
| `./dev capture region` | any `blitzer` verb, straight from `target/` |
| `./dev editor shot.png` | a specific binary: `editor`, `overlay`, `pin`, `cam`, `daemon` |
| `./dev sandbox capture region` | same, but config, history and captures go to `.dev-sandbox/` |
| `./dev bindings` | prints Hyprland binds pointing at this build, ready to paste |
| `./dev check` | fmt, clippy, unit, golden, CLI, D-Bus and editor tests |
| `./dev watch` | rebuild on save (needs `cargo-watch`) |
| `./dev --release …` | same, optimised |

**Use `sandbox` while developing.** Without it, a dev build writes to your real
`~/Pictures`, your real history database and your real config. With it,
everything lands in `.dev-sandbox/` and `./dev clean-sandbox` makes it all go
away.

To drive a dev build from the keyboard without touching your permanent config:

```sh
hyprctl keyword bind ",PRINT,exec,$PWD/target/debug/blitzer capture region"
```

That binding lives until the next `hyprctl reload`, which is exactly as long
as you want an experiment to live.

**Build dependencies** (Arch): `rust`, `gtk4`, `libadwaita`, `libxkbcommon`,
`wayland`, `pkgconf`. SQLite is compiled in, so it is not on that list.
**Runtime**, for the parts you actually use: `grim` always, plus `slurp` and
`hyprpicker` for selection, `wl-clipboard` to copy, `gpu-screen-recorder` to
record, `ffmpeg` for GIFs and trimming, `tesseract` for OCR. `./dev doctor`
tells you which of those you are missing and what each one is for.

---

## Installing it properly

```sh
cd packaging && makepkg -si
blitzer-install          # bindings, config, editor hook, menu entries
blitzer doctor           # sanity check
```

`blitzer-install --shim` additionally shadows Omarchy's own capture commands in
`~/.local/bin`, for scripts that call them by name. `blitzer-install --remove`
undoes every last bit of it. Nothing is written to
`~/.local/share/omarchy`, because `omarchy-update` overwrites that directory
and silently reverting your setup is a rude thing for software to do.

---

## The tour

**Capture.**

```sh
blitzer capture region          # drag a box
blitzer capture window          # the focused window, no interaction
blitzer capture pick            # click a window, snapped to its edges
blitzer capture output          # this monitor
blitzer capture region --pin    # …and leave it floating on top
blitzer capture region --no-save  # clipboard only, no file
blitzer capture --delay 3000 output
```

The selection overlay freezes the screen first, so the tooltip you were trying
to capture does not vanish the instant you reach for the mouse. It snaps to
window edges. A click without a drag takes the window under the cursor. And
pressing `V` mid-selection abandons the screenshot and records that rectangle
instead.

**Record.**

```sh
blitzer record start region --audio both
blitzer record pause            # and resume
blitzer record stop             # or just press the same key again
blitzer record start region --gif
blitzer record start output --webcam
```

Hardware-encoded through `gpu-screen-recorder`, with `wf-recorder` as the
fallback. The Waybar indicator you already have keeps working, because blitzer
sends the same signal to the same module. Recordings get the first 100 ms of
encoder warm-up trimmed and their audio normalised, because that is what
Omarchy does and consistency beats cleverness.

**Edit.**

```sh
blitzer edit                    # the last capture
blitzer edit shot.png
blitzer edit project.blitz --export flat.png
```

Arrows, boxes, ellipses, freehand, highlighter, text with a backing box,
callouts, auto-numbered step markers, blur, pixelate, a sampled fill-remove
for making things disappear, spotlight, crop, border, shadow, padding. All of
it non-destructive, all of it still there when you reopen the file.

**Find.**

```sh
blitzer history --gui           # thumbnails, search, right-click actions
blitzer history                 # the same, as text, for scripts
blitzer history search invoice  # titles, apps, tags — and OCR'd text
blitzer ocr region --copy       # grab text off the screen
```

OCR indexing of every capture is **off by default**. A searchable plain-text
record of everything that has ever been on your screen is a wonderful feature
and a terrible accident, so you have to ask for it.

Everything takes `--json` for scripting and `--dry-run` to see what would
happen without it happening.

---

## Living in Omarchy

Omarchy has no plugin system, so blitzer is a package plus a setup script that
uses the seams Omarchy deliberately leaves open:

| Seam | Use |
|---|---|
| `~/.config/hypr/bindings.conf` | your file, never overwritten by updates |
| `OMARCHY_SCREENSHOT_EDITOR` | Omarchy's own screenshot flow opens blitzer's editor |
| `~/.config/omarchy/extensions/menu.sh` | the sanctioned hook; the Capture menu now drives blitzer |
| Waybar signal `RTMIN+8` | the stock recording indicator, untouched and still working |
| `~/.config/omarchy/current/theme/` | the UI palette, light or dark, follows your theme |

blitzer ships no colours of its own. If your desktop is Tokyo Night, so is the
selection overlay. There is no logo, no accent colour of ours, and no mascot.

---

## Under the hood

Six binaries over two libraries that contain no GUI toolkit at all — which is
why the interesting parts can be tested without a screen.

| | |
|---|---|
| `blitzer` | the CLI. Runs everything in-process, so a keybinding never waits on a daemon |
| `blitzer-daemon` | `org.omarchy.Blitzer` on D-Bus, with signals, for Waybar and scripts |
| `blitzer-overlay` | the selection overlay: layer-shell, frozen frame, window snapping |
| `blitzer-editor` | the annotation editor, GTK4 and libadwaita |
| `blitzer-pin` | a capture, floating on top, click-through when you press `x` |
| `blitzer-cam` | webcam picture-in-picture for recordings |

The renderer is `tiny-skia` rather than cairo, on purpose: it is deterministic,
which means the annotation engine has golden-image tests that compare bytes
rather than vibes.

[ARCHITECTURE.md](ARCHITECTURE.md) has the component diagram, the data
formats, a feature-by-feature comparison against commercial capture suites
(native / composed / degraded / rejected, each with a reason), and — first —
the three riskiest assumptions in the original brief and what went wrong with
one of them. [docs/DBUS.md](docs/DBUS.md) documents the service.

---

## Things that will not happen

No cloud. No account. No telemetry. No "Pro" tier. No sticker library, no
template marketplace, no AI that offers to write a caption for your bug report.
No Windows build.

Sharing is `wl-copy`, a file path, or a command you configure yourself:

```toml
[share]
command = "curl -s -F 'file=@{file}' https://0x0.st"
```

blitzer runs it, catches the URL, puts it on your clipboard, and has no opinion
about where it went.

---

## Honesty section

Two features are labelled experimental, and they mean it.

**Scrolling capture** has no reliable implementation on Wayland, because there
is no cross-application scroll API and there is not going to be one. blitzer
does it by injecting wheel events with `ydotool` and stitching the frames by
image correlation. It works on a plain document and falls apart on anything
with a sticky header. It refuses to run until you enable it in the config. For
web pages, `blitzer scroll --url …` does full-page browser capture and simply
works, which is why it is the recommended path and the experimental one is not.

**The webcam overlay** is a floating window that the recorder happens to film,
not a layer composited into the video stream. With hardware-encoded capture
there is no third option that is not a rewrite of the encoder. It is a nicer
window than the `ffplay` one — it reads the camera itself, YUYV or MJPEG, and
splices in the Huffman tables that most webcams leave out — but it is still a
window, and that is the whole of the improvement.

And the part that matters most: this was built in an environment with no
Wayland compositor. The libraries, the CLI and the D-Bus service are tested
properly. The editor is known to start and construct its interface. **The
overlay, the pin and the webcam have never once run against a real
compositor.** They compile, their logic is unit-tested, and their first
contact with a live Hyprland will find bugs. ARCHITECTURE.md §8 lists exactly
what is proven and §10 lists what is not. Bug reports from that first contact
are the single most useful thing you could send.

---

## Contributing

```sh
./dev check     # everything CI runs, in one command
```

Golden-image tests compare the annotation renderer byte for byte. If you
changed the renderer on purpose, `BLITZER_UPDATE_GOLDEN=1 cargo test -p
blitzer-annotate` regenerates them — then look at the diff before committing
it, because that is the only moment anyone will.

---

MIT. Reference material from [Omarchy](https://github.com/basecamp/omarchy)
(MIT, © Basecamp) is vendored under `compat/omarchy-reference/` so the
compatibility layer is tested against the real thing instead of a memory of it.
