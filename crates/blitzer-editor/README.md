# blitzer-editor

GTK4 / libadwaita annotation editor for blitzer. It is a *view* over
`blitzer-annotate`: every pixel-changing operation lives in that crate, the
editor only edits the `Document` and asks the renderer for previews.

```
blitzer-editor <FILE.png | FILE.blitz> [--export OUT.png] [--compat]
```

- `FILE.png`: if `FILE.blitz` exists next to it the project is loaded,
  otherwise a fresh document is created for the image.
- `FILE.blitz`: loads the project; the source image is resolved relative to it.
- `--export OUT.png`: headless — renders the flattened PNG and exits (no GTK).
- `--compat`: export always overwrites the original (keeping
  `<stem>.source.png`); Enter exports, copies and closes.

## Layout

| File | Contents |
|---|---|
| `src/main.rs` | clap args, headless export, `adw::Application` bootstrap |
| `src/state.rs` | `EditorState`: document, source pixmap, undo/redo snapshots (cap 100), selection, tool/colour/width, cached preview, save/export/clipboard |
| `src/canvas.rs` | `gtk::DrawingArea` draw function (cairo), zoom/fit, `GestureDrag`/`GestureClick`/scroll controllers, tool state machine, text popover |
| `src/window.rs` | Header bar (tools, swatches, stroke width, undo/redo, menu), actions, key controller, discard dialog, theme CSS |

Keys: `V A L R E P H T S B X F O C` select tools; `Ctrl+S` save,
`Ctrl+E` export, `Ctrl+C` copy flattened PNG, `Ctrl+Z`/`Ctrl+Shift+Z`/`Ctrl+Y`
undo/redo, `Ctrl+0` reset zoom, `Ctrl+scroll` / `Ctrl+±` zoom, `Delete`
delete layer, `Enter` export + copy + close, `Escape` close (asks when dirty).
All shortcuts go through one bubble-phase `EventControllerKey` on the window
so that the text popover and the spin button keep their own bindings; the
menu shows the shortcuts in its labels rather than through `gtk_application_set_accels_for_action`.

## Verified

- `cargo build -p blitzer-editor` succeeds with no warnings against
  gtk4-rs 0.9 (GTK 4.14) and libadwaita-rs 0.7 (libadwaita 1.5).
- `cargo test -p blitzer-editor` (pure helpers: contrast colour, export path,
  tool keys).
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
