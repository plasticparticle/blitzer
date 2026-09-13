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
  between 1.0 and 0.5.
- 1 px accent border from the current Omarchy palette (`Palette::load()`).

## Status

Verified: compiles warning-free with `cargo build -p blitzer-pin`.

Untested: everything at runtime. There is no Wayland compositor in the build
environment, so mapping, dragging via `set_margin`, zoom-resizing via
`set_size`, keyboard focus (`KeyboardInteractivity::OnDemand`) and the
80 %-of-output clamp have only been checked against the sctk 0.19 API and
examples. Buffers use buffer scale 1 (logical size); HiDPI outputs upscale.
