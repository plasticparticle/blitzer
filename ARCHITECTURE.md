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

**Why it is risky.** Two independent reasons, and checking the second one
invalidated part of the brief.

1. Omarchy installs its scripts into `~/.local/share/omarchy/bin` and
   **overwrites that directory on every `omarchy-update`**. Replacing a file
   there is reverted by the next update. Shadowing via PATH depends on
   Omarchy's PATH ordering, which is not a stable contract either.
2. **`omarchy-cmd-screenshot` and `omarchy-cmd-screenrecord` do not exist.**
   The scripts are called `omarchy-capture-screenshot`,
   `omarchy-capture-screenrecording` and `omarchy-capture-text-extraction`,
   and their arguments are nothing like the brief's: screenshot takes
   `[smart|region|windows|fullscreen] [slurp|copy|save] [--editor=<name>]`,
   recording takes `--with-desktop-audio --with-microphone-audio
   --with-webcam --webcam-device= --resolution= --stop-recording`. Building
   a "drop-in replacement" against the names in the brief would have shipped
   a compat layer compatible with nothing. (Confidence: high — the current
   scripts are vendored verbatim in `compat/omarchy-reference/`.)

**Alternatives considered.**

1. Overwrite Omarchy's scripts. Rejected: silently reverted by updates.
2. PATH shim in `~/.local/bin`. Works today, fragile, invisible to the user.
3. Keep Omarchy's scripts untouched and hook the seams Omarchy explicitly
   leaves to the user: `~/.config/hypr/bindings.conf`, the
   `OMARCHY_SCREENSHOT_EDITOR` environment variable, and the
   `~/.config/omarchy/extensions/menu.sh` extension hook that
   `omarchy-menu` sources at the end of its own definitions.

**Decision.** (3) as the default, (2) as an explicit, reversible opt-in
(`blitzer-install --shim`, which installs shims under the *current* names).
`blitzer capture --compat` and `blitzer record --compat` accept the real
argument vocabulary — both today's flags and the older positional spelling —
and `blitzer-install --remove` undoes every hook.

**Consequences of the correction.** Three further assumptions in the brief
fell with it, all handled in the code rather than papered over:

- *Cursor.* Omarchy toggles `cursor:no_hardware_cursors` in its own capture
  script, through `hyprctl eval "hl.config({...})"` since the Lua config
  provider rejects `hyprctl keyword` outright. blitzer's `hypr::keyword` does
  the same, with `keyword` as the legacy fallback. Beyond that it relies
  on grim's default (no cursor) and gets a frozen frame from
  `hyprpicker -r -z`, kept alive until grim has finished. blitzer does the
  same; `cursor = "exclude"` is the only setting that touches the Hyprland
  option, and it restores it.
- *Frozen selection.* Composed, not native: `hyprpicker` in the slurp path,
  a grim frame in the native overlay.
- *Waybar.* The stock indicator greps for a running `gpu-screen-recorder`
  process rather than reading a state file. blitzer runs that same binary,
  so the unmodified module keeps working; the richer module in
  `scripts/waybar-module.jsonc` is optional.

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
| `blitzer-cam`      | bin     | sctk    | Webcam picture-in-picture surface. Captures v4l2 directly (raw ioctls, no crate) rather than going through PipeWire: the camera portal adds a permission prompt and a dependency for a feature whose whole job is to be one more surface in the recorded region. |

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

Omarchy has no plugin API. These are the seams it leaves open, verified
against the scripts vendored in `compat/omarchy-reference/`.

