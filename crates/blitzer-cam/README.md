# blitzer-cam

Webcam picture-in-picture overlay: a `Layer::Overlay` `wlr-layer-shell`
surface built on `smithay-client-toolkit` 0.19 and `tiny-skia`, fed from V4L2
through plain `libc` ioctls. One process per overlay.

```
blitzer-cam [--device /dev/videoN] [--size s|m|l] [--corner tl|tr|bl|br]
            [--margin PX] [--fps N] [--mirror] [--shape rounded|circle|square]
            [--list-devices]
```

This is the "degraded" webcam row of the feature table and decision R3 in
`ARCHITECTURE.md`: `gpu-screen-recorder` has no API for injecting an extra
video layer, so the overlay is a *real* Wayland surface that the recorder
captures like any other window. That also makes it work with `wf-recorder`
and OBS, and it is what `blitzer-core::record::start_webcam_overlay` spawns.

- `Layer::Overlay` (above normal windows, so it is visible over whatever is
  being recorded), exclusive zone 0, `KeyboardInteractivity::OnDemand`.
- Anchored to `--corner` with `--margin` (default 24) on the two anchored
  edges only.
- `--size s|m|l` = 240 / 360 / 480 logical px wide, 16:9 — the same widths
  the `ffplay` fallback in `record.rs` uses.
- The camera frame is centre-cropped to the surface's aspect (a 4:3 camera
  loses top and bottom, not the sides), scaled with a bilinear
  `tiny_skia::Pattern`, clipped to the shape and given a 2 px border in the
  Omarchy accent colour (`blitzer_core::theme::Palette::load()`).
- `--shape rounded` (default, 12 px radius), `circle` (inscribed on the
  shorter axis, so a 16:9 surface keeps transparent side margins) or
  `square`.
- `--mirror` is **off** by default: a mirrored self-view is friendlier to
  look at, but a mirrored *recording* is confusing. `m` flips it live.
- Left-drag moves (updates the layer margins), scroll resizes between 160 and
  640 px wide, `m` toggles mirror, `s` cycles the shape, Escape / `q` /
  middle-click quit.
- `SIGTERM` (what `record::stop` sends), `SIGINT` and `SIGHUP` set a flag that
  the poll loop notices within 50 ms; teardown then runs `VIDIOC_STREAMOFF`,
  `munmap`s every buffer, closes the fd and destroys the layer surface.
- Redraws are driven by the camera and capped to `--fps` (default 30): frames
  that arrive faster are dequeued and dropped without being converted, so a
  60 fps camera does not spin the CPU and the overlay never shows a backlog.

Exit codes: `0` normal, `1` Wayland or runtime failure, `4` no usable camera.
`4` is the contract with the caller — `record.rs` falls back to `ffplay` when
`blitzer-cam` is absent, and a `4` tells a future caller the same fallback is
needed.

## The YUYV-only limitation

`src/v4l2.rs` requests `V4L2_PIX_FMT_YUYV` and converts it to RGBA in
software (BT.601 limited range, integer math). **If the driver will not give
us YUYV, blitzer-cam exits 4** with a message naming the formats the device
does offer, e.g.

```
blitzer-cam: /dev/video0 (Integrated Camera) will not give us YUYV; blitzer-cam
has no JPEG/H.264 decoder. Formats offered: MJPG (Motion-JPEG)
```

That is deliberate and not a bug to be hidden: decoding MJPEG or H.264 would
mean a JPEG/video decoder in this crate, and the workspace has none. Most
UVC webcams expose YUYV at 640×480 or 1280×720 alongside MJPG, so the common
case works; MJPEG-only cameras (and every virtual/loopback device that
advertises something else) fall through to the escape hatch: the `ffplay`
overlay in `blitzer-core::record::start_webcam_overlay`, which has all of
ffmpeg behind it. Also unsupported: multi-planar formats, `USERPTR`/`DMABUF`
buffers, and any per-camera control (exposure, white balance).

Device selection is capability-checked, not name-guessed: many laptops expose
a metadata node at `/dev/video1` that is *not* a capture device, so
`--list-devices` and the default-device search read `VIDIOC_QUERYCAP` and
prefer `device_caps` over `capabilities` (the latter is the union over all of
the driver's nodes) before accepting a node.

## Status

**Verified here:** `cargo build -p blitzer-cam` is warning-free,
`cargo clippy -p blitzer-cam --all-targets` is clean, and
`cargo test -p blitzer-cam` passes 24 unit tests:

- every `VIDIOC_*` request number re-derived from the `_IOC` encoding and
  cross-checked against the literals printed by a C program that included
  `/usr/include/linux/videodev2.h` on this machine;
- `size_of` and field offsets for `v4l2_capability` (104), `v4l2_format`
  (208), `v4l2_pix_format` (48), `v4l2_requestbuffers` (20), `v4l2_buffer`
  (88) and `v4l2_fmtdesc` (64), all x86_64;
- YUYV → RGBA for white, black, mid grey and BT.601 primaries (±2), stride
  padding, and the geometry rejections;
- `/dev/videoN` enumeration and numeric ordering (`video10` after `video2`),
  and the `device_caps` preference;
- corner → `Anchor` mapping, margins per corner, drag direction per corner,
  aspect-crop maths, the frame→surface transform (with and without mirror),
  shape-path bounds, and the CLI contract `record.rs` depends on.

**Untested — no compositor and no camera in the build environment:** every
runtime path. Specifically the ioctl sequence against a real driver
(`QUERYCAP` → `ENUM_FMT` → `S_FMT` → `REQBUFS` → `QUERYBUF` → `mmap` →
`QBUF` → `STREAMON` → poll/`DQBUF`/`QBUF` → `STREAMOFF`), whether the
negotiated size and `bytesperline` are handled as the driver reports them,
layer-surface mapping and configure, drag via `set_margin`, scroll resize via
`set_size`, keyboard focus, the frame-callback pacing (including the 500 ms
grace that redraws anyway if a callback never arrives) and signal teardown.
The `vivid` virtual V4L2 driver was not loadable in the container, so not
even a synthetic device was available.

Buffers are drawn at buffer scale 1 (logical size); on a HiDPI output the
compositor upscales, as in `blitzer-pin`.
