//! blitzer-cam: the webcam picture-in-picture overlay.
//!
//! ```text
//! blitzer-cam [--device /dev/videoN] [--size s|m|l] [--corner tl|tr|bl|br]
//!             [--margin PX] [--fps N] [--mirror] [--shape rounded|circle|square]
//!             [--list-devices]
//! ```
//!
//! A `wlr-layer-shell` surface on [`Layer::Overlay`] — a real Wayland
//! surface, so `gpu-screen-recorder`, `wf-recorder` or OBS record it exactly
//! like any other window (see ARCHITECTURE.md R3: there is no way to inject a
//! layer into gsr's GPU pipeline, so the overlay *is* the composite).
//!
//! Frames come from V4L2 directly (see [`v4l2`]), are cropped to the
//! surface's 16:9 centre, scaled with tiny-skia and clipped to the chosen
//! shape. Left-drag moves, scroll resizes, `m` mirrors, `s` cycles the shape,
//! Escape / `q` / middle-click quit. `SIGTERM` (what `blitzer-core`'s
//! `record::stop` sends) and `SIGINT` shut the stream down cleanly.
//!
//! Exit codes: 0 normal, 1 Wayland/runtime failure, 4 no usable camera — 4 is
//! the signal `blitzer-core::record::start_webcam_overlay` needs to fall back
//! to `ffplay`.

mod mjpeg;
mod v4l2;

use anyhow::{Context, Result};
use blitzer_core::theme::Palette;
use clap::{Parser, ValueEnum};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tiny_skia::{FillRule, FilterQuality, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapMut, Rect, Shader, SpreadMode, Stroke, Transform};
use wayland_client::{
    backend::WaylandError,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    Connection, QueueHandle,
};

const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;

/// Exit code the caller reads as "no camera, use the fallback".
const EXIT_NO_DEVICE: u8 = 4;

/// Overlay width limits, logical pixels.
const MIN_WIDTH: u32 = 160;
const MAX_WIDTH: u32 = 640;
const ZOOM_STEP: f32 = 1.1;

/// Corner radius of `--shape rounded`, logical pixels.
const CORNER_RADIUS: f32 = 12.0;
/// Accent border width, logical pixels.
const BORDER_WIDTH: f32 = 2.0;

/// V4L2 buffers to map. Four is enough to absorb a scheduling hiccup without
/// letting the backlog grow into visible latency.
const V4L2_BUFFERS: u32 = 4;

/// Upper bound on a single poll wait, so the signal flag is noticed promptly.
const POLL_CAP_MS: i32 = 50;

/// If the compositor stops sending frame callbacks (occluded surface, or a
/// callback lost to a compositor bug) redraw anyway after this long, rather
/// than freezing the overlay for the rest of the recording.
const FRAME_CALLBACK_GRACE: Duration = Duration::from_millis(500);

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    // Async-signal-safe: a relaxed store and nothing else. The poll loop wakes
    // at most POLL_CAP_MS later and unwinds normally, so STREAMOFF, munmap and
    // the surface destroy all still happen.
    STOP.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
    }
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SizePreset {
    S,
    M,
    L,
}

