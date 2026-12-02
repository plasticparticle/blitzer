# D-Bus API — `org.omarchy.Blitzer`

Session bus. Well-known name `org.omarchy.Blitzer`, object path
`/org/omarchy/Blitzer`. The daemon is D-Bus-activatable (`blitzer-daemon`),
so any call starts it on demand. All methods are also available through the
CLI; the D-Bus surface exists for tools that want signals or want to avoid
spawning processes (Waybar, walker, scripts).

Introspect the live interface with:

```sh
busctl --user introspect org.omarchy.Blitzer /org/omarchy/Blitzer
```

Option dictionaries are `a{sv}`; keys mirror the CLI flags.

## Who may call this

The service performs no sender check, so **every process on your session bus
can use all of it**, and because the name is activatable, calling it is enough
to start the daemon. Treat access to the session bus as equivalent to access
to blitzer itself.

That matters more here than for most services, because Wayland deliberately
withholds screen contents from applications and this hands them back:

- `Capture` with an explicit `geometry` and `notify: false` takes a
  screenshot with no overlay, no notification and no other trace, and `out`
  writes it anywhere you can write.
- `Record.Start` likewise records without showing a selection overlay.
- `History.List` / `Search` / `Get` return capture paths, window titles and
  app classes, plus OCR text for any capture that was indexed.
  `History.Remove(id, true)` deletes the file from disk.
- `Pin` puts an arbitrary image on screen.
- `CaptureDone` is broadcast, so a subscriber learns when you captured and
  which window it was.

Screenshots routinely contain passwords and tokens. If that trade is not one
you want, do not enable or activate the daemon: nothing in Tier 1 needs it,
the CLI does every one of these jobs in-process, and `blitzer-install` leaves
it disabled if you pass no arguments other than `--remove`.

## org.omarchy.Blitzer.Capture

| Member | Signature | Notes |
|---|---|---|
| `Capture(a{sv} options) → (s path, a{sv} result)` | options: `mode` s (smart, region, window, output, screen), `delay` u ms, `cursor` s (auto, include, exclude), `copy`/`edit`/`pin`/`share`/`save` b, `out` s, `geometry` s (`x,y wxh`), `notify` b | Blocks until the user has selected. Errors: `org.freedesktop.DBus.Error.Failed` "cancelled", `FileNotFound` for a missing tool. |
| `Announce(s path, s result_json)` | | Used by the CLI after an in-process capture; re-emits `CaptureDone`. |
| signal `CaptureDone(s path, s result_json)` | | `result_json` is the same object `blitzer capture --json` prints. |

```sh
busctl --user call org.omarchy.Blitzer /org/omarchy/Blitzer \
  org.omarchy.Blitzer.Capture Capture 'a{sv}' 2 mode s region copy b true
```

With `edit` but without `save`, the capture is not kept: `path` is a temporary
file that blitzer's editor deletes on close, and `saved` in the result is false.

## org.omarchy.Blitzer.Record

| Member | Signature | Notes |
|---|---|---|
| `Start(a{sv} options) → s path` | `mode` s (region, window, output), `audio` s (none, mic, system, both), `codec` s (h264, hevc, av1), `fps` u, `gif` b, `webcam` b, `out` s, `geometry` s | Error `AlreadyRecording` → `Failed`. |
| `Stop() → s path` | | Waits for the encoder to flush; converts to GIF when requested. |
| `Pause()`, `Resume()` | | gpu-screen-recorder only (SIGUSR2). |
| `Toggle() → s state` | | Start with defaults or stop. |
| `Announce(s state, s path)` | | CLI hook. |
| property `State` s | `idle`, `recording`, `paused` | emits-change |
| property `CurrentFile` s | | |
| property `Elapsed` t | seconds, pauses excluded | |
| property `Waybar` s | JSON `{text, alt, class, tooltip}` | same as `blitzer record status --json | jq .waybar` |
| signal `StateChanged(s state, s path)` | | Also emitted when the daemon notices a state change made by the CLI or a recorder that died. |

The recording state is a runtime file (`$XDG_RUNTIME_DIR/blitzer/recording.json`)
shared by the CLI and the daemon, so `blitzer record stop` from a keybinding
stops a recording started over D-Bus and vice versa.

## org.omarchy.Blitzer.History

| Member | Signature |
|---|---|
| `Add(s path, a{sv} meta) → x id` — meta: `kind` s (image, video), `title` s, `app_class` s, `tags` s (comma separated) |
| `List(u limit) → aa{sv}` |
| `Search(s query, u limit) → aa{sv}` — FTS5 over title, app class, tags and OCR text |
| `Get(x id) → a{sv}` |
| `Remove(x id, b delete_file) → b` |
| `Tag(x id, s tag)` |
| signal `Added(x id, s path)` |

Entry dictionaries carry `id`, `path`, `kind`, `created_at` (unix), `width`,
`height`, `duration_ms`, `geometry`, `monitor`, `app_class`, `title`,
`sha256`, `thumb_path`, `blitz_path`, `tags` (JSON array as string), `exists`.

## org.omarchy.Blitzer.Pin

| Member | Signature |
|---|---|
| `Pin(s path, a{sv} options) → u id` — options: `at` s (`X,Y`), `scale` s |
| `Unpin(u id)` |
| `List() → au` |

## Waybar

Omarchy's stock `custom/screenrecording-indicator` (signal 8) keeps working
because blitzer sends the same signal. For elapsed time and click-to-stop see
`scripts/waybar-module.jsonc`.

## walker / omarchy-menu

`blitzer menu-entries --json` prints `{entries: [{label, exec}]}`; the plain
output is `label<TAB>exec` per line, ready for a dmenu-style pipe:

```sh
blitzer menu-entries | walker --dmenu | cut -f2 | sh
```