| Omarchy piece | How blitzer composes with it |
|---|---|
| `PRINT` → `omarchy-capture-screenshot [smart\|region\|windows\|fullscreen] [slurp\|copy\|save] [--editor=…]` | `blitzer capture --compat <same args>`. `slurp` (the default) = `capture.actions`, whose default is Omarchy's save + copy + notify, `copy` = clipboard only, `save` = file only. Filenames identical: `screenshot-%Y-%m-%d_%H-%M-%S.png`. |
| `ALT+PRINT` → `omarchy-menu screenrecord` → `omarchy-capture-screenrecording [--with-*]` | `blitzer record --compat <same flags>`, including `--stop-recording` (exit 1 when idle) and the toggle-on-second-call behaviour. Filenames `screenrecording-%Y-%m-%d_%H-%M-%S.mp4`. |
| `SUPER+CTRL+PRINT` → `omarchy-capture-text` (was `omarchy-capture-text-extraction` before Omarchy 4) | `blitzer ocr region --copy`, honouring `OMARCHY_OCR_LANGS` and the same tesseract flags (`--oem 1 --psm 6 --dpi 300 -c preserve_interword_spaces=1`). `--shim` installs both names. |
| `~/.config/hypr/bindings.lua` (`bindings.conf` before Omarchy 4) | The user's own file, loaded after Omarchy's defaults, so `hl.unbind` there wins. The installer appends one delimited block and removes it again on `--remove`. It picks the Lua or the `.conf` form from whether `~/.config/hypr/hyprland.lua` exists, falling back to `hyprctl systeminfo`'s `configProvider`. |
| `OMARCHY_SCREENSHOT_EDITOR` | Set to `blitzer-editor` so Omarchy's *own* screenshot flow opens blitzer's editor even when its script runs. On Omarchy 4 this is `hl.env(...)` inside the same Lua block, because the keybind dispatcher does not see `hyprctl setenv`; before that, a line in `envs.conf`. Omarchy's default is now `tensaku-edit`. |
| `~/.config/omarchy/extensions/menu.sh` | Pre-4 only: sourced by the shell `omarchy-menu` after its own definitions, so redefining `show_capture_menu` / `show_screenrecord_menu` there was supported. **Omarchy 4's menu is Quickshell** and extends through `~/.config/omarchy/extensions/omarchy-menu.jsonc`, keyed by dotted id (`trigger.capture.*`). blitzer does not write that file yet, so on Omarchy 4 the Capture submenu still drives Omarchy; the installer says so rather than writing a `menu.sh` nothing reads. |
| `OMARCHY_SCREENSHOT_DIR`, `OMARCHY_SCREENRECORD_DIR`, `XDG_PICTURES_DIR`, `XDG_VIDEOS_DIR` | Read in that precedence, with `user-dirs.dirs` parsed like Omarchy does; config can override, `--out` wins over everything. |
| `omarchy-notification-send <glyph> <headline> [description] [opts]` | Used when present, `notify-send` with the same `glyph + 4 spaces` summary convention otherwise. Text after a capture: **"Geblitzt."** Clicking it (or its **Edit** button) runs `blitzer edit --editor <editor> <file>`, as Omarchy's own toast offers the editor: on Omarchy 4 through `--action Edit … --with <file>`, which the shell runs itself; with `notify-send` or the pre-4 wrapper, a detached `sh` waits on `-A default=Edit`. In compat mode `capture.actions` containing `edit` opens the editor straight away as well. |
| Editor window | The installer's Lua block adds `o.window("^org\\.omarchy\\.Blitzer\\.Editor$", { float = true, center = true, pin = true })`, so the editor floats above the tiled windows on every workspace until closed. The editor picks its own opening size (`blitzer-editor/src/sizing.rs`): the screenshot at its on-screen size (pixels ÷ the focused monitor's scale) plus header and sidebar, capped at the monitor's usable area from `hyprctl monitors` (`reserved` subtracted). The `.conf` layout gets no rule: Hyprland changed `windowrule` syntax within the pre-4 range, and a wrong line is a config error banner. No `doctor` check covers the rule yet. |
| Waybar `custom/screenrecording-indicator` (signal 8) | The stock module greps for a live `gpu-screen-recorder`; blitzer spawns exactly that binary and sends `pkill -RTMIN+8 waybar` on every state change, so it keeps working untouched. **Omarchy 4 replaced Waybar with a Quickshell bar**, whose indicator detects the same process but refreshes through `omarchy-shell -q omarchy.indicators refresh`. blitzer sends both on every state change (`record::signal_waybar`), so either bar updates at once; `blitzer doctor` sends the Quickshell call for real to check it is answered. The indicator then asks `omarchy-capture-screenrecording --status`; with the shim installed blitzer answers that (exit 0 while recording, nothing started), and it understands Omarchy 4's `--fullscreen` and `--webcam-size=` too. |
| `hyprpicker -r -z` | The frozen-frame trick, kept alive until grim has captured. |
| Theme `~/.local/state/omarchy/current/theme/` (`~/.config/omarchy/current/theme/` before Omarchy 4; both accepted) | `core::theme` reads `colors.toml` (`mode`, `accent`, `background`, `foreground`, `selection`, named colours), else `alacritty.toml`, else `waybar.css`. `mode = "light"` marks a light theme; a `light.mode` marker file is the pre-4 signal, and the background's luminance is the last resort. |
| `hyprctl` | `clients -j`, `monitors -j`, `cursorpos -j`, `activewindow -j`, `keyword`, `dispatch`, over `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock` directly, with the `hyprctl` binary as fallback. |
| Click-to-snap | Omarchy's rule (a selection under 20 px² is a click and snaps to the containing window or monitor rectangle) is reimplemented in `capture::snap_click`, with a unit test. |
| Post-processing | Omarchy trims the first 100 ms and loudness-normalises audio after recording; `record::postprocess` does the same and is on by default. |