impl SizePreset {
    /// Logical width in px. The same numbers `blitzer-core`'s `ffplay`
    /// fallback uses, so switching paths does not change the overlay size.
    fn width(self) -> u32 {
        match self {
            SizePreset::S => 240,
            SizePreset::M => 360,
            SizePreset::L => 480,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Corner {
    Tl,
    Tr,
    Bl,
    Br,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Shape {
    Rounded,
    Circle,
    Square,
}

impl Shape {
    fn next(self) -> Shape {
        match self {
            Shape::Rounded => Shape::Circle,
            Shape::Circle => Shape::Square,
            Shape::Square => Shape::Rounded,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "blitzer-cam",
    about = "Webcam picture-in-picture overlay (wlr-layer-shell)",
    long_about = "Shows a webcam as an always-on-top layer-shell surface so a screen recorder \
                  captures it like any other window. YUYV cameras only."
)]
struct Args {
    /// Capture device; default is the lowest-numbered /dev/video* that really captures video.
    #[arg(long, value_name = "PATH")]
    device: Option<PathBuf>,

    /// Overlay width preset: s = 240, m = 360, l = 480 logical px (16:9).
    #[arg(long, value_enum, default_value_t = SizePreset::M)]
    size: SizePreset,

    /// Screen corner to anchor to.
    #[arg(long, value_enum, default_value_t = Corner::Br)]
    corner: Corner,

    /// Distance from the anchored corner, logical px.
    #[arg(long, value_name = "PX", default_value_t = 24)]
    margin: i32,

    /// Redraw cap. The camera may run faster; extra frames are dropped.
    #[arg(long, value_name = "N", default_value_t = 30)]
    fps: u32,

    /// Mirror the image (self-view). Off by default: a mirrored recording confuses viewers.
    #[arg(long)]
    mirror: bool,

    /// Mask applied to the frame.
    #[arg(long, value_enum, default_value_t = Shape::Rounded)]
    shape: Shape,

    /// List capture devices with their card names and exit.
    #[arg(long)]
    list_devices: bool,
}

// ---------------------------------------------------------------------------
// Geometry helpers (unit-tested)
// ---------------------------------------------------------------------------

/// 16:9 height for a logical width.
fn logical_height(width: u32) -> u32 {
    ((width as f32 * 9.0 / 16.0).round() as u32).max(1)
}

fn corner_anchor(corner: Corner) -> Anchor {
    match corner {
        Corner::Tl => Anchor::TOP | Anchor::LEFT,
        Corner::Tr => Anchor::TOP | Anchor::RIGHT,
        Corner::Bl => Anchor::BOTTOM | Anchor::LEFT,
        Corner::Br => Anchor::BOTTOM | Anchor::RIGHT,
    }
}

/// `(top, right, bottom, left)` margins putting the surface `inset` away from
/// the anchored corner. Only the two anchored edges get a margin; the others
/// are 0 because the surface is not stretched.
fn corner_margins(corner: Corner, inset: (i32, i32)) -> (i32, i32, i32, i32) {
    let (x, y) = (inset.0.max(0), inset.1.max(0));
    match corner {
        Corner::Tl => (y, 0, 0, x),
        Corner::Tr => (y, x, 0, 0),
        Corner::Bl => (0, 0, y, x),
        Corner::Br => (0, x, y, 0),
    }
}

/// Moves the overlay by a pointer delta. The inset grows *away* from the
/// anchored edges, so dragging right on a right-anchored overlay must shrink
/// the right margin.
fn shift_inset(corner: Corner, inset: (i32, i32), dx: i32, dy: i32) -> (i32, i32) {
    let sx = match corner {
        Corner::Tr | Corner::Br => -1,
        Corner::Tl | Corner::Bl => 1,
    };
    let sy = match corner {
        Corner::Bl | Corner::Br => -1,
        Corner::Tl | Corner::Tr => 1,
    };
    ((inset.0 + sx * dx).max(0), (inset.1 + sy * dy).max(0))
}

/// Centre crop of a `sw × sh` frame to the aspect `aw : ah`, as `(x, y, w, h)`
/// in source pixels. A 4:3 camera loses top and bottom, a 21:9 one the sides.
fn centre_crop(sw: u32, sh: u32, aw: u32, ah: u32) -> (u32, u32, u32, u32) {
    if sw == 0 || sh == 0 || aw == 0 || ah == 0 {
        return (0, 0, sw, sh);
    }
    let (sw64, sh64) = (sw as u64, sh as u64);
    if sw64 * ah as u64 > sh64 * aw as u64 {
        // Source is wider than the target: crop the sides.
        let cw = ((sh64 * aw as u64) / ah as u64).max(1).min(sw64) as u32;
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        // Source is taller (or equal): crop top and bottom.
        let ch = ((sw64 * ah as u64) / aw as u64).max(1).min(sh64) as u32;
        (0, (sh - ch) / 2, sw, ch)
    }
}

/// Maps camera-frame pixel coordinates onto the surface: the crop rectangle
/// fills the surface exactly, mirrored about the vertical axis on request.
fn frame_transform(crop: (u32, u32, u32, u32), width: f32, height: f32, mirror: bool) -> Transform {
    let (cx, cy, cw, ch) = (crop.0 as f32, crop.1 as f32, crop.2 as f32, crop.3 as f32);
    let sx = if cw > 0.0 { width / cw } else { 1.0 };
    let sy = if ch > 0.0 { height / ch } else { 1.0 };
    if mirror {
        Transform::from_row(-sx, 0.0, 0.0, sy, width + cx * sx, -cy * sy)
    } else {
        Transform::from_row(sx, 0.0, 0.0, sy, -cx * sx, -cy * sy)
    }
}

/// The mask: full rectangle, rounded rectangle or inscribed circle.
fn shape_path(shape: Shape, x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    match shape {
        Shape::Square => Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect),
        Shape::Circle => PathBuilder::from_circle(x + w / 2.0, y + h / 2.0, w.min(h) / 2.0),
        Shape::Rounded => {
            let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
            if r <= 0.0 {
                return Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
            }
            // Circular-arc-to-cubic constant.
            const K: f32 = 0.552_284_8;
            let c = r * K;
            let (x1, y1) = (x + w, y + h);
            let mut pb = PathBuilder::new();
            pb.move_to(x + r, y);
            pb.line_to(x1 - r, y);
            pb.cubic_to(x1 - r + c, y, x1, y + r - c, x1, y + r);
            pb.line_to(x1, y1 - r);
            pb.cubic_to(x1, y1 - r + c, x1 - r + c, y1, x1 - r, y1);
            pb.line_to(x + r, y1);
            pb.cubic_to(x + r - c, y1, x, y1 - r + c, x, y1 - r);
            pb.line_to(x, y + r);
            pb.cubic_to(x, y + r - c, x + r - c, y, x + r, y);
            pb.close();
            pb.finish()
        }
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct Cam {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,

    layer: LayerSurface,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,

    palette: Palette,
    corner: Corner,
    /// Distance from the anchored corner, logical px.
    inset: (i32, i32),
    shape: Shape,
    mirror: bool,

    /// Latest camera frame as opaque RGBA, at the camera's own resolution.
    frame: Pixmap,
    have_frame: bool,

    /// Surface size from the last configure.
    width: u32,
    height: u32,
    /// Width we asked for; the compositor normally grants it.
    logical_width: u32,
    configured: bool,
    frame_pending: bool,
    needs_redraw: bool,
    last_draw: Instant,

    /// Active left-button drag: surface-local pointer position at press.
    drag: Option<(f64, f64)>,
    #[allow(dead_code)]
    modifiers: Modifiers,
    exit: bool,
}

impl Cam {
    fn apply_size(&mut self) {
        let w = self.logical_width;
        let h = logical_height(w);
        self.layer.set_size(w, h);
        self.layer.commit();
    }

    fn apply_margin(&mut self) {
        let (t, r, b, l) = corner_margins(self.corner, self.inset);
        self.layer.set_margin(t, r, b, l);
        self.layer.commit();
    }

    fn resize(&mut self, steps: f32) {
        if steps == 0.0 {
            return;
        }
        let target = (self.logical_width as f32 * ZOOM_STEP.powf(steps)).round();
        let new_w = (target.clamp(MIN_WIDTH as f32, MAX_WIDTH as f32)) as u32;
        if new_w == self.logical_width {
            return;
        }
        self.logical_width = new_w;
        self.apply_size();
    }

    fn on_key(&mut self, keysym: Keysym) {
        match keysym {
            Keysym::Escape | Keysym::q | Keysym::Q => self.exit = true,
            Keysym::m | Keysym::M => {
                self.mirror = !self.mirror;
                self.needs_redraw = true;
            }
            Keysym::s | Keysym::S => {
                self.shape = self.shape.next();
                self.needs_redraw = true;
            }
            _ => {}
        }
    }

    /// Draws when a redraw is wanted and the compositor is ready for one.
    fn maybe_draw(&mut self, qh: &QueueHandle<Self>) {
        if !self.needs_redraw || !self.configured {
            return;
        }
        if self.frame_pending && self.last_draw.elapsed() < FRAME_CALLBACK_GRACE {
            return;
        }
        self.draw(qh);
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let (width, height) = (self.width, self.height);
        if width == 0 || height == 0 {
            return;
        }
        let (fw, fh) = (self.frame.width(), self.frame.height());
        let crop = centre_crop(fw, fh, width.max(1), height.max(1));
        let transform = frame_transform(crop, width as f32, height as f32, self.mirror);
        let mask = shape_path(self.shape, 0.0, 0.0, width as f32, height as f32, CORNER_RADIUS);
        // Stroke centred on a path inset by half the border width, so the
        // whole border lands inside the surface.
        let half = BORDER_WIDTH / 2.0;
        let border = shape_path(self.shape, half, half, width as f32 - BORDER_WIDTH, height as f32 - BORDER_WIDTH, CORNER_RADIUS - half);
        let accent = self.palette.accent;
        let backdrop = self.palette.background;
        let have_frame = self.have_frame;

        let stride = width as i32 * 4;
        let (buffer, canvas) = match self.pool.create_buffer(width as i32, height as i32, stride, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("blitzer-cam: create buffer: {e}");
                return;
            }
        };

        {
            let mut pm = PixmapMut::from_bytes(canvas, width, height).expect("canvas size matches");
            pm.fill(tiny_skia::Color::TRANSPARENT);

            if let Some(mask) = &mask {
                let mut paint = Paint { anti_alias: true, ..Paint::default() };
                if have_frame {
                    paint.shader = Pattern::new(self.frame.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, transform);
                } else {
                    // Until the first frame lands, show the shape filled with
                    // the theme background so the overlay is visibly there.
                    paint.shader = Shader::SolidColor(tiny_skia::Color::from_rgba8(backdrop.r, backdrop.g, backdrop.b, 200));
                }
                pm.fill_path(mask, &paint, FillRule::Winding, Transform::identity(), None);
            }

            if let Some(border) = &border {
                let mut paint = Paint { anti_alias: true, ..Paint::default() };
                paint.set_color_rgba8(accent.r, accent.g, accent.b, accent.a);
                pm.stroke_path(border, &paint, &Stroke { width: BORDER_WIDTH, ..Stroke::default() }, Transform::identity(), None);
            }
        }
        // tiny-skia is premultiplied RGBA; wl_shm ARGB8888 is little-endian BGRA.
        for px in canvas.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        let wl = self.layer.wl_surface();
        wl.damage_buffer(0, 0, width as i32, height as i32);
        wl.frame(qh, wl.clone());
        if let Err(e) = buffer.attach_to(wl) {
            eprintln!("blitzer-cam: attach buffer: {e}");
        }
        self.layer.commit();
        self.frame_pending = true;
        self.needs_redraw = false;
        self.last_draw = Instant::now();
    }
}

// ---------------------------------------------------------------------------
// sctk handlers
// ---------------------------------------------------------------------------

impl CompositorHandler for Cam {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        self.maybe_draw(qh);
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Cam {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Cam {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &LayerSurface, configure: LayerSurfaceConfigure, _: u32) {
        let (w, h) = configure.new_size;
        if w != 0 && h != 0 {
            self.width = w;
            self.height = h;
        } else {
            self.width = self.logical_width;
            self.height = logical_height(self.logical_width);
        }
        self.configured = true;
        self.needs_redraw = true;
        // A configure must be answered with a commit carrying a buffer, so
        // draw even if a frame callback is still outstanding.
        self.draw(qh);
    }
}

impl SeatHandler for Cam {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(k) => self.keyboard = Some(k),
                Err(e) => eprintln!("blitzer-cam: keyboard: {e}"),
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(p) => self.pointer = Some(p),
                Err(e) => eprintln!("blitzer-cam: pointer: {e}"),
            }
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability) {
        if capability == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
        if capability == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for Cam {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}

    fn press_key(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.on_key(event.keysym);
        self.maybe_draw(qh);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, modifiers: Modifiers, _: u32) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for Cam {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let mut resized = false;
        for event in events {
            if &event.surface != self.layer.wl_surface() {
                continue;
            }
            let (px, py) = event.position;
            match event.kind {
                PointerEventKind::Press { button: BTN_LEFT, .. } => self.drag = Some((px, py)),
                PointerEventKind::Release { button: BTN_LEFT, .. } => self.drag = None,
                PointerEventKind::Press { button: BTN_MIDDLE, .. } => self.exit = true,
                PointerEventKind::Motion { .. } => {
                    if let Some((ax, ay)) = self.drag {
                        // Surface-local coordinates shift with the surface, so
                        // the delta from the press point is the movement.
                        let dx = (px - ax).round() as i32;
                        let dy = (py - ay).round() as i32;
                        if dx != 0 || dy != 0 {
                            self.inset = shift_inset(self.corner, self.inset, dx, dy);
                            self.apply_margin();
                        }
                    }
                }
                PointerEventKind::Leave { .. } => self.drag = None,
                PointerEventKind::Axis { vertical, .. } => {
                    let steps = if vertical.discrete != 0 { -(vertical.discrete as f32) } else { -(vertical.absolute as f32) / 15.0 };
                    if steps != 0.0 {
                        self.resize(steps);
                        resized = true;
                    }
                }
                _ => {}
            }
        }
        if resized {
            self.needs_redraw = true;
            self.maybe_draw(qh);
        }
    }
}

impl ShmHandler for Cam {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(Cam);
delegate_output!(Cam);
delegate_shm!(Cam);
delegate_seat!(Cam);
delegate_keyboard!(Cam);
delegate_pointer!(Cam);
delegate_layer!(Cam);
delegate_registry!(Cam);

impl ProvidesRegistryState for Cam {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

/// One `--list-devices` line: path, card name, then the formats the device
/// offers with the one blitzer-cam would negotiate marked `*`.
///
/// The formats are the whole point of the listing now that there are two
/// usable ones: a user whose camera shows `MJPG*` knows it works and pays for
/// a JPEG decode, and one whose camera shows only `H264` knows why the overlay
/// fell back to `ffplay`.
fn device_line(d: &v4l2::DeviceInfo) -> String {
    let chosen = v4l2::preferred_formats(&d.formats).first().copied();
    let formats = if d.formats.is_empty() {
        "no formats reported".to_string()
    } else {
        d.formats
            .iter()
            .map(|f| {
                let star = if chosen.is_some_and(|c| c.fourcc() == f.fourcc) { "*" } else { "" };
                format!("{f}{star}")
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("{}\t{}\t{formats}", d.path.display(), d.card)
}

fn list_devices() -> ExitCode {
    for d in v4l2::list_capture_devices() {
        println!("{}", device_line(&d));
    }
    ExitCode::SUCCESS
}

/// Opens the camera, or returns a [`v4l2::Unavailable`] error (→ exit 4).
fn open_camera(requested: Option<PathBuf>) -> Result<v4l2::Camera> {
    let path = match requested {
        Some(p) => p,
        None => match v4l2::default_device() {
            Some(p) => p,
            None => anyhow::bail!(v4l2::Unavailable("no /dev/video* device reports V4L2_CAP_VIDEO_CAPTURE (is a camera connected, and are you in the `video` group?)".into())),
        },
    };
    v4l2::Camera::open(&path, V4L2_BUFFERS)
}

fn run(args: Args) -> Result<()> {
    let mut camera = open_camera(args.device)?;
    let mut rgba = vec![0u8; camera.rgba_len()];
    let frame = Pixmap::new(camera.width(), camera.height()).context("allocate frame pixmap")?;

    let palette = Palette::load();
    let logical_width = args.size.width().clamp(MIN_WIDTH, MAX_WIDTH);
    let logical_height_px = logical_height(logical_width);
    let inset = (args.margin.max(0), args.margin.max(0));
    let fps = args.fps.clamp(1, 120);
    let interval = Duration::from_micros(1_000_000 / fps as u64);

    let conn = Connection::connect_to_env().context("connect to Wayland display")?;
    let (globals, mut event_queue) = registry_queue_init(&conn).context("initialise registry")?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell = LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;

    let surface = compositor.create_surface(&qh);
    // Overlay, not Top: the PiP has to sit above whatever is being recorded.
    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("blitzer-cam"), None);
    layer.set_anchor(corner_anchor(args.corner));
    let (t, r, b, l) = corner_margins(args.corner, inset);
    layer.set_margin(t, r, b, l);
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    layer.set_size(logical_width, logical_height_px);
    layer.commit();

    // The pool grows by itself when a slot no longer fits, but start it at the
    // largest size a scroll-resize can reach to avoid churn mid-recording.
    let pool_size = (MAX_WIDTH * logical_height(MAX_WIDTH) * 4) as usize;
    let pool = SlotPool::new(pool_size, &shm).context("create shm pool")?;

    let mut app = Cam {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        keyboard: None,
        pointer: None,
        palette,
        corner: args.corner,
        inset,
        shape: args.shape,
        mirror: args.mirror,
        frame,
        have_frame: false,
        width: logical_width,
        height: logical_height_px,
        logical_width,
        configured: false,
        frame_pending: false,
        needs_redraw: true,
        last_draw: Instant::now(),
        drag: None,
        modifiers: Modifiers::default(),
        exit: false,
    };

    let wayland_fd = conn.as_fd().as_raw_fd();
    let camera_fd = camera.as_raw_fd();
    let mut next_frame_due = Instant::now();

    while !app.exit && !STOP.load(Ordering::SeqCst) {
        event_queue.flush().context("flush wayland connection")?;
        event_queue.dispatch_pending(&mut app).context("wayland dispatch")?;
        if app.exit || STOP.load(Ordering::SeqCst) {
            break;
        }

        // A guard must be held across the poll so that a concurrent read
        // cannot swallow the event we are waiting for. `None` means events are
        // already queued, so do not block on the socket at all.
        let guard = event_queue.prepare_read();
        let now = Instant::now();
        let wait_ms = if guard.is_none() {
            0
        } else if now >= next_frame_due {
            POLL_CAP_MS
        } else {
            (next_frame_due - now).as_millis().min(POLL_CAP_MS as u128) as i32
        };

        let mut fds = [libc::pollfd { fd: wayland_fd, events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: camera_fd, events: libc::POLLIN, revents: 0 }];
        let polled = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait_ms) };
        if polled < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err).context("poll");
            }
        }

        if let Some(guard) = guard {
            if fds[0].revents & libc::POLLIN != 0 {
                match guard.read() {
                    Ok(_) => {}
                    // Another thread got there first, or a spurious wakeup.
                    Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e).context("read wayland events"),
                }
            }
        }

        // The camera drives redraws: take the newest frame, no more often than
        // --fps, so a 60 fps camera cannot spin the CPU.
        if Instant::now() >= next_frame_due {
            match camera.grab_latest(&mut rgba, 0) {
                Ok(true) => {
                    app.frame.data_mut().copy_from_slice(&rgba);
                    app.have_frame = true;
                    app.needs_redraw = true;
                    next_frame_due = Instant::now() + interval;
                }
                Ok(false) => {}
                Err(e) => {
                    // A camera that has gone away is fatal: the overlay would
                    // otherwise sit there showing a frozen frame.
                    return Err(e).context("capture frame");
                }
            }
        }
        app.maybe_draw(&qh);
    }

    // Explicit teardown: stop the stream and unmap the buffers first, then let
    // the layer surface go and push the destroy to the compositor.
    drop(camera);
    drop(app);
    let _ = conn.flush();
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    if args.list_devices {
        return list_devices();
    }
    install_signal_handlers();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("blitzer-cam: {e:#}");
            if e.downcast_ref::<v4l2::Unavailable>().is_some() {
                ExitCode::from(EXIT_NO_DEVICE)
            } else {
                ExitCode::from(1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Point;

    fn dev(path: &str, codes: &[&str]) -> v4l2::DeviceInfo {
        v4l2::DeviceInfo {
            path: PathBuf::from(path),
            card: "Integrated Camera".into(),
            formats: codes
                .iter()
                .map(|c| {
                    let b: [u8; 4] = c.as_bytes().try_into().unwrap();
                    v4l2::OfferedFormat { fourcc: v4l2::fourcc(b), description: format!("{c} desc") }
                })
                .collect(),
        }
    }

    #[test]
    fn list_devices_reports_formats_and_marks_the_one_we_would_use() {
        // Tab-separated, so the first two columns are what they always were.
        let line = device_line(&dev("/dev/video0", &["YUYV", "MJPG"]));
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols[0], "/dev/video0");
        assert_eq!(cols[1], "Integrated Camera");
        assert_eq!(cols[2], "YUYV (YUYV desc)*, MJPG (MJPG desc)");

        // MJPEG-only: usable, and the star says so.
        assert_eq!(device_line(&dev("/dev/video2", &["MJPG"])).split('\t').nth(2), Some("MJPG (MJPG desc)*"));
        // Nothing we can decode: formats listed, nothing starred, which is the
        // explanation for the exit 4.
        let unusable = device_line(&dev("/dev/video3", &["H264"]));
        assert!(unusable.ends_with("H264 (H264 desc)"), "{unusable}");
        assert!(!unusable.contains('*'));
        // A driver that answers no ENUM_FMT at all.
        assert!(device_line(&dev("/dev/video4", &[])).ends_with("no formats reported"));
    }

    #[test]
    fn size_presets_match_record_rs() {
        // blitzer-core's ffplay fallback uses the same three widths.
        assert_eq!(SizePreset::S.width(), 240);
        assert_eq!(SizePreset::M.width(), 360);
        assert_eq!(SizePreset::L.width(), 480);
    }

    #[test]
    fn preset_heights_are_16_9() {
        assert_eq!(logical_height(240), 135);
        assert_eq!(logical_height(480), 270);
        assert_eq!(logical_height(640), 360);
        // 360 * 9/16 = 202.5, rounded.
        assert_eq!(logical_height(360), 203);
        assert_eq!(logical_height(0), 1);
    }

    #[test]
    fn corners_map_to_two_anchor_edges() {
        assert_eq!(corner_anchor(Corner::Tl), Anchor::TOP | Anchor::LEFT);
        assert_eq!(corner_anchor(Corner::Tr), Anchor::TOP | Anchor::RIGHT);
        assert_eq!(corner_anchor(Corner::Bl), Anchor::BOTTOM | Anchor::LEFT);
        assert_eq!(corner_anchor(Corner::Br), Anchor::BOTTOM | Anchor::RIGHT);
    }

    #[test]
    fn margins_apply_only_to_anchored_edges() {
        // (top, right, bottom, left)
        assert_eq!(corner_margins(Corner::Tl, (24, 12)), (12, 0, 0, 24));
        assert_eq!(corner_margins(Corner::Tr, (24, 12)), (12, 24, 0, 0));
        assert_eq!(corner_margins(Corner::Bl, (24, 12)), (0, 0, 12, 24));
        assert_eq!(corner_margins(Corner::Br, (24, 12)), (0, 24, 12, 0));
        // Negative insets are clamped away.
        assert_eq!(corner_margins(Corner::Br, (-5, -5)), (0, 0, 0, 0));
    }

    #[test]
    fn dragging_moves_towards_the_pointer() {
        // Top-left anchored: dragging right/down increases both margins.
        assert_eq!(shift_inset(Corner::Tl, (10, 10), 5, 7), (15, 17));
        // Bottom-right anchored: the same drag shrinks both margins.
        assert_eq!(shift_inset(Corner::Br, (10, 10), 5, 7), (5, 3));
        assert_eq!(shift_inset(Corner::Tr, (10, 10), 5, 7), (5, 17));
        assert_eq!(shift_inset(Corner::Bl, (10, 10), 5, 7), (15, 3));
        // Never past the screen edge.
        assert_eq!(shift_inset(Corner::Br, (2, 2), 50, 50), (0, 0));
    }

    #[test]
    fn centre_crop_trims_the_longer_axis() {
        // 4:3 camera into a 16:9 overlay: lose 60 rows top and bottom.
        assert_eq!(centre_crop(640, 480, 16, 9), (0, 60, 640, 360));
        // Already 16:9: nothing to crop.
        assert_eq!(centre_crop(1280, 720, 16, 9), (0, 0, 1280, 720));
        // Ultra-wide source: crop the sides.
        assert_eq!(centre_crop(1920, 720, 16, 9), (320, 0, 1280, 720));
        // Portrait source.
        assert_eq!(centre_crop(480, 640, 16, 9), (0, 185, 480, 270));
        // Degenerate input must not panic or divide by zero.
        assert_eq!(centre_crop(0, 0, 16, 9), (0, 0, 0, 0));
        assert_eq!(centre_crop(640, 480, 0, 0), (0, 0, 640, 480));
    }

    #[test]
    fn crop_of_a_surface_sized_target_is_the_surface_aspect() {
        // The overlay crops to its own pixel size, not a fixed 16:9 constant.
        let (_, y, w, h) = centre_crop(640, 480, 360, 203);
        assert_eq!((w, h), (640, 360));
        assert_eq!(y, 60);
    }

    fn map(t: Transform, x: f32, y: f32) -> (f32, f32) {
        let mut p = [Point::from_xy(x, y)];
        t.map_points(&mut p);
        (p[0].x, p[0].y)
    }

    #[test]
    fn frame_transform_fills_the_surface() {
        // 640x480 camera, 16:9 crop, drawn into a 360x203 surface.
        let crop = centre_crop(640, 480, 360, 203);
        let t = frame_transform(crop, 360.0, 203.0, false);
        let (x0, y0) = map(t, crop.0 as f32, crop.1 as f32);
        assert!(x0.abs() < 0.01 && y0.abs() < 0.01, "crop origin -> ({x0}, {y0})");
        let (x1, y1) = map(t, (crop.0 + crop.2) as f32, (crop.1 + crop.3) as f32);
        assert!((x1 - 360.0).abs() < 0.01 && (y1 - 203.0).abs() < 0.01, "crop corner -> ({x1}, {y1})");
    }

    #[test]
    fn mirroring_flips_x_only() {
        let crop = centre_crop(640, 480, 360, 203);
        let t = frame_transform(crop, 360.0, 203.0, true);
        // The left edge of the crop now lands on the right edge of the surface.
        let (x0, y0) = map(t, crop.0 as f32, crop.1 as f32);
        assert!((x0 - 360.0).abs() < 0.01, "mirrored left edge -> {x0}");
        assert!(y0.abs() < 0.01, "mirrored top edge -> {y0}");
        let (x1, _) = map(t, (crop.0 + crop.2) as f32, crop.1 as f32);
        assert!(x1.abs() < 0.01, "mirrored right edge -> {x1}");
    }

    #[test]
    fn shapes_produce_bounded_paths() {
        let rounded = shape_path(Shape::Rounded, 0.0, 0.0, 360.0, 203.0, CORNER_RADIUS).unwrap();
        let b = rounded.bounds();
        assert!(b.left() >= -0.01 && b.top() >= -0.01 && b.right() <= 360.01 && b.bottom() <= 203.01, "{b:?}");

        let square = shape_path(Shape::Square, 0.0, 0.0, 360.0, 203.0, CORNER_RADIUS).unwrap();
        assert_eq!((square.bounds().width(), square.bounds().height()), (360.0, 203.0));

        // The circle is inscribed on the shorter axis and centred.
        let circle = shape_path(Shape::Circle, 0.0, 0.0, 360.0, 203.0, CORNER_RADIUS).unwrap();
        let cb = circle.bounds();
        assert!((cb.width() - 203.0).abs() < 0.5 && (cb.height() - 203.0).abs() < 0.5, "{cb:?}");
        assert!((cb.left() - (360.0 - 203.0) / 2.0).abs() < 0.5, "{cb:?}");

        // Degenerate sizes produce no path rather than a panic.
        assert!(shape_path(Shape::Rounded, 0.0, 0.0, 0.0, 10.0, 12.0).is_none());
        // A radius larger than the box is clamped, not overflowed.
        let tiny = shape_path(Shape::Rounded, 0.0, 0.0, 4.0, 4.0, 12.0).unwrap();
        assert!(tiny.bounds().width() <= 4.01);
    }

    #[test]
    fn shape_cycles_through_all_three() {
        assert_eq!(Shape::Rounded.next(), Shape::Circle);
        assert_eq!(Shape::Circle.next(), Shape::Square);
        assert_eq!(Shape::Square.next(), Shape::Rounded);
    }

    #[test]
    fn cli_matches_the_contract_in_record_rs() {
        // record.rs spawns: blitzer-cam --corner <c> --size <s> [--device D]
        let a = Args::try_parse_from(["blitzer-cam", "--corner", "br", "--size", "m", "--device", "/dev/video2"]).unwrap();
        assert_eq!(a.corner, Corner::Br);
        assert_eq!(a.size, SizePreset::M);
        assert_eq!(a.device, Some(PathBuf::from("/dev/video2")));

        // Defaults.
        let d = Args::try_parse_from(["blitzer-cam"]).unwrap();
        assert_eq!((d.corner, d.size, d.shape), (Corner::Br, SizePreset::M, Shape::Rounded));
        assert_eq!((d.margin, d.fps, d.mirror, d.list_devices), (24, 30, false, false));

        // Every corner and size spelling record.rs can produce.
        for c in ["tl", "tr", "bl", "br"] {
            assert!(Args::try_parse_from(["blitzer-cam", "--corner", c]).is_ok(), "corner {c}");
        }
        for s in ["s", "m", "l"] {
            assert!(Args::try_parse_from(["blitzer-cam", "--size", s]).is_ok(), "size {s}");
        }
        for s in ["rounded", "circle", "square"] {
            assert!(Args::try_parse_from(["blitzer-cam", "--shape", s]).is_ok(), "shape {s}");
        }
        assert!(Args::try_parse_from(["blitzer-cam", "--corner", "middle"]).is_err());
    }

    #[test]
    fn cli_definition_is_valid() {
        use clap::CommandFactory;
        Args::command().debug_assert();
    }
}
