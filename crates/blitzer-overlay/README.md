# blitzer-overlay

Native region-selection overlay for blitzer: a `wlr-layer-shell` client built
on `smithay-client-toolkit` 0.19, drawing with `tiny-skia` into `wl_shm`
buffers. No toolkit, no config file, no D-Bus on the startup path.

```
blitzer-overlay --mode smart|region [--palette <JSON Palette>]
                [--freeze PATH.ppm --layout "x,y wxh"] [--rects-stdin]
```

- stdout: one line `x,y wxh` (global logical coordinates), exit 0.
- exit 3 on cancel (Escape, right-click, or the compositor closing the surfaces).
- exit 1 on error, message on stderr.
- `--rects-stdin`: window rectangles (`x,y wxh` per line, largest first) used
  for hover highlight and click-to-select (smallest containing rect wins).
- `--freeze` + `--layout`: a P6 PPM of the whole layout shown behind the dim.

Interaction: drag to select; click to pick the hovered window rect; Enter
confirms the selection (or the hovered rect); arrows nudge by 1 px (Shift: 10);
Space + drag moves the selection instead of resizing it.

## Status

Verified: compiles warning-free with `cargo build -p blitzer-overlay`; the PPM
header parser has a unit test.

Untested: everything at runtime. There is no Wayland compositor in the build
environment, so surface mapping, per-output coordinate mapping, pointer /
keyboard delivery, the crosshair cursor (`ThemedPointer`), frame-callback
throttling and the frozen-frame rendering have only been checked by reading
the sctk 0.19 API and examples.

Known MVP limitations (noted in code comments):

- Buffers are rendered at logical size with buffer scale 1; on HiDPI outputs
  the compositor upscales the overlay (the frozen frame is downsampled with
  bilinear filtering, so it will look slightly soft at scale > 1).
- No key repeat (sctk's repeat helper needs calloop); hold-to-nudge requires
  repeated key presses.
- The whole surface is damaged on every redraw.