## 3. CLI surface

All verbs: `--json` (machine output on stdout, nothing else on stdout),
`--dry-run` (print the plan, execute nothing that has side effects),
`--config <file>`, `-q/--quiet`.

```
blitzer capture [smart|region|window|pick|output|screen] [--delay N] [--cursor auto|include|exclude]
                [--out FILE] [-g "x,y wxh"] [--copy] [--no-copy] [--no-save] [--edit] [--pin]
                [--share] [--overlay native|slurp] [--no-freeze] [--no-snap] [--editor NAME]
                [--compat  …exactly omarchy-capture-screenshot's arguments]
blitzer record  [start|stop|pause|resume|toggle|status] [region|window|output]
                [--audio none|mic|system|both] [--webcam] [--gif] [--codec auto|h264|hevc|av1]
                [--fps N] [--out FILE] [-g "x,y wxh"] [--backend auto|gsr|wf] [--resolution WxH]
                [--compat  …exactly omarchy-capture-screenrecording's flags, incl. --stop-recording]
blitzer edit    <file.png|file.blitz> [--export FILE]
blitzer ocr     <file|region> [--lang deu+eng] [--copy] [--index]
blitzer history [list|show ID|search QUERY|tag ID TAG|rm ID|open ID|last] [--limit N]
blitzer pin     <file> [--at X,Y] [--scale F]
blitzer cam     [start|stop|toggle] [--device NODE] [--size S|M|L] [--corner tl|tr|bl|br]
blitzer trim    <video> --from T --to T [--out FILE]
blitzer scroll  [--url URL [--browser chromium|firefox|auto] [--width PX]] | [--generic [-g GEOM]]
blitzer daemon  [run|status|stop]
blitzer config  [init|path|show] [--force]
blitzer theme   [--json]           # prints the derived palette (debugging)
blitzer doctor                     # checks every external tool and permission
blitzer menu-entries               # label<TAB>command pairs for walker / omarchy-menu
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
    { "id": "l1", "kind": "arrow", "from": [100,100], "to": [400,300], "stroke": {"color":"#ff5555","width":6}, "head": "filled", "head_size": 1.5, "visible": true,
      "outline": {"color":"#ffffff","width":3}, "shadow": {"blur":8,"offset":[2,3],"color":"#000000a0"} },
    { "id": "l2", "kind": "step", "at": [500,200], "n": 1, "size": 40, "fill": "#ff5555", "text": "#ffffff" },
    { "id": "l3", "kind": "pixelate", "rect": {"x":0,"y":0,"w":300,"h":80}, "block": 12 },
    { "id": "l4", "kind": "text", "at": [600,600], "text": "Hallo", "font": {"family":"sans","size":32,"weight":700}, "color":"#ffffff", "box": {"fill":"#000000aa","radius":6,"padding":8} },
    { "id": "l5", "kind": "fill-remove", "rect": {"x":10,"y":10,"w":100,"h":40}, "sample": "edges" }
  ]
}
```

Layer kinds (Tier 2): `rect`, `ellipse`, `line`, `arrow`, `freehand`,
`highlighter`, `text`, `callout`, `step`, `blur`, `pixelate`, `fill-remove`,
`image`, `spotlight`, `magnify`. Unknown kinds are preserved verbatim on load/save
(forward compatibility) and skipped by the renderer with a warning.

`outline` and `shadow` are optional on every layer and apply to vector kinds
(not to `blur`, `pixelate`, `fill-remove`, `spotlight`, `image` or the
multiply-blended `highlighter`). The renderer draws the shape alone, grows the
outline from its silhouette with a Euclidean distance transform, casts the
shadow of shape plus outline, and composites the three. `magnify` (a square
or circular lens showing the middle `1/zoom` of its rect enlarged in place,
with a `border` stroke) takes them too: it reads the pixels beneath it, so the
renderer copies that patch out before drawing and hands it to the shape
whether it is drawn in place or on the silhouette pixmap. Absent fields and
`head_size` 1 are omitted when saving, so older files are unchanged.

