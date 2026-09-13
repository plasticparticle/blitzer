# blitzer — Architecture

*Screenshot, annotation and screen recording tool for Omarchy/Hyprland (Wayland).*

This document is the contract for the code in this repository. It is written
before the code and kept in sync with it. Where the implementation is thinner
than the design, the section says so explicitly.

---

## 0. Spec challenge: the three riskiest assumptions

The build prompt was reviewed adversarially before any code was written. Three
assumptions carry most of the risk. Each has a stated alternative and a
decision.

### R1 — "GTK4/libadwaita overlay in < 150 ms"

**Why it is risky.** A cold GTK4 + libadwaita process pays for GObject type
registration, CSS parsing, icon-theme lookup, the GL/Vulkan renderer context
and the Wayland roundtrips before the first frame. On a typical laptop that is
120–300 ms *before* application code runs. libadwaita adds its own stylesheet
load. The 150 ms budget is therefore not a tuning problem, it is an
architecture problem. (Confidence: high; measured behaviour of gtk4-rs apps,
not a guess.)

**Alternatives considered.**

1. Pre-warm: keep a hidden GTK overlay resident in the daemon and only map it
   on demand. Works, but makes the daemon a GTK process (heavier, harder to
   run headless in CI, and GTK's main loop then owns the daemon).
2. Toolkit-free overlay: a `wlr-layer-shell` client built on
   `smithay-client-toolkit`, drawing with `tiny-skia` into an `wl_shm`
   buffer. Process start to mapped surface is single-digit milliseconds;
   the dominant cost becomes the frozen-frame capture itself.
3. Compose `slurp`. `slurp -r` accepts rectangles on stdin and snaps the
   selection to them — that *is* window snapping, for free, from
   `hyprctl clients -j`. Start-up is ≈ 20 ms.

**Decision.** (3) is the Tier‑1 default and is always available as the
fallback. (2) is `blitzer-overlay`, the native path: same CLI contract, adds a
frozen frame, dimming, live size label, window-rect snapping and keyboard
nudging. GTK is used **only** in the editor, where a 300 ms start is
acceptable and lazy. The daemon stays toolkit-free.

### R2 — "Drop-in replacement binary for `omarchy-cmd-screenshot` keeps bindings unchanged"

**Why it is risky.** Omarchy installs its scripts into
`~/.local/share/omarchy/bin` and **overwrites that directory on every
`omarchy-update`**. Replacing the file there is a fight we lose on the next
update. Shadowing via PATH depends on Omarchy's PATH ordering, which is not a
stable contract either. (Confidence: high for the overwrite behaviour; medium
for PATH ordering — it has changed between Omarchy releases.)

**Alternatives considered.**

1. Overwrite Omarchy's scripts. Rejected: silently reverted by updates.
2. PATH shim in `~/.local/bin`. Works today, fragile, invisible to the user.
3. Keep Omarchy's scripts untouched and ship **argument-compatible** CLI
   entry points: `blitzer capture --compat <mode>` and
   `blitzer record --compat <mode> [audio]` accept exactly the positional
   arguments Omarchy's scripts accept, produce the same filenames, notify
   through the same channel and send the same Waybar signal. The installer
   then adds *one* line to the user's own `~/.config/hypr/bindings.conf`
   (which Omarchy explicitly reserves for the user) rebinding `PRINT` etc.

**Decision.** (3), with (2) offered as an explicit, reversible opt-in
(`blitzer-install --shim`). The compat surface is tested against Omarchy's
current scripts (vendored in `compat/omarchy-reference/`, license-noted) so a
drift is caught by a test rather than by a user.

### R3 — "Webcam overlay composited in-app while recording with gpu-screen-recorder"

**Why it is risky.** `gpu-screen-recorder` (gsr) captures a monitor, window
or region *as displayed by the compositor* and encodes it on the GPU. It has
no API to inject an extra video layer. So "composited in-app" can mean only
two things: (a) draw the webcam as an always-on-top surface inside the
recorded region, so gsr records it like any other window — visually identical
to the "ffplay hack" the prompt dislikes, just cleaner; or (b) own the whole
pipeline (PipeWire screencast → our compositor → VA-API/NVENC encoder), which
throws away gsr's hardware path and its years of driver workarounds.
(Confidence: high.)

**Alternatives considered.**

1. (a) Layer-shell picture-in-picture window fed from the PipeWire camera
   node, with rounded mask, drag-to-move and size presets. The overlay is a
   real Wayland surface, so it also works for *any* recorder, including
   `wf-recorder` and OBS.
2. (b) Own pipeline via `wf-recorder`-style screencopy + ffmpeg filter
   graph. Full control, worse efficiency, much more code, more bugs.
3. Both, behind a backend switch.

**Decision.** (1) now, as `blitzer-cam` (Tier 1, honest label "PiP
overlay"). (2) is reserved as a `record.backend = "ffmpeg-compose"` option
and not implemented in this iteration. The prompt's distinction "not the
ffplay-window hack" is, on Wayland with gsr, a distinction about *quality of
the overlay window*, not about the compositing model — and the document says
so rather than pretending otherwise.

### Further points challenged (shorter)

- **OCR-index-everything** is a privacy sink: full-text of every screen you
  ever captured, in a plain SQLite file. Default **off**; per-capture opt-in
  and a global `history.ocr_index = true`.
- **Face detection** needs an ONNX model (20–50 MB) plus an inference
  runtime. Rejected for this iteration; regex-based PII (emails, tokens,
  IBANs, key material) is implemented, faces are documented as "not
  provided".
- **Scrolling capture via `ydotool`** needs `ydotoold` running and uinput
  permission. It is shipped as *experimental* with a capability check that
  tells the user exactly which prerequisite is missing, and the browser
  full-page path is the recommended route.
- **Stack**: Rust + GTK4/libadwaita for the editor only; toolkit-free
  everywhere else. Iced was rejected because its Wayland/layer-shell story is
  still weaker than sctk-direct, and because a GTK editor inherits
  libadwaita's automatic Omarchy-adjacent dark/light handling.

---

## 1. Components

```
                    ┌──────────────────────────────────────────────┐
  Hyprland binds    │              blitzer  (CLI, thin)            │
  walker / menu ───▶│  capture · record · edit · ocr · history ·   │
  shell scripts     │  pin · cam · trim · daemon · --json --dry-run│
                    └───────┬──────────────────────────┬───────────┘
                            │ D-Bus (session bus)      │ fallback: in-process
                            ▼                          ▼
        ┌──────────────────────────────┐   ┌────────────────────────────┐
        │  blitzer-daemon              │   │  blitzer-core (library)    │
        │  org.omarchy.Blitzer         │──▶│  config · theme · xdg ·    │
        │  · capture/record sessions   │   │  hyprctl · capture backends│
        │  · history DB (SQLite/FTS5)  │   │  (grim/screencopy) ·       │
        │  · recording state + waybar  │   │  recorders (gsr/wf) ·      │
        │  · pins registry             │   │  notify · clipboard        │
        └────┬──────────────┬──────────┘   └────────────────────────────┘
             │ spawn        │ spawn
             ▼              ▼
  ┌──────────────────┐  ┌──────────────────────────┐  ┌────────────────────┐
  │ blitzer-overlay  │  │ blitzer-editor (GTK4/adw)│  │ blitzer-annotate   │
  │ sctk layer-shell │  │ lazy, heavy, view over   │─▶│ layer model +      │
  │ frozen frame,    │  │ the annotate model       │  │ tiny-skia renderer │
  │ snapping, <150ms │  └──────────────────────────┘  │ (.blitz, golden    │
  └──────────────────┘                                │  tests, no GUI)    │
                                                      └────────────────────┘
  ┌──────────────────┐  ┌──────────────────────────┐
  │ blitzer-cam      │  │ blitzer-pin              │
  │ PiP webcam       │  │ always-on-top preview    │
  │ (PipeWire node)  │  │ (layer-shell overlay)    │
  └──────────────────┘  └──────────────────────────┘
```

| Crate / binary     | Kind    | Toolkit | Purpose |
|--------------------|---------|---------|---------|
| `blitzer-core`     | lib     | none    | Everything that is neither UI nor process lifetime: config, theme, paths, filenames, `hyprctl` JSON client, capture and record backends, notification, clipboard, cursor toggle, Waybar signal, history DB. |
| `blitzer-annotate` | lib     | none    | Non-destructive layer graph, `.blitz` (de)serialisation, `tiny-skia` renderer, effects (blur, pixelate, border, shadow, background fill), golden-image tests. |
| `blitzer`          | bin     | none    | The CLI. Talks to the daemon over D-Bus when it is running, otherwise executes the verb in-process. Every verb supports `--json` and `--dry-run`. |
| `blitzer-daemon`   | bin     | none    | Owns long-lived state: `org.omarchy.Blitzer` on the session bus, recording session, history, pin registry. Optional — nothing in Tier 1 *requires* it. |
| `blitzer-overlay`  | bin     | sctk    | Native selection overlay. Prints a `slurp`-compatible geometry string. |
| `blitzer-editor`   | bin     | GTK4    | Annotation editor. Opens PNG or `.blitz`, saves `.blitz`, exports flattened PNG. |
| `blitzer-pin`      | bin     | sctk    | Pin-to-screen floating preview (layer-shell overlay layer, click-through toggle, scroll to zoom). |
| `blitzer-cam`      | bin     | sctk    | Webcam picture-in-picture surface from a PipeWire camera node. |

Why libraries are toolkit-free: `blitzer-annotate` must produce
byte-identical output in CI without a display. `tiny-skia` is a pure-Rust
Skia subset with deterministic anti-aliasing; cairo is not deterministic
across versions/platforms and pulls in GTK's dependency tree.

### 1.1 Process model and the 150 ms path

```
PRINT pressed
  └─ hyprland exec: blitzer capture region            t = 0
       ├─ parse args, read config (TOML, ~1 ms)
       ├─ hyprctl clients -j + monitors -j  (socket, ~2 ms)
       ├─ toggle cursor:no_hardware_cursors if configured
       ├─ frozen frame: grim -t ppm - (≈30–70 ms on 4K)   ─┐ only for
       ├─ spawn blitzer-overlay (sctk, ≈5 ms to first map) ─┘ native overlay
       │      or: slurp -r < window rects (≈20 ms)
       ├─ user selects … (not counted)
       ├─ grim -g "<geom>" <file>   (or crop of frozen frame → no second capture)
       ├─ post: wl-copy / notify / history insert / open editor
       └─ exit
```

The daemon is deliberately *not* on this path. If it is running, the CLI
tells it about the result (`History.Add`) fire-and-forget; if it is not, the
CLI writes the history row itself.

---

## 2. Omarchy seams

| Omarchy piece | How blitzer composes with it |
|---|---|
| `PRINT` → `omarchy-cmd-screenshot [smart|region|window|output|display]` | `blitzer capture --compat <same args>`; installer rebinds in `~/.config/hypr/bindings.conf`. Filenames identical: `screenshot-YYYY-MM-DD_HH-MM-SS.png`. |
| `omarchy-cmd-screenrecord [region|output] [audio]` | `blitzer record --compat <same args>`. Second call stops. Filenames `screenrecording-YYYY-MM-DD_HH-MM-SS.mp4`. |
| `OMARCHY_SCREENSHOT_DIR`, `OMARCHY_SCREENRECORD_DIR`, `XDG_PICTURES_DIR`, `XDG_VIDEOS_DIR` | Read in that precedence; config file can override; `--out` wins over all. |
| `omarchy-notification-send` | Used when present, `notify-send` otherwise. Text after a capture: **"Geblitzt."** |
| Waybar `custom/screenrecording-indicator` (`signal = 8`) | `pkill -RTMIN+8 waybar` on start/stop/pause. The signal number is configurable (`record.waybar_signal`). |
| `cursor:no_hardware_cursors` toggle | `capture.cursor = "auto"` sets it to `true` for the capture and restores the previous value; `"include"`/`"exclude"` force. |
| Theme `~/.config/omarchy/current/theme/` | `core::theme` reads `colors.toml` if present, else parses `alacritty.toml` `[colors]`, else `waybar.css` `@define-color`; `light.mode` marker selects light. Result feeds overlay/pin/editor CSS. |
| walker / omarchy-menu | Every verb is a one-liner; `blitzer menu-entries --json` emits the entries for a custom menu. |
| `hyprctl` | `clients -j`, `monitors -j`, `cursorpos -j`, `activewindow -j`, `keyword`, `dispatch`. Via `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock` directly (no subprocess) with `hyprctl` subprocess fallback. |

---

## 3. CLI surface

All verbs: `--json` (machine output on stdout, nothing else on stdout),
`--dry-run` (print the plan, execute nothing that has side effects),
`--config <file>`, `-q/--quiet`.

```
blitzer capture [region|window|output|screen|smart] [--delay N] [--cursor auto|include|exclude]
                [--out FILE] [--copy] [--no-copy] [--edit] [--pin] [--overlay native|slurp]
                [--freeze] [--compat MODE]
blitzer record  [start|stop|pause|resume|toggle|status] [region|window|output]
                [--audio mic|system|both|none] [--webcam] [--gif] [--codec h264|av1|hevc]
                [--fps N] [--out FILE] [--backend gsr|wf] [--compat MODE [audio]]
blitzer edit    <file.png|file.blitz> [--export FILE]
blitzer ocr     <file|region> [--lang deu+eng] [--copy] [--index]
blitzer history [list|show ID|search QUERY|tag ID TAG|rm ID|open ID|last] [--limit N]
blitzer pin     <file> [--at X,Y] [--scale F]
blitzer cam     [start|stop|toggle] [--device NODE] [--size S|M|L] [--corner tl|tr|bl|br]
blitzer trim    <video> --from T --to T [--out FILE]
blitzer scroll  [--experimental] [--browser chromium|firefox|auto] [--url URL]
blitzer daemon  [run|status|stop]
blitzer theme   [--json]           # prints the derived palette (debugging)
blitzer doctor                     # checks every external tool and permission
```

Exit codes: 0 ok, 1 generic error, 2 usage, 3 user cancelled selection,
4 missing external tool (name in stderr / json), 5 daemon unreachable when
required.

`--json` schema (stable, additive):

```json
{ "ok": true, "verb": "capture", "path": "...png", "geometry": {"x":0,"y":0,"w":1,"h":1},
  "copied": true, "history_id": 42, "duration_ms": 87, "warnings": [] }
{ "ok": false, "verb": "capture", "error": {"code": "tool_missing", "tool": "grim", "message": "..."} }
```

---

## 4. D-Bus API — `org.omarchy.Blitzer`

Bus name `org.omarchy.Blitzer`, object path `/org/omarchy/Blitzer`. Session
bus. Activatable via a `.service` file, so `busctl --user call
org.omarchy.Blitzer ...` starts it on demand. Full method signatures and
examples live in `docs/DBUS.md`; summary:

| Interface | Members |
|---|---|
| `org.omarchy.Blitzer.Capture` | `Capture(a{sv} options) → (s path, a{sv} result)`; signal `CaptureDone(s path, a{sv} result)` |
| `org.omarchy.Blitzer.Record` | `Start(a{sv}) → s path`, `Stop() → s path`, `Pause()`, `Resume()`, `Toggle()`, property `State` (`idle|recording|paused`), property `CurrentFile`, property `Elapsed` (u seconds); signal `StateChanged(s state, s path)` |
| `org.omarchy.Blitzer.History` | `Add(s path, a{sv} meta) → x id`, `List(u limit) → aa{sv}`, `Search(s query, u limit) → aa{sv}`, `Get(x id) → a{sv}`, `Remove(x id)`, `Tag(x id, s tag)`; signal `Added(x id, s path)` |
| `org.omarchy.Blitzer.Pin` | `Pin(s path, a{sv}) → u pin_id`, `Unpin(u)`, `List() → au` |
| `org.omarchy.Blitzer.Cam` | `Start(a{sv})`, `Stop()`, property `Active` |
| `org.freedesktop.DBus.Properties`, `Introspectable`, `Peer` | standard |

`a{sv}` option keys mirror the CLI flags (`mode`, `delay`, `cursor`,
`copy`, `edit`, `out`, `audio`, `webcam`, `gif`, `codec`, `fps`).

Waybar example (no daemon needed, but nicer with it):

```jsonc
"custom/screenrecording-indicator": {
  "exec": "blitzer record status --json | jq -r '.waybar'",
  "return-type": "json", "signal": 8, "interval": "once",
  "on-click": "blitzer record stop"
}
```

---

## 5. Data formats

### 5.1 Config — `~/.config/blitzer/config.toml`

Generated with documented defaults by `blitzer config init`. See
`config/default.toml` for the authoritative, commented file. Sections:
`[paths]`, `[capture]`, `[record]`, `[editor]`, `[history]`, `[share]`,
`[ocr]`, `[experimental]`. Env vars override the `[paths]` section; CLI flags
override everything.

### 5.2 `.blitz` project

Sidecar JSON next to the source image. `foo.png` + `foo.blitz`. The JSON
references the source by relative path and stores a SHA-256 of it so a
replaced source is detected (the editor then offers to re-link). Layers are
never destructive; export flattens.

```json
{
  "blitz": 1,
  "source": { "path": "screenshot-2026-09-13_12-40-00.png", "sha256": "…", "width": 2560, "height": 1440 },
  "canvas": { "crop": {"x":0,"y":0,"w":2560,"h":1440}, "background": null,
              "border": {"radius":12,"width":0,"color":"#00000000"},
              "shadow": {"blur":24,"offset":[0,8],"color":"#00000080"},
              "padding": 0 },
  "layers": [
    { "id": "l1", "kind": "arrow", "from": [100,100], "to": [400,300], "stroke": {"color":"#ff5555","width":6}, "head": "filled", "visible": true },
    { "id": "l2", "kind": "step", "at": [500,200], "n": 1, "size": 40, "fill": "#ff5555", "text": "#ffffff" },
    { "id": "l3", "kind": "pixelate", "rect": {"x":0,"y":0,"w":300,"h":80}, "block": 12 },
    { "id": "l4", "kind": "text", "at": [600,600], "text": "Hallo", "font": {"family":"sans","size":32,"weight":700}, "color":"#ffffff", "box": {"fill":"#000000aa","radius":6,"padding":8} },
    { "id": "l5", "kind": "fill-remove", "rect": {"x":10,"y":10,"w":100,"h":40}, "sample": "edges" }
  ]
}
```

Layer kinds (Tier 2): `rect`, `ellipse`, `line`, `arrow`, `freehand`,
`highlighter`, `text`, `callout`, `step`, `blur`, `pixelate`, `fill-remove`,
`image`, `spotlight`. Unknown kinds are preserved verbatim on load/save
(forward compatibility) and skipped by the renderer with a warning.

Why sidecar rather than a PNG `iTXt` chunk: a PNG that *looks* unannotated in
every viewer but carries edits is surprising, and metadata-stripping tools
(and most upload services) would silently discard the work.

### 5.3 History — `$XDG_DATA_HOME/blitzer/history.db`

SQLite, WAL mode. Tables `captures(id, path, kind, created_at, width,
height, duration_ms, geometry, monitor, app_class, title, sha256, thumb_path,
blitz_path)`, `tags(capture_id, tag)`, `ocr(capture_id, lang, text)` with an
FTS5 virtual table `ocr_fts` (only populated when OCR indexing is on).
Thumbnails are 256 px WebP in `$XDG_CACHE_HOME/blitzer/thumbs/`.

### 5.4 Filenames

`screenshot-%Y-%m-%d_%H-%M-%S.png`, `screenrecording-%Y-%m-%d_%H-%M-%S.mp4`
(`.gif` for GIF). Collisions within one second get `-2`, `-3` suffixes.

---

## 6. Feature matrix vs. commercial capture suites

Legend: **native** = implemented in this codebase; **composed** = an existing
Wayland tool does the job and blitzer orchestrates it; **degraded** = works
with stated limits; **rejected** = not built, with the reason.

| Feature class (commercial suite) | Status | How / why |
|---|---|---|
| All-in-one capture (image or video from one entry) | native | `blitzer capture smart` + `record toggle`; single overlay, `V` switches to video. |
| Region / window / fullscreen / monitor | native + composed | Overlay (native or slurp) + `grim`; window rects from `hyprctl`. |
| Window snapping during selection | native | `hyprctl clients -j` rects; snapped in overlay / `slurp -r`. |
| Frozen-screen selection | native | Overlay shows a `grim` frame; final image is cropped from it (no second capture → what you saw is what you get). |
| Delay timer | native | `--delay`; countdown notification. |
| Cursor include/exclude | native | `cursor:no_hardware_cursors` toggle, `grim -c`. |
| Copy / save / annotate / pin instant actions | native | Post-capture actions in config and flags. |
| Pin to screen ("Capture Window stays on top") | native | `blitzer-pin`, layer-shell overlay layer, scroll to zoom, click-through toggle. |
| Video recording region/window/screen | composed | `gpu-screen-recorder` (default) or `wf-recorder`. |
| Mic + system audio mix | composed | gsr `-a default_output|default_input|default_output\|default_input` (PipeWire). wf-recorder: single source. |
| Webcam overlay | **degraded** | PiP layer-shell window recorded as part of the screen (see R3). No in-stream composite. |
| Pause / resume recording | composed / degraded | gsr: `SIGUSR2` toggles pause. wf-recorder: not supported → reported. |
| GIF output | composed | Record MP4, then `ffmpeg palettegen/paletteuse`; or gsr `-c gif` when available. |
| MP4 h264 / hevc / av1 | composed | gsr `-k h264|hevc|av1`. |
| Waybar recording indicator | native | Signal-compatible with Omarchy's module. |
| Screen-draw while recording | rejected (this iteration) | Needs an input-transparent layer-shell drawing surface; planned as `blitzer draw`. |
| Trimming | composed | `ffmpeg -ss/-to -c copy` keyframe-accurate; precise re-encode optional. |
| Non-destructive annotation layers | native | `blitzer-annotate` model, `.blitz` sidecar. |
| Arrows, lines, shapes, freehand | native | tiny-skia paths. |
| Callouts | native | text + tail polygon. |
| Step tool (auto-numbered) | native | `step` layer with auto-increment. |
| Text with background box | native | `fontdue`/`cosmic-text` layout. |
| Highlighter | native | multiply-blend stroke. |
| Blur / pixelate redaction | native | box-blur ×3 (≈ Gaussian) and block average, applied to the source region. |
| Crop, border, shadow, padding, rounded corners, background | native | canvas properties. |
| Spotlight / dim outside region | native | `spotlight` layer. |
| Magnify | degraded | `image` layer with scaled crop of source (no lens outline). |
| Smart eraser / "Simplify" | native (basic) | `fill-remove`: fills region with median colour sampled from its edges. Not content-aware inpainting. |
| Smart move (move elements, backfill) | rejected | Requires inpainting; no local model in scope. |
| Stamps / sticker library | degraded | `image` layer from any PNG; no bundled asset store (non-goal). |
| Capture history / library | native | SQLite + thumbnails; `history` verb; editor gallery. |
| Tags, search | native | tags table, FTS5 over title/app/OCR. |
| Grab text (OCR) | composed (feature `ocr`) | `tesseract` CLI; region or file; to clipboard. |
| OCR index of all captures | native, **off by default** | privacy: opt-in. |
| Redaction assist (emails/tokens) | native (feature `redact`) | Regex over OCR word boxes → proposed `pixelate` layers. |
| Redaction assist (faces) | rejected | Needs ONNX model + runtime; too heavy for this iteration. |
| Scrolling capture (generic) | **experimental** (feature `scroll`) | `ydotool` wheel + repeated capture + normalised cross-correlation stitch in pure Rust. Requires `ydotoold`. |
| Full-page browser capture | native (feature `scroll`) | Chromium CDP `Page.captureScreenshot{captureBeyondViewport}`; Firefox `--screenshot`. The recommended path. |
| Panoramic capture | rejected | Same problem as scrolling, horizontally; no demand signal. |
| Templates / combine images | rejected | Non-goal (asset stores); `image` layer covers ad-hoc composition. |
| Cloud sharing, accounts | rejected | Non-goal. `share.command` runs any user upload script and gets the URL back. |
| Share destinations (Slack, etc.) | degraded | via `share.command`. |
| Presets / profiles | native | `[[profile]]` tables in config, `--profile NAME`. |
| Capture metadata ("capture info") | native | app class, title, monitor, geometry stored in history and `.blitz`. |
| Video from images / video editor | rejected | Out of scope; trimming only. |
| Translate text | rejected | Cloud. |
| Telemetry | rejected | Non-goal. |

---

## 7. Feature flags (Cargo)

| Feature | Default | Gates |
|---|---|---|
| `native-overlay` | on | builds `blitzer-overlay` (sctk). Off → slurp only. |
| `editor` | on | builds `blitzer-editor` (GTK4/libadwaita). |
| `ocr` | off | `blitzer ocr`, history OCR indexing (needs `tesseract` at runtime). |
| `redact` | off | PII detection (implies `ocr`). |
| `scroll` | off | experimental scrolling capture + browser full-page. |
| `cam` | on | `blitzer-cam` PiP (needs PipeWire at runtime). |

Runtime absence of a tool is never a build error: `blitzer doctor` lists what
is missing and every verb fails with exit code 4 and a `tool_missing` error.

---

## 8. Testing

- `blitzer-annotate`: golden-image tests. Each fixture is a `.blitz` +
  expected PNG under `crates/blitzer-annotate/tests/golden/`. Comparison is
  exact bytes on the raw RGBA buffer (tiny-skia is deterministic). Regenerate
  with `BLITZER_UPDATE_GOLDEN=1 cargo test -p blitzer-annotate`.
- `blitzer-core`: unit tests for filename generation, config precedence,
  theme parsing (fixtures from real Omarchy themes), `hyprctl` JSON parsing,
  compat argument mapping against the vendored Omarchy scripts.
- Integration: `.github/workflows/ci.yml` runs an Arch container with
  Hyprland in headless mode (`WLR_BACKENDS=headless`, `WLR_RENDERER=pixman`),
  starts `blitzer-daemon`, and exercises `capture output`, `record start/stop`
  with `wf-recorder`, `history list --json`, and the D-Bus surface via
  `busctl`. This workflow is written but **not executed in this
  development environment** (no compositor here); expect to iterate on it.

---

## 9. What this iteration implements vs. designs

| Area | State |
|---|---|
| ARCHITECTURE.md, D-Bus doc, config, packaging, installer, compat scripts | done |
| `blitzer-core` (paths, config, theme, hyprctl, capture, record, notify, clipboard, history) | done |
| `blitzer` CLI with `--json`/`--dry-run` on every verb | done |
| `blitzer-daemon` (zbus, Capture/Record/History/Pin) | done |
| `blitzer-annotate` model + renderer + golden tests | done |
| `blitzer-overlay` native (sctk) | done: region select, frozen frame, window snapping, keyboard, size label |
| `blitzer-editor` GTK4 | done: open/save/export, tool palette (select, arrow, rect, ellipse, line, freehand, highlighter, text, step, blur, pixelate, crop), undo/redo, theme colours |
| `blitzer-pin` | done |
| `blitzer-cam` | designed; implemented as a `mpv`/`pw-cat`-free sctk stub only if PipeWire bindings are present at build time (see crate README) |
| `ocr`, `redact`, `scroll`, `trim` | behind feature flags; `ocr`/`trim`/browser full-page complete, generic `scroll` experimental |
| Headless Hyprland CI | workflow written, not run here |
