# blitzer-editor

GTK4 / libadwaita annotation editor for blitzer. It is a *view* over
`blitzer-annotate`: every pixel-changing operation lives in that crate, the
editor only edits the `Document` and asks the renderer for previews.

```
blitzer-editor [FILE.png | FILE.blitz] [--export OUT.png] [--compat]
blitzer-editor --gallery
```

- `FILE.png`: if `FILE.blitz` exists next to it the project is loaded,
  otherwise a fresh document is created for the image.
- `FILE.blitz`: loads the project; the source image is resolved relative to it.
- `--export OUT.png`: headless — renders the flattened PNG and exits (no GTK).
- `--compat`: export always overwrites the original (keeping
  `<stem>.source.png`); Enter exports, copies and closes.
- no file, or `--gallery`: the capture-history gallery opens instead of a
  document. `--gallery` is exclusive with `FILE` and `--export`, and `--export`
  requires a file, so the headless export path is unchanged.

## Layout

| File | Contents |
|---|---|
| `src/main.rs` | clap args, headless export, `adw::Application` bootstrap, and `open_editor_window` — the one document-opening path, used by the CLI and by the gallery |
| `src/state.rs` | `EditorState`: document, source pixmap, undo/redo snapshots (cap 100), selection, tool/colour/width, cached preview, save/export/clipboard |
| `src/canvas.rs` | `gtk::DrawingArea` draw function (cairo), zoom/fit, `GestureDrag`/`GestureClick`/scroll controllers, tool state machine, text popover |
| `src/window.rs` | Header bar (tools, swatches, stroke width, undo/redo, gallery button, menu), actions, key controller, discard dialog, theme CSS |
| `src/gallery.rs` | Capture-history gallery: the window, the `FlowBox` of tiles, the background load, the context menu and its actions, tile CSS |
| `src/gallery/model.rs` | Gallery logic with no widgets in it: kind filter, `humanise`, tile labels — all unit-tested |

Keys: `V A L R E P H T S B X F O C` select tools; `Ctrl+S` save,
`Ctrl+E` export, `Ctrl+C` copy flattened PNG, `Ctrl+Z`/`Ctrl+Shift+Z`/`Ctrl+Y`
undo/redo, `Ctrl+0` reset zoom, `Ctrl+scroll` / `Ctrl+±` zoom, `Delete`
delete layer, `Enter` export + copy + close, `Escape` close (asks when dirty).
All shortcuts go through one bubble-phase `EventControllerKey` on the window
so that the text popover and the spin button keep their own bindings; the
menu shows the shortcuts in its labels rather than through `gtk_application_set_accels_for_action`.

## Gallery

`blitzer-editor --gallery`, the `view-grid-symbolic` button in the editor's
header bar, and plain `blitzer-editor` with no file all open the same window
(one per application: a second request presents the existing one).

- Header bar: search entry (FTS over title, app class, tags and OCR text,
  debounced 200 ms) and an All / Images / Videos dropdown. The dropdown
  re-tiles what is already loaded; only the search goes back to SQLite.
- Tiles: the cached thumbnail as a `gtk::Picture`, else
  `video-x-generic-symbolic` for a recording, `image-x-generic-symbolic` for an
  image with no thumbnail, `image-missing-symbolic` plus 50 % opacity when the
  file is gone. Under it the file name, then a muted line with the relative time
  and either `W×H` or the duration as `m:ss`, then tag chips.
- Single click selects (accent-coloured ring); double click or Enter opens —
  the `.blitz` sidecar when there is one, else the image, through the same
  `open_editor_window` the command line uses. Videos go to `xdg-open`, since
  the editor cannot edit video. Delete removes the row from the history (not
  the file); Ctrl+F focuses the search, Ctrl+R reloads, Escape closes.
- Right click: Open, Open in external viewer, Copy image to clipboard, Copy
  path, Pin to screen (`blitzer-pin`), Add tag…, Remove from history, and
  Delete file… behind an `adw::MessageDialog`.
- Loading never blocks the main loop: `gio::spawn_blocking` awaited from
  `glib::spawn_future_local` (glib 0.20 removed `MainContext::channel`). The
  worker opens the database, runs `list`/`search` and reads the thumbnail files;
  it returns plain bytes, because `gdk::Texture` is `!Send`, and the texture is
  created on the main thread. A generation counter drops results from a
  superseded load. A `gtk::Spinner` shows until the first batch, and every
  failure — including `HistoryDb::open_default` — lands on an
  `adw::StatusPage` rather than in a panic.

## Verified

- `cargo build -p blitzer-editor` succeeds with no warnings against
  gtk4-rs 0.9 (GTK 4.14) and libadwaita-rs 0.7 (libadwaita 1.5).
- `cargo clippy -p blitzer-editor --all-targets` is warning-free.
- `cargo test -p blitzer-editor` (11 tests): contrast colour, export path, tool
  keys, and for the gallery `humanise` (every bucket, clock skew, the
  date fallback), `format_duration`, `size_label`, `meta_label`, `tile_name`,
  the filter predicate and its dropdown indices, plus `gallery::load` against a
  real SQLite history in a scratch `XDG_DATA_HOME` (list, search, `exists` for a
  row whose file is gone).
- `tests/editor-smoke.sh` (13 assertions, GDK broadway backend): the editor
  window as before, plus `blitzer-editor` with no argument against an empty
  history and `blitzer-editor --gallery` against a database seeded with an
  image with a thumbnail, a video and a missing file. Each asserts the process
  survives construction, logs no panic, no `Gtk-CRITICAL`/`GLib-GObject-CRITICAL`
  and no CSS parse error, and exits on SIGTERM. Both gallery runs are silent on
  stderr, so the tile widgets, the texture decode and the tile CSS all
  construct.
- Headless `--export` path only uses `blitzer-annotate` and has no GTK
  dependency at runtime.

## Untested (no display in the build environment)

Nothing below has been run against a compositor; it is compile-checked only.

- Window layout, icon availability (tools fall back to letter labels when the
  icon theme lacks the candidate name), CSS on the swatches and the canvas.
- Gesture behaviour: drag thresholds, translate-on-drag for the Select tool,
  Ctrl+scroll zoom ordering relative to the `ScrolledWindow`'s own scroll
  handling, initial fit-to-window (computed from the first `resize` of the
  drawing area and applied from an idle callback).
- Text popover (parented to the drawing area, unparented from an idle callback
  after `closed`), `adw::MessageDialog` discard dialog, `adw::AboutWindow`.
- Clipboard/notification side effects (`wl-copy`, `notify-send`) and the
  history DB update on save.
- Overwrite export mode's rename of the original to `<stem>.source.png`.
- Gallery, everything past construction: that the thumbnails are laid out as
  intended at 200 px, the ellipsising of the two labels, the selection ring,
  hover styling, and whether `view-grid-symbolic` exists in the user's icon
  theme (it falls back to a "Captures" label).
- Gallery interaction: single versus double click on a tile, the right-click
  popover (`gtk::PopoverMenu` parented to the tile and unparented from an idle
  callback), the Add tag and Delete confirmation dialogs, Enter/Delete on a
  selected tile, and whether the search debounce feels right on a real
  keyboard.
- Gallery side effects: `xdg-open`, `blitzer-pin`, `wl-copy` and the
  `remove`/`tag` writes are compile-checked and go through `blitzer-core`, but
  no capture was actually opened, pinned, copied or deleted on real hardware.
- The scroll position and reload behaviour after a mutation (the grid is rebuilt
  from the top).