Why sidecar rather than a PNG `iTXt` chunk: a PNG that *looks* unannotated in
every viewer but carries edits is surprising, and metadata-stripping tools
(and most upload services) would silently discard the work.

### 5.3 History — `$XDG_DATA_HOME/blitzer/history.db`

SQLite, WAL mode. Tables `captures(id, path, kind, created_at, width,
height, duration_ms, geometry, monitor, app_class, title, sha256, thumb_path,
blitz_path)`, `tags(capture_id, tag)`, `ocr(capture_id, lang, text)` with an
FTS5 virtual table `search_fts` over title, app class, tags and OCR text.
Title, app class and tags are always indexed; the `ocr` column is filled only
by `blitzer ocr --index`.
Thumbnails are 256 px PNG in `$XDG_CACHE_HOME/blitzer/thumbs/`.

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
| Frozen-screen selection | native + composed | Native overlay shows a `grim` frame and crops from it (what you saw is what you get); the slurp path uses `hyprpicker -r -z` like Omarchy. |
| Delay timer | native | `--delay`; countdown notification. |
| Cursor include/exclude | native | `grim -c` to include; excluding relies on grim's default, with a `cursor:no_hardware_cursors` guard only when forced. |
| Copy / save / annotate / pin instant actions | native | Post-capture actions in config and flags; the editor's settings window switches save, copy and edit and sets the folder. |
| Unsaved captures | native | `edit` without `save`: the capture is a temporary file in the runtime directory (0700), opened with `blitzer-editor --draft-target SHOT.png`. Saving or exporting writes it to the screenshot folder and adds it to the history; closing deletes it. If the editor cannot be started the shot is saved instead. Editors other than blitzer's get a saved file. An editor that is killed leaves its draft in the runtime directory until logout. |
| Pin to screen ("Capture Window stays on top") | native | `blitzer-pin`, layer-shell overlay layer, scroll to zoom, click-through toggle. |
| Video recording region/window/screen | composed | `gpu-screen-recorder` (default) or `wf-recorder`. |
| Mic + system audio mix | composed | gsr `-a "default_output\|default_input" -ac aac` (PipeWire), as Omarchy does. wf-recorder: single source. |
| Webcam overlay | **degraded** | `blitzer-cam`: a layer-shell PiP surface recorded as part of the screen (see R3), falling back to Omarchy's own `ffplay` window when the camera is not YUYV. No in-stream composite. |
| Pause / resume recording | composed / degraded | gsr: `SIGUSR2` toggles pause. wf-recorder: not supported → reported. |
| GIF output | composed | Record MP4, then `ffmpeg palettegen/paletteuse`; or gsr `-c gif` when available. |
| MP4 h264 / hevc / av1 | composed | gsr `-k h264|hevc|av1`. |
| Waybar recording indicator | native | Signal-compatible with Omarchy's module. |
| Screen-draw while recording | rejected (this iteration) | Needs an input-transparent layer-shell drawing surface; planned as `blitzer draw`. |
| Trimming | composed | `ffmpeg -ss/-to -c copy` keyframe-accurate; precise re-encode optional. Recordings are also auto-trimmed and loudness-normalised on stop, like Omarchy. |
| Non-destructive annotation layers | native | `blitzer-annotate` model, `.blitz` sidecar. |
| Arrows, lines, shapes, freehand | native | tiny-skia paths. |
| Callouts / text bubbles | native | `callout` layer with a `style`: `speech`, `oval`, `thought`, `shout`, `box`, `label` (absent = `speech`). Round styles stroke every part at twice the border width and fill afterwards, so only the union's contour keeps a border. |
| Step tool (auto-numbered) | native | `step` layer with auto-increment. |
| Text with background box | native | `fontdue`/`cosmic-text` layout. |
| Highlighter | native | multiply-blend stroke. |
| Blur / pixelate redaction | native | box-blur ×3 (≈ Gaussian) and block average, applied to the source region. |
| Crop, border, shadow, padding, rounded corners, background | native | canvas properties. |
| Spotlight / dim outside region | native | `spotlight` layer. |
| Magnifier (square or circle lens, zoom, border colour, drop shadow) | native | `magnify` layer; the shadow is the layer's own. |
| Magnify | degraded | `image` layer with scaled crop of source (no lens outline). |
| Smart eraser / "Simplify" | native (basic) | `fill-remove`: fills region with median colour sampled from its edges. Not content-aware inpainting. |
| Smart move (move elements, backfill) | rejected | Requires inpainting; no local model in scope. |
| Stamps / sticker library | degraded | `image` layer from any PNG; no bundled asset store (non-goal). |
| Capture history / library | native | SQLite + thumbnails; `history` verb; editor gallery. |
| Tags, search | native | tags table, FTS5 over title/app/OCR. |
| Grab text (OCR) | composed (feature `ocr`) | `tesseract` CLI; region or file; to clipboard. In the editor, the Copy text tool (`G`) reads a dragged area of the source (greyed, inverted if light on dark, enlarged 2×) off the main thread and highlights the words found. Requested languages that are not installed are left out rather than passed on, because tesseract carries on without them and misreads every character it lacks data for. |
| OCR languages | composed | The editor's sidebar switches; one that is not installed is installed through `pkexec` and pacman, apt or dnf (`ocr::install_command`), and the choice is written to `[ocr] lang` with `toml_edit`, keeping the user's comments, so the key binding uses it too. |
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

