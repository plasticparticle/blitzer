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
  that arrive faster are dequeued and dropped *before* anything converts or
  decodes them, so a 60 fps camera does not spin the CPU and the overlay never
  shows a backlog. With MJPEG that ordering is the difference between one JPEG
  decode per displayed frame and one per captured frame.

Exit codes: `0` normal, `1` Wayland or runtime failure, `4` no usable camera.
`4` is the contract with the caller — `record.rs` falls back to `ffplay` when
`blitzer-cam` is absent, and a `4` tells a future caller the same fallback is
needed.

## Pixel formats: YUYV preferred, MJPEG accepted

`src/v4l2.rs` negotiates one of two formats, in this order:

1. **`V4L2_PIX_FMT_YUYV`** (packed 4:2:2), converted to RGBA in software
   (BT.601 limited range, integer math). Preferred whenever the device offers
   it, and preferred over MJPEG even at the second-choice resolution: it is
   uncompressed, so a frame costs one pass of integer arithmetic per pixel and
   nothing else.
2. **`V4L2_PIX_FMT_MJPEG`** (fourcc `MJPG`), decoded per frame by
   `src/mjpeg.rs` on top of [`zune-jpeg`] — pure Rust, no C dependency, and it
   decodes straight into the one RGBA buffer the frame loop reuses, so a
   displayed frame costs a decode and no allocation.

MJPEG exists here because plenty of UVC webcams offer YUYV only at low
resolution or low frame rate, and some offer nothing but MJPEG. Before, those
cameras were an exit 4.

Two things make webcam MJPEG different from a JPEG on disk, and `src/mjpeg.rs`
handles both:

- **Most UVC cameras omit the `DHT` segment.** Motion-JPEG relies on the
  standard Huffman tables of ITU-T T.81 Annex K being assumed, which is legal
  for that profile and illegal for a standalone JPEG — a general-purpose
  decoder stops with "no Huffman table for component". This is the single most
  common reason a hand-rolled MJPEG capture path shows nothing. `MjpegDecoder`
  walks the marker segments, and when no `DHT` appears before the first `SOS`
  it splices the standard tables in there, into a buffer it reuses frame to
  frame. `zune-jpeg` has no option to supply the tables itself.
- **A dequeued buffer's payload is `bytesused` bytes, not `length`.** For
  MJPEG the mapping is sized for the worst case (~1.8 MB at 720p for a ~40 KB
  frame) and everything past the payload is still the previous frame's tail.
  `v4l2::payload_len` makes that cut for both formats: `bytesused` clamped to
  the mapping, with `bytesused == 0` read as a dropped frame for MJPEG and as
  "this driver does not fill the field in" for YUYV, where an uncompressed
  frame always fills the buffer.

A single MJPEG frame that will not decode is skipped rather than fatal — one
corrupt frame off a USB bus is normal — but 30 consecutive failures (about a
second at the default fps) end the process rather than leave a frozen
picture-in-picture in the recording.

**A device that offers neither YUYV nor MJPEG still exits 4**, with a message
naming what it does offer:

```
blitzer-cam: /dev/video0 (Integrated Camera) will give us neither YUYV nor
MJPEG; blitzer-cam has no H.264/H.265 decoder. Formats offered: H264 (H.264)
```

That remains deliberate: an inter-frame codec means a video decoder in this
crate. Such devices (and virtual/loopback nodes advertising something else)
fall through to the escape hatch — the `ffplay` overlay in
`blitzer-core::record::start_webcam_overlay`, which has all of ffmpeg behind
it. Also still unsupported: multi-planar formats, `USERPTR`/`DMABUF` buffers,
and any per-camera control (exposure, white balance).

