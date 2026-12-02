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
| `src/state.rs` | `EditorState`: document, source pixmap, undo/redo snapshots (cap 100), selection, what a press does per tool, panel target and coalesced edits, cached preview, save/export/clipboard |
| `src/templates.rs` | Per-tool template layers (every style field of the next shape), line styles, persistence to `$XDG_DATA_HOME/blitzer/editor-tools.json` |
| `src/swatches.rs` | Swatch palettes: the config's `editor.colors`, the Omarchy theme, "My colors" and built-in palettes; persisted in `$XDG_DATA_HOME/blitzer/editor-swatches.json` |
| `src/panel.rs` | Tool settings sidebar: edits the selected layer, or the active tool's template when nothing is selected |
| `src/canvas.rs` | `gtk::DrawingArea` draw function (cairo), zoom/fit, `GestureDrag`/`GestureClick`/scroll controllers, tool state machine, typing on the canvas (input method, caret blink) |
| `src/settings.rs` | Settings window (`Ctrl+,`): save, copy and edit switches and the screenshot folder, written to `config.toml` |
| `src/ocr_tool.rs` | Copy text: runs tesseract on the dragged area off the main thread (`gio::spawn_blocking`), copies the text with `wl-copy`, keeps the word boxes for highlighting; the sidebar's language switches, which install missing language data with `pkexec` and the package manager and write `[ocr] lang` to the config |
| `src/window.rs` | Header bar (tools, panel toggle, undo/redo, menu), split view with the sidebar, actions, key controller, discard dialog, theme CSS |
| `resources/icons/` + `build.rs` | Symbolic tool icons compiled into a gresource bundle (needs `glib-compile-resources` at build time), so they do not depend on the icon theme |

## Tool settings

The sidebar (`F9` or the header toggle) shows the settings of the selected
layer, or of the next shape when nothing is selected. Editing a selected layer
also updates its tool's template, so the next shape looks the same. Outline
and drop shadow are layer-level (`outline`, `shadow` in `.blitz`) and rendered
from the shape's silhouette, so they look the same on arrows, shapes, text and
steps. Consecutive edits to one field form a single undo step.

Text and bubbles are typed on the canvas, rendered as they will export, with
a caret: arrows, `Home`/`End`, `Backspace`/`Delete`, `Enter` for a new line,
a click to move the caret; dead keys and compose go through a
`gtk::IMMulticontext`. `Escape`, `Ctrl+Enter`, a click elsewhere or any other
command finishes; a layer left empty is removed, and the whole edit is one
undo step. Pressing on existing text with the Text (or Bubble) tool drags it;
clicking it without dragging types into it. With the Select tool,
double-click.

Text bubble (`U`): drag from the spot it should point at to where the bubble
goes, or click to place one pointing down-left. Shapes: speech, oval speech,
thought, shout, text box with arrow, arrow with text; the shape in the
sidebar with nothing selected is the default. The body grows to fit the
text; the corners resize it and a fifth handle moves the tail.

Copy text (`G`): drag over text, or click for the whole image (inside the
crop). The source pixels under the area, not the annotations, are read:
greyed, inverted when light text sits on a dark background, and enlarged 2×,
because tesseract is tuned for scans and misreads small screen text
otherwise. Requested languages that are not installed are left out rather
than handed to tesseract, which would carry on and misread every character
it lacks data for.

Swatches: the `⋯` button at the end of each swatch row picks the palette
(Default = `editor.colors`, My colors, Omarchy theme, Catppuccin Mocha,
Dracula, Nord, Gruvbox, Solarized, Tokyo Night, Rosé Pine, Material, Pastel,
Grayscale); `+` adds the row's current colour to My colors.

Keys: `V A L R E P H T U S B X F O M G C` select tools; `F9` toggles the settings panel; `Ctrl+S` save,
`Ctrl+E` export, `Ctrl+C` copy flattened PNG, `Ctrl+Z`/`Ctrl+Shift+Z`/`Ctrl+Y`
undo/redo, `Ctrl+0` reset zoom, `Ctrl+scroll` / `Ctrl+±` zoom, `Delete`
delete layer, `Enter` export + copy + close, `Escape` close (asks when dirty).
All shortcuts go through one bubble-phase `EventControllerKey` on the window
so that typing on the canvas and the spin button keep their own bindings; the
menu shows the shortcuts in its labels rather than through `gtk_application_set_accels_for_action`.

## Verified

- `cargo test -p blitzer-editor`: templates (placement, persistence merge,
  line styles) and state (text tool moves existing text, panel edits hit the
  layer or the template with one undo step per field, step numbering).
- `tests/editor-smoke.sh`: the window constructs under broadway and the canvas
  paints the image.
- On Hyprland (Omarchy, 2026-09-14): the canvas paints, the bundled icons load,
  the sidebar renders for the Arrow, Text, Rectangle and Blur tools, and a
  `.blitz` with outlined and shadowed layers renders as the golden tests
  expect.

## Untested

The editor is used daily with a real mouse on Omarchy 4, but pointer
interaction has not been driven by an automated test: dragging and editing text,
the panel's switches, colour and font dialogs, drag thresholds, Ctrl+scroll
zoom, the discard dialog, clipboard/notification side effects and the history
DB update on save.