Defined on both `blitzer` and `blitzer-core` (the CLI's features forward to
the library's):

| Feature | Default | Gates |
|---|---|---|
| `ocr` | off | `blitzer ocr`, history OCR indexing (needs `tesseract` at runtime). |
| `redact` | off | PII detection (implies `ocr`). |
| `scroll` | off | experimental scrolling capture + browser full-page. |

The GUI binaries are not feature-gated: `blitzer-overlay`, `blitzer-editor`,
`blitzer-pin` and `blitzer-cam` are separate workspace crates, so a build
without one of them selects packages (`cargo build -p blitzer -p
blitzer-daemon`) instead of turning a feature off. Without `blitzer-overlay`
on `PATH`, selection falls back to `slurp`.

Runtime absence of a tool is never a build error: `blitzer doctor` lists what
is missing and every verb fails with exit code 4 and a `tool_missing` error.

---

## 8. Testing

What runs, and what it actually proves:

| Layer | Command | Proves |
|---|---|---|
| Unit | `cargo test -p blitzer-core --all-features` | filename convention, path precedence, theme parsing (against the real vendored Omarchy themes), `hyprctl` JSON parsing and window snapping, recorder argument construction, compat argument mapping (current *and* legacy spelling), click-snap rule, OCR TSV parsing and language fallback, the config writer keeping comments, PII classification, scroll offset/stitch. |
| Golden image | `cargo test -p blitzer-annotate` | the renderer, byte-exactly. Fixtures under `crates/blitzer-annotate/tests/golden/` cover shapes, redaction effects, canvas crop/padding/shadow/border, text/steps/callouts, every callout style, layer styles and magnifier lenses. Text tests pin `BLITZER_FONT_FILE` so they do not depend on the runner's fonts; on mismatch the actual PNG is written to `tests/golden/actual/` and uploaded by CI. Regenerate with `BLITZER_UPDATE_GOLDEN=1`. |
| CLI end-to-end | `tests/cli-integration.sh` | 56 assertions with grim, slurp, wl-copy, pkill and gpu-screen-recorder replaced by stubs that record their invocation: argument construction, the whole recording state machine (start → pause → resume → stop, double-start refusal, stop-when-idle), Waybar signalling, history and search, the `.blitz` render path including an unknown layer kind, `--json` shapes, and every documented exit code. |
| D-Bus | `dbus-run-session -- tests/dbus-integration.sh` | 15 assertions against a live daemon on a private session bus: the four interfaces, signals, properties, that a state change made by the *CLI* still reaches D-Bus subscribers as `StateChanged` + `PropertiesChanged`, and that a missing tool surfaces as a D-Bus error. |
| Editor startup | `tests/editor-smoke.sh` | that `blitzer-editor` constructs its whole window — header bar, tool group, colour swatches, CSS provider, gestures, canvas — against a real GDK backend (`broadway`, which needs no display server), survives, paints the image onto its canvas, logs no GTK criticals, and exits on SIGTERM. It does *not* click anything. |
| Installer | `tests/install-test.sh` | that `blitzer-install` writes to the bindings file the fake HOME presents (Lua for Omarchy 4, `.conf` before it), is idempotent, cleans a block left in the other layout, and that `--remove` reverses it without touching the user's own lines. The installer's whole failure mode is writing somewhere nothing reads, which no other test can see. |
| Packaging | CI `package` job | the PKGBUILD sources cleanly, leads its `pkgdesc` with the search terms, and declares the dependencies it needs. |

`.github/workflows/ci.yml` runs all of the above on every push. Lint runs
*after* the tests and every step from the CLI integration onward carries
`if: !cancelled()`, because nine clippy errors once kept the entire suite from
running for two months without that being visible in the job summary. It also has a
**`hyprland` job that is `continue-on-error`**: it starts a headless Hyprland
in an Arch container and runs a real `capture output`. That job has *not*
been validated on a GitHub runner — headless wlroots support varies by
release — so it is advisory until it has gone green once, and nothing depends
on it.

What is **not** covered by any test, and must be checked by hand on real
hardware: everything that needs a compositor or a camera — the sctk overlay's
mapping, snapping and keyboard handling, the pin window, the GTK editor's
interaction (in daily use on Omarchy 4 with a real mouse, but not driven by a
test), the webcam overlay's v4l2 path, and gpu-screen-recorder actually
encoding. The per-crate READMEs of `blitzer-overlay`, `blitzer-pin`,
`blitzer-editor` and `blitzer-cam` each state this explicitly.

## 9. What this iteration implements vs. designs

| Area | State |
|---|---|
| This document, `docs/DBUS.md`, README, config, PKGBUILD, desktop + AppStream metadata, D-Bus/systemd units, installer, compat shims, menu extension | done |
| `blitzer-core` — paths, config, theme, Hyprland IPC, capture, record, history, notify, clipboard, share, trim, OCR, redaction, scrolling | done, unit-tested |
| `blitzer-annotate` — layer model, `.blitz` I/O with forward compatibility, tiny-skia renderer, effects | done, golden-tested |
| `blitzer` CLI — every verb with `--json` and `--dry-run` | done, integration-tested |
| `blitzer-daemon` — `org.omarchy.Blitzer` with Capture/Record/History/Pin | done, integration-tested |
| `blitzer-overlay` — sctk layer-shell selection: frozen frame, window snapping, hover highlight, keyboard nudging, size label, multi-output | compiles; **runtime untested** (no compositor here) |
| `blitzer-editor` — GTK4/libadwaita: 16 tools, in-place text editing, undo/redo, crop, zoom, `.blitz` save, PNG export, clipboard, theme-derived styling | headless export and window construction verified (see §8); **interaction untested** (no display here) |
| `blitzer-pin` — floating always-on-top preview, drag, zoom, copy, open | compiles; **runtime untested** |
| `blitzer-cam` — webcam picture-in-picture as a layer-shell surface, v4l2 via raw ioctl | compiles, 24 unit tests (ioctl numbers and struct layouts re-derived from `videodev2.h`, YUYV conversion, device selection); **runtime untested** — no camera and no loadable `vivid` driver here. YUYV only; falls back to Omarchy's own `ffplay` window otherwise |
| `ocr`, `redact`, `scroll` | behind Cargo features. OCR, PII detection and browser full-page capture are complete; generic scrolling capture is experimental and refuses to run unless enabled in the config |
| Headless Hyprland CI | written, **not yet green** — see §8 |

## 10. Known gaps

Stated plainly rather than left to be discovered:

- **Little runtime verification of the GUIs.** The editor is in daily use
  with a real mouse on Omarchy 4, but no automated test drives its pointer.
  The overlay, pin and cam binaries have not been verified against a
  compositor. Expect first-run bugs in the overlay's coordinate handling on
  scaled or multi-monitor layouts.
- **HiDPI in the overlay and pin.** Both draw at logical size with buffer
  scale 1, so on a 2× display they are upscaled by the compositor. The
  capture itself is unaffected (grim works in layout coordinates and the
  frozen frame carries its own scale factor).
- **`wf-recorder` cannot pause.** Reported as `unsupported` rather than
  silently ignored.
- **Webcam is an overlay window, not an in-stream composite** — see R3. It
  is recorded because it sits inside the captured region. It also decodes
  **YUYV only**: MJPEG-only cameras (common on USB webcams) fall back to the
  `ffplay` window Omarchy uses today, which works but is the thing R3 set
  out to improve on. A JPEG decoder would close that gap.
- **Generic scrolling capture** needs `ydotoold` and a running input group
  membership, and fails on fixed headers or animated content. It says so and
  names the missing prerequisite.
- **No face detection** in redaction assist.
- **The daemon trusts the whole session bus.** It checks no sender, so any
  process in the session can capture the screen silently, write the result to
  a chosen path, and read history metadata. `docs/DBUS.md` says so under
  "Who may call this"; the daemon is optional and nothing in Tier 1 needs it.
- **The daemon polls** the recording state every 2 s to notice changes made
  by the CLI. A file watch would be tidier; the poll is 3 lines and costs
  nothing measurable.
