# blitzer-overlay

Native region-selection overlay for blitzer: a `wlr-layer-shell` client built
on `smithay-client-toolkit` 0.19, drawing with `tiny-skia` into `wl_shm`
buffers. No toolkit, no config file, no D-Bus on the startup path.

```
blitzer-overlay --mode smart|region [--palette <JSON Palette>]
                [--freeze PATH.ppm --layout "x,y wxh"] [--rects-stdin]
```

- stdout: one line `x,y wxh` (global logical coordinates), exit 0; the line is
  prefixed `video:` (`video:1920,0 1280x720`) when the selection was confirmed
  with `v`/`V`, which asks the caller to record the region instead of
  screenshotting it. Plain confirmations print the bare geometry, unchanged.
- exit 3 on cancel (Escape, right-click, or the compositor closing the surfaces).
- exit 1 on error, message on stderr.
- `--rects-stdin`: window rectangles (`x,y wxh` per line, largest first) used
  for hover highlight and click-to-select (smallest containing rect wins).
- `--freeze` + `--layout`: a P6 PPM of the whole layout shown behind the dim.

Interaction: drag to select; click to pick the hovered window rect; Enter
confirms the selection (or the hovered rect); `v` / `V` confirms the same
rectangle as a **recording** (`video:` prefix — the drag rectangle if there is
one, else the hovered window rect, else the key is ignored); arrows nudge by
1 px (Shift: 10); Space + drag moves the selection instead of resizing it.

While a selection exists the size label reads

```
1280x720
▸ V: record
```

so the `V` key is discoverable; the hint line uses the palette accent when it
has at least 3:1 contrast against the label background and the plain foreground
otherwise, which keeps it readable on light and dark themes alike.

## Coordinates and HiDPI

Two scale factors live here and are deliberately *not* interchangeable:

- the **surface buffer scale** — the integer `wl_output` scale of the output a
  surface is on. Buffers are allocated at `logical × scale` device pixels,
  `wl_surface.set_buffer_scale` is set to match, and the drawing is done through
  one `Transform::from_scale(scale, scale)`, so nothing is upscaled by the
  compositor. Scale changes that arrive after the surface is mapped
  (`CompositorHandler::scale_factor_changed`, output hotplug) reallocate and
  redraw.
- the **frozen frame scale** (`ppm_width / layout_width`) — `grim` writes the
  whole layout in device pixels, which on a mixed-DPI setup matches no single
  output. It is the same formula as `FrozenFrame::scale` in blitzer-core, so the
  overlay preview and `capture::crop_frozen`'s final crop agree.

Everything *printed* is logical, because `grim -g` and `hyprctl` speak logical.
Only integer buffer scales are possible: a fractional compositor scale (derived
from the output's current mode against its logical size) is rounded **up** and
the compositor downscales the surplus pixels, so text stays sharp rather than
soft.

## Status

Verified: compiles warning-free with `cargo build -p blitzer-overlay` and
`cargo clippy -p blitzer-overlay --all-targets`. Unit tests cover the PPM header
parser, the logical↔device conversion in both directions, the integer buffer
scale (including fractional round-up and rotated outputs), the `video:` output
line, which rectangle a confirmation applies to, the label box geometry and
edge flip, the hint contrast rule and the font's glyph coverage.

Untested: everything at runtime. There is no Wayland compositor in the build
environment, so surface mapping, per-output coordinate mapping, pointer /
keyboard delivery, the crosshair cursor (`ThemedPointer`), frame-callback
throttling and the frozen-frame rendering have only been checked by reading
the sctk 0.19 API and examples.

Untested in particular: that a scale change mid-session (`scale_factor_changed`)
really produces a correctly sized buffer, and how a fractional-scaling
compositor reports `wl_output.scale`.

Known MVP limitations (noted in code comments):

- Only integer buffer scales; with fractional scaling the overlay renders at the
  next integer up and the compositor downscales it.
- No key repeat (sctk's repeat helper needs calloop); hold-to-nudge requires
  repeated key presses.
- The whole surface is damaged on every redraw.