Device selection is capability-checked, not name-guessed: many laptops expose
a metadata node at `/dev/video1` that is *not* a capture device, so
`--list-devices` and the default-device search read `VIDIOC_QUERYCAP` and
prefer `device_caps` over `capabilities` (the latter is the union over all of
the driver's nodes) before accepting a node. `--list-devices` then prints each
device's `VIDIOC_ENUM_FMT` list, with the format blitzer-cam would negotiate
marked `*`, so a user can see why theirs did or did not work:

```
/dev/video0	Integrated Camera	YUYV (YUYV 4:2:2)*, MJPG (Motion-JPEG)
/dev/video2	Some MJPEG-only cam	MJPG (Motion-JPEG)*
/dev/video4	Capture card	H264 (H.264)
```

[`zune-jpeg`]: https://crates.io/crates/zune-jpeg

## Status

**Verified here:** `cargo build -p blitzer-cam` is warning-free,
`cargo clippy -p blitzer-cam --all-targets` is clean, and
`cargo test -p blitzer-cam` passes 41 unit tests:

- every `VIDIOC_*` request number re-derived from the `_IOC` encoding and
  cross-checked against the literals printed by a C program that included
  `/usr/include/linux/videodev2.h` on this machine;
- `size_of` and field offsets for `v4l2_capability` (104), `v4l2_format`
  (208), `v4l2_pix_format` (48), `v4l2_requestbuffers` (20), `v4l2_buffer`
  (88) and `v4l2_fmtdesc` (64), all x86_64;
- YUYV → RGBA for white, black, mid grey and BT.601 primaries (±2), stride
  padding, and the geometry rejections;
- the format preference against synthetic `ENUM_FMT` lists: YUYV wins over
  MJPEG whichever order the driver enumerates them in, MJPEG-only is accepted,
  neither-of-the-two is rejected, and an empty list means "try both";
- `payload_len`: `bytesused` rather than `length`, clamped to the mapping, and
  the two different readings of `bytesused == 0`;
- the standard Huffman tables (self-consistent `BITS`/`HUFFVAL`, no code-space
  overflow, a 420-byte `DHT` segment byte-identical in shape to the one
  ffmpeg's mjpeg encoder writes with `-huffman default`);
- the marker walk and the splice: `SOS` found past fill bytes, a missing `DHT`
  noticed, the tables inserted immediately before `SOS` with the rest of the
  stream untouched, a stream that already has tables left alone and not
  copied, and the scratch buffer reused without reallocating;
- MJPEG → RGBA against a baseline JPEG constructed in the test (three
  1x1-sampled components, DC-only blocks, a flat quantiser, ~500 bytes): the
  DHT-less variant is shown to fail on its own and to decode to exactly the
  same pixels once spliced, wrong-sized destinations and a frame whose `SOF`
  disagrees with the negotiated geometry are refused, truncated and non-JPEG
  input errors instead of panicking, and the destination buffer is not
  reallocated across frames;
- the `--list-devices` line format, including the `*` on the format that would
  be negotiated;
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
whether a real camera's MJPEG stream decodes (the decoder was exercised only
against JPEGs built in the test and, during development, against frames from
ffmpeg's mjpeg encoder — never against a UVC camera's own bitstream, which is
where a missing `DQT`, a restart interval or an unusual sampling factor would
show up), what the per-frame decode actually costs at 720p on real hardware
and whether 30 fps is sustainable there, whether the MJPEG format negotiation
picks a sensible frame rate (blitzer-cam sets no `VIDIOC_S_PARM`, so the
driver's default applies — the resolution at which a camera offers YUYV is
often not the resolution at which it offers a useful frame rate),
layer-surface mapping and configure, drag via `set_margin`, scroll resize via
`set_size`, keyboard focus, the frame-callback pacing (including the 500 ms
grace that redraws anyway if a callback never arrives) and signal teardown.
The `vivid` virtual V4L2 driver was not loadable in the container, so not
even a synthetic device was available.

Buffers are drawn at buffer scale 1 (logical size); on a HiDPI output the
compositor upscales, as in `blitzer-pin`.
