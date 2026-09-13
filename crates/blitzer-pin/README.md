# blitzer-pin

Pin-to-screen floating image preview: a `Layer::Top` `wlr-layer-shell`
surface built on `smithay-client-toolkit` 0.19 and `tiny-skia`. One process
per pin.

```
blitzer-pin FILE.png [--at X,Y] [--scale F] [--opacity F]
```

- Anchored top-left with margins = position (default `40,40`).
- Size = image size × scale, clamped to at most 80 % of the output on start.
- Left-drag moves; scroll zooms (×1.1 per step, 0.1..8); Escape / `q` or a
  middle-click closes; `c` copies the PNG to the clipboard (`wl-copy`);
  `o` opens the file in `blitzer-editor` (detached); `t` toggles opacity
  between 1.0 and 0.5; `x` toggles click-through.
- 1 px accent border from the current Omarchy palette (`Palette::load()`),
  drawn dimmed and dashed while click-through is on.

## Click-through (`x`)

`x` toggles the pin between interactive and click-through. Click-through sets an
**empty** `wl_surface.set_input_region` (a `wl_region` created from the
compositor with nothing added to it) and commits, so no part of the surface
accepts pointer input and clicks, scrolls and drags land on whatever is
underneath. Toggling back calls `set_input_region(None)`, which restores the
default region — the whole surface. This is the mechanism the layer-shell
protocol itself points at: "Layer surfaces receive pointer, touch, and tablet
events normally. If you do not want to receive them, set the input region on
your surface to an empty region."

Keyboard interactivity is a separate layer-surface property and stays
`KeyboardInteractivity::OnDemand`, so the keyboard still reaches a
click-through pin. **But a click-through pin cannot be clicked, and `on_demand`
focus is usually click-to-focus**: once click-through is on, the pin must
already have (or be given) keyboard focus for `x` to turn it off again —
otherwise the only way out is killing the process (`pkill blitzer-pin`) or
whatever keybinding your compositor offers for switching focus between layers.
The border turns dashed and dim so the state is never invisible.

## HiDPI

The pin tracks its output's integer scale factor
(`CompositorHandler::scale_factor_changed` plus `OutputInfo::scale` for the
output the surface entered), allocates the `wl_shm` buffer at
`logical size × scale` device pixels and sets `wl_surface.set_buffer_scale`, so
the image is resampled once, by us, instead of being upscaled by the compositor.
A scale change after the surface is mapped (dragging the pin to another monitor,
or rescaling the output) reallocates the buffer and redraws.

Position, surface size and the zoom factor are logical; only the buffer and its
damage rectangle are device pixels. The zoom (`--scale`, scroll) and the buffer
scale are separate multipliers and are named apart in the code. Only integer
buffer scales are possible: a fractional compositor scale (derived from the
output's current mode against its logical size) is rounded **up** and the
compositor downscales the surplus pixels.

## Status

Verified: compiles warning-free with `cargo build -p blitzer-pin` and
`cargo clippy -p blitzer-pin --all-targets`. Unit tests cover the
logical↔device conversion in both directions, the integer buffer scale
(including fractional round-up and rotated outputs), zoom versus buffer scale,
and the click-through border colour.

Untested: everything at runtime. There is no Wayland compositor in the build
environment, so mapping, dragging via `set_margin`, zoom-resizing via
`set_size`, keyboard focus (`KeyboardInteractivity::OnDemand`), the
80 %-of-output clamp, the HiDPI buffer and whether a focused pin keeps its
keyboard focus once its input region is empty (the protocol makes them
independent; individual compositors decide focus policy) have only been checked
against the sctk 0.19 API, its examples and the wlr-layer-shell protocol XML.
