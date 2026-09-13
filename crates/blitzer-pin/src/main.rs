//! blitzer-pin: pin an image to the screen as an always-on-top floating
//! preview (wlr-layer-shell, Layer::Top, sctk + tiny-skia into wl_shm).
//!
//! ```text
//! blitzer-pin FILE.png [--at X,Y] [--scale F] [--opacity F]
//! ```
//!
//! Left-drag moves, scroll zooms, Escape or middle-click closes, `c` copies
//! the file to the clipboard, `o` opens it in blitzer-editor, `t` toggles
//! opacity between 1.0 and 0.5, `x` toggles click-through. One process per pin.
//!
//! Sizes and positions are *logical* pixels (what the compositor configures);
//! the wl_shm buffer is *device* pixels, logical x the surface's integer
//! buffer scale.

use anyhow::{anyhow, bail, Context, Result};
use blitzer_core::theme::{Color, Palette};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region, SurfaceData},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputInfo, OutputState},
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
use std::path::PathBuf;
use std::process::ExitCode;
use tiny_skia::{FilterQuality, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke, StrokeDash, Transform};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    Connection, Proxy, QueueHandle,
};

const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;
const ZOOM_STEP: f32 = 1.1;
const MIN_SCALE: f32 = 0.1;
const MAX_SCALE: f32 = 8.0;
const DEFAULT_POS: (i32, i32) = (40, 40);
/// Border width in logical pixels.
const BORDER_WIDTH: f32 = 1.0;
/// Dash pattern (logical pixels) marking the click-through state.
const CLICK_THROUGH_DASH: [f32; 2] = [6.0, 4.0];

// ---------------------------------------------------------------------------
// Coordinate spaces
//
// *Logical* pixels are what the compositor configures and what pointer events
// arrive in: the pin's position, its surface size and `Pin::scale` (the zoom
// factor from image pixels to logical pixels) all live there. *Device* pixels
// are what the wl_shm buffer holds: logical x `Pin::buffer_scale`, the
// output's integer scale factor, which is a separate thing from the zoom.
// ---------------------------------------------------------------------------

/// Logical -> device pixels for an integer buffer `scale`.
fn to_device(logical: i32, scale: i32) -> i32 {
    logical.saturating_mul(scale.max(1))
}

/// Device -> logical pixels for an integer buffer `scale`. Exact for sizes we
/// allocated ourselves: those are always a whole multiple of the scale.
fn to_logical(device: i32, scale: i32) -> i32 {
    device / scale.max(1)
}

/// The integer buffer scale to use for an output: `wl_output.scale`, raised to
/// cover a fractional compositor scale derived from the current mode against
/// the logical size. `wl_surface.set_buffer_scale` only takes integers, so a
/// fractional scale is rounded *up* and the compositor downscales the surplus.
fn output_buffer_scale(scale_factor: i32, mode_px: Option<(i32, i32)>, logical_size: Option<(i32, i32)>) -> i32 {
    let mut scale = scale_factor;
    if let (Some((mw, mh)), Some((lw, lh))) = (mode_px, logical_size) {
        if mw > 0 && mh > 0 && lw > 0 && lh > 0 {
            // The smaller per-axis ratio is the scale even on a rotated output,
            // where the transform swaps the logical axes and so inflates one
            // ratio while shrinking the other.
            let ratio = (mw as f64 / lw as f64).min(mh as f64 / lh as f64);
            if ratio.is_finite() {
                scale = scale.max(ratio.ceil() as i32);
            }
        }
    }
    scale.clamp(1, 8)
}

fn info_buffer_scale(info: &OutputInfo) -> i32 {
    let mode = info.modes.iter().find(|m| m.current).map(|m| m.dimensions);
    output_buffer_scale(info.scale_factor, mode, info.logical_size)
}

/// Logical surface size for an image shown at `zoom` logical pixels per image
/// pixel (at least 1x1, so the surface is always mappable).
fn zoomed_size(image_w: u32, image_h: u32, zoom: f32) -> (u32, u32) {
    let px = |v: u32| (v as f32 * zoom).round().max(1.0) as u32;
    (px(image_w), px(image_h))
}

/// Border colour: the accent at the pin's own opacity while interactive,
/// dimmed while click-through (where it is also drawn dashed), so the state is
/// visible on a surface that no longer reacts to the pointer.
fn border_color(accent: Color, opacity: f32, click_through: bool) -> Color {
    let base = accent.a as f32 * opacity.clamp(0.0, 1.0).max(0.5);
    let alpha = if click_through { base * 0.55 } else { base };
    accent.with_alpha(alpha.round().clamp(0.0, 255.0) as u8)
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

struct Args {
    file: PathBuf,
    at: Option<(i32, i32)>,
    scale: Option<f32>,
    opacity: f32,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let mut file = None;
    let mut at = None;
    let mut scale = None;
    let mut opacity = 1.0f32;
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| anyhow!("{name} needs a value"));
        match a.as_str() {
            "--at" => {
                let v = value("--at")?;
                let (x, y) = v.split_once(',').ok_or_else(|| anyhow!("--at expects X,Y"))?;
                at = Some((x.trim().parse().context("--at X")?, y.trim().parse().context("--at Y")?));
            }
            "--scale" => scale = Some(value("--scale")?.parse::<f32>().context("--scale")?),
            "--opacity" => opacity = value("--opacity")?.parse::<f32>().context("--opacity")?,
            "-h" | "--help" => {
                println!("usage: blitzer-pin FILE.png [--at X,Y] [--scale F] [--opacity F]");
                std::process::exit(0);
            }
            s if s.starts_with('-') => bail!("unknown argument `{s}`"),
            _ => {
                if file.is_some() {
                    bail!("only one file may be pinned per process");
                }
                file = Some(PathBuf::from(a));
            }
        }
    }
    let file = file.ok_or_else(|| anyhow!("usage: blitzer-pin FILE.png [--at X,Y] [--scale F] [--opacity F]"))?;
    Ok(Args { file, at, scale: scale.filter(|s| *s > 0.0), opacity: opacity.clamp(0.0, 1.0) })
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct Pin {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    pool: SlotPool,

    layer: LayerSurface,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,

    file: PathBuf,
    image: Pixmap,
    palette: Palette,
    /// Position of the pin's top-left corner on the output (layer margins),
    /// in logical pixels.
    pos: (i32, i32),
    /// Zoom: logical pixels per image pixel. Unrelated to `buffer_scale`.
    scale: f32,
    opacity: f32,
    /// Initial 80 %-of-output clamp has been applied.
    clamped: bool,
    /// Integer buffer scale: device pixels per logical pixel on this surface.
    buffer_scale: i32,
    /// The surface accepts no pointer input: clicks land on what is beneath.
    click_through: bool,

    /// Logical surface size from the last configure.
    width: u32,
    height: u32,
    configured: bool,
    frame_pending: bool,
    needs_redraw: bool,

    /// Active left-button drag: pointer position (surface-local) at press.
    drag: Option<(f64, f64)>,
    #[allow(dead_code)]
    modifiers: Modifiers,
    exit: bool,
}

impl Pin {
    /// Logical surface size for the current zoom.
    fn desired_size(&self) -> (u32, u32) {
        zoomed_size(self.image.width(), self.image.height(), self.scale)
    }

    fn apply_size(&mut self) {
        let (w, h) = self.desired_size();
        self.layer.set_size(w, h);
        self.layer.commit();
    }

    fn apply_margin(&mut self) {
        self.layer.set_margin(self.pos.1, 0, 0, self.pos.0);
        self.layer.commit();
    }

    fn request_redraw(&mut self, qh: &QueueHandle<Self>) {
        self.needs_redraw = true;
        if self.configured && !self.frame_pending {
            self.draw(qh);
        }
    }

    /// Adopts a new integer buffer scale. Can arrive long after the surface is
    /// mapped (the pin dragged onto a 2x monitor, or the output rescaled): the
    /// redraw reallocates the buffer at the new device size.
    fn apply_buffer_scale(&mut self, qh: &QueueHandle<Self>, scale: i32) {
        let scale = scale.clamp(1, 8);
        if self.buffer_scale == scale {
            return;
        }
        self.buffer_scale = scale;
        let _ = self.layer.set_buffer_scale(scale as u32);
        self.request_redraw(qh);
    }

    /// Picks up the buffer scale of the output the surface is on.
    fn adopt_output_scale(&mut self, qh: &QueueHandle<Self>, output: &wl_output::WlOutput) {
        if let Some(scale) = self.output_state.info(output).map(|i| info_buffer_scale(&i)) {
            self.apply_buffer_scale(qh, scale);
        }
    }

    /// Applies the click-through state to the surface's input region.
    ///
    /// Click-through is an **empty** `wl_region`: no part of the surface accepts
    /// pointer input, so clicks land on whatever is underneath (the layer-shell
    /// protocol names exactly this under `set_keyboard_interactivity`: "Layer
    /// surfaces receive pointer, touch, and tablet events normally. If you do
    /// not want to receive them, set the input region on your surface to an
    /// empty region."). `None` restores the default, which is the whole surface.
    ///
    /// Keyboard interactivity is a separate, double-buffered layer-surface
    /// property and stays `OnDemand`, so a focused pin can still be toggled
    /// back with `x` while click-through.
    fn apply_input_region(&mut self) {
        if !self.click_through {
            self.layer.set_input_region(None);
            self.layer.commit();
            return;
        }
        match Region::new(&self.compositor) {
            Ok(region) => {
                // Nothing is added to the region, so it stays empty.
                self.layer.set_input_region(Some(region.wl_region()));
                self.layer.commit();
                // `set_input_region` is double buffered and the compositor has
                // taken the region into its pending state by now, so the
                // wl_region object can go (Region destroys it on drop).
            }
            Err(e) => eprintln!("blitzer-pin: create input region: {e}"),
        }
    }

    /// Clamps the initial scale so the pin covers at most 80 % of the
    /// output's logical size. Runs once, when the first output is known.
    fn clamp_to_output(&mut self, output: &wl_output::WlOutput) {
        if self.clamped {
            return;
        }
        let Some((ow, oh)) = self.output_state.info(output).and_then(|i| i.logical_size) else { return };
        if ow <= 0 || oh <= 0 {
            return;
        }
        self.clamped = true;
        let max_w = ow as f32 * 0.8;
        let max_h = oh as f32 * 0.8;
        let (w, h) = (self.image.width() as f32 * self.scale, self.image.height() as f32 * self.scale);
        let f = (max_w / w).min(max_h / h);
        if f < 1.0 {
            self.scale = (self.scale * f).clamp(MIN_SCALE, MAX_SCALE);
            self.apply_size();
        }
    }

    fn zoom(&mut self, steps: f32) {
        if steps == 0.0 {
            return;
        }
        let factor = ZOOM_STEP.powf(steps);
        let new_scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        if (new_scale - self.scale).abs() < f32::EPSILON {
            return;
        }
        self.scale = new_scale;
        self.apply_size();
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        // `self.width`/`self.height` are LOGICAL; the buffer, its stride and the
        // damage rectangle below are DEVICE pixels.
        let (logical_w, logical_h) = (self.width as i32, self.height as i32);
        if logical_w <= 0 || logical_h <= 0 {
            return;
        }
        let scale = self.buffer_scale;
        let dev_w = to_device(logical_w, scale);
        let dev_h = to_device(logical_h, scale);
        // The device size is a whole multiple of the scale, so it maps back to
        // the logical size the compositor configured.
        debug_assert_eq!((to_logical(dev_w, scale), to_logical(dev_h, scale)), (logical_w, logical_h));
        let (width, height) = (dev_w as u32, dev_h as u32);
        let stride = dev_w * 4;
        let (buffer, canvas) = match self.pool.create_buffer(dev_w, dev_h, stride, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("blitzer-pin: create buffer: {e}");
                return;
            }
        };

        {
            let mut pm = PixmapMut::from_bytes(canvas, width, height).expect("canvas size matches");
            pm.fill(tiny_skia::Color::TRANSPARENT);

            // LOGICAL → DEVICE for the border; the image gets its own transform
            // because it is mapped straight from image pixels to the buffer.
            let s = scale.max(1) as f32;
            let t = Transform::from_scale(s, s);

            // Fit the image into the whole buffer (normally image × zoom × scale).
            let sx = dev_w as f32 / self.image.width() as f32;
            let sy = dev_h as f32 / self.image.height() as f32;
            let quality = if (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3 { FilterQuality::Nearest } else { FilterQuality::Bilinear };
            let paint = PixmapPaint { opacity: self.opacity, quality, ..PixmapPaint::default() };
            pm.draw_pixmap(0, 0, self.image.as_ref(), &paint, Transform::from_scale(sx, sy), None);

            // 1 logical px accent border just inside the surface edge; dimmed
            // and dashed while click-through, so the state is never invisible.
            let half = BORDER_WIDTH / 2.0;
            if let Some(r) = tiny_skia::Rect::from_xywh(half, half, logical_w as f32 - BORDER_WIDTH, logical_h as f32 - BORDER_WIDTH) {
                let c = border_color(self.palette.accent, self.opacity, self.click_through);
                let mut border = Paint::default();
                border.set_color_rgba8(c.r, c.g, c.b, c.a);
                border.anti_alias = false; // axis-aligned, dashes included
                let dash = if self.click_through { StrokeDash::new(CLICK_THROUGH_DASH.to_vec(), 0.0) } else { None };
                pm.stroke_path(&PathBuilder::from_rect(r), &border, &Stroke { width: BORDER_WIDTH, dash, ..Stroke::default() }, t, None);
            }
        }
        // tiny-skia is premultiplied RGBA; wl_shm ARGB8888 is little-endian BGRA.
        for px in canvas.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        let wl = self.layer.wl_surface();
        // `damage_buffer` is in buffer (device) pixels.
        wl.damage_buffer(0, 0, dev_w, dev_h);
        wl.frame(qh, wl.clone());
        if let Err(e) = buffer.attach_to(wl) {
            eprintln!("blitzer-pin: attach buffer: {e}");
        }
        self.layer.commit();
        self.frame_pending = true;
        self.needs_redraw = false;
    }

    fn on_key(&mut self, keysym: Keysym) {
        match keysym {
            Keysym::Escape | Keysym::q => self.exit = true,
            Keysym::c | Keysym::C => {
                if let Err(e) = blitzer_core::clipboard::copy_file(&self.file, "image/png") {
                    eprintln!("blitzer-pin: copy: {e}");
                }
            }
            Keysym::o | Keysym::O => {
                let r = std::process::Command::new("blitzer-editor").arg(&self.file).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
                match r {
                    // Detached: the child outlives us; nobody waits for it.
                    Ok(child) => drop(child),
                    Err(e) => eprintln!("blitzer-pin: blitzer-editor: {e}"),
                }
            }
            Keysym::t | Keysym::T => {
                self.opacity = if self.opacity < 0.99 { 1.0 } else { 0.5 };
            }
            Keysym::x | Keysym::X => {
                self.click_through = !self.click_through;
                self.apply_input_region();
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// sctk handlers
// ---------------------------------------------------------------------------

impl CompositorHandler for Pin {
    fn scale_factor_changed(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, new_factor: i32) {
        if surface == self.layer.wl_surface() {
            self.apply_buffer_scale(qh, new_factor);
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        if self.needs_redraw {
            self.draw(qh);
        }
    }

    fn surface_enter(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, output: &wl_output::WlOutput) {
        self.clamp_to_output(output);
        // Authoritative: the surface really is on this output.
        self.adopt_output_scale(qh, output);
    }
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Pin {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        // Before the first configure the surface has no output yet; use the
        // first advertised one for the initial size clamp.
        self.clamp_to_output(&output);
    }
    fn update_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        // Only the output(s) this surface is actually on may change its scale.
        if self.layer.wl_surface().data::<SurfaceData>().map(|d| d.outputs().any(|o| o == output)).unwrap_or(false) {
            self.adopt_output_scale(qh, &output);
        }
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Pin {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &LayerSurface, configure: LayerSurfaceConfigure, _: u32) {
        let (w, h) = configure.new_size;
        if w != 0 && h != 0 {
            self.width = w;
            self.height = h;
        } else {
            let (dw, dh) = self.desired_size();
            self.width = dw;
            self.height = dh;
        }
        self.configured = true;
        self.needs_redraw = true;
        // A configure must be answered with a commit carrying a buffer; draw
        // regardless of an outstanding frame callback.
        self.draw(qh);
    }
}

impl SeatHandler for Pin {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(k) => self.keyboard = Some(k),
                Err(e) => eprintln!("blitzer-pin: keyboard: {e}"),
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(p) => self.pointer = Some(p),
                Err(e) => eprintln!("blitzer-pin: pointer: {e}"),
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

impl KeyboardHandler for Pin {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}

    fn press_key(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.on_key(event.keysym);
        self.request_redraw(qh);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, modifiers: Modifiers, _: u32) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for Pin {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let mut redraw = false;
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
                        // Surface-local coordinates shift as the surface moves,
                        // so the delta from the press point is the movement.
                        let dx = (px - ax).round() as i32;
                        let dy = (py - ay).round() as i32;
                        if dx != 0 || dy != 0 {
                            self.pos.0 = (self.pos.0 + dx).max(0);
                            self.pos.1 = (self.pos.1 + dy).max(0);
                            self.apply_margin();
                        }
                    }
                }
                PointerEventKind::Leave { .. } => self.drag = None,
                PointerEventKind::Axis { vertical, .. } => {
                    let steps = if vertical.discrete != 0 { -(vertical.discrete as f32) } else { -(vertical.absolute as f32) / 15.0 };
                    if steps != 0.0 {
                        self.zoom(steps);
                        redraw = true;
                    }
                }
                _ => {}
            }
        }
        if redraw {
            self.request_redraw(qh);
        }
    }
}

impl ShmHandler for Pin {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(Pin);
delegate_output!(Pin);
delegate_shm!(Pin);
delegate_seat!(Pin);
delegate_keyboard!(Pin);
delegate_pointer!(Pin);
delegate_layer!(Pin);
delegate_registry!(Pin);

impl ProvidesRegistryState for Pin {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn run() -> Result<()> {
    let args = parse_args()?;
    let image = Pixmap::load_png(&args.file).with_context(|| format!("decode {}", args.file.display()))?;
    if image.width() == 0 || image.height() == 0 {
        bail!("{} is empty", args.file.display());
    }
    let palette = Palette::load();
    let pos = args.at.unwrap_or(DEFAULT_POS);
    let scale = args.scale.unwrap_or(1.0).clamp(MIN_SCALE, MAX_SCALE);

    let conn = Connection::connect_to_env().context("connect to Wayland display")?;
    let (globals, mut event_queue) = registry_queue_init(&conn).context("initialise registry")?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell = LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;

    let surface = compositor.create_surface(&qh);
    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Top, Some("blitzer-pin"), None);
    layer.set_anchor(Anchor::TOP | Anchor::LEFT);
    layer.set_margin(pos.1, 0, 0, pos.0);
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    // Logical size; the buffer is this times the output's integer scale.
    let (init_w, init_h) = zoomed_size(image.width(), image.height(), scale);
    layer.set_size(init_w, init_h);
    layer.commit();

    let pool = SlotPool::new((init_w * init_h * 4).max(64 * 64 * 4) as usize, &shm).context("create shm pool")?;

    let mut app = Pin {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        shm,
        pool,
        layer,
        keyboard: None,
        pointer: None,
        file: args.file,
        image,
        palette,
        pos,
        scale,
        opacity: args.opacity,
        clamped: false,
        // Starts at 1 and is corrected as soon as the surface enters an output
        // (or the compositor advertises a preferred buffer scale).
        buffer_scale: 1,
        click_through: false,
        width: init_w,
        height: init_h,
        configured: false,
        frame_pending: false,
        needs_redraw: true,
        drag: None,
        modifiers: Modifiers::default(),
        exit: false,
    };

    loop {
        event_queue.blocking_dispatch(&mut app).context("wayland dispatch")?;
        if app.exit {
            return Ok(());
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("blitzer-pin: {e:#}");
            ExitCode::from(1)
        }
    }
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_and_device_convert_both_ways() {
        for scale in 1..=4 {
            for logical in [0, 1, 7, 640, 1920] {
                let device = to_device(logical, scale);
                assert_eq!(device, logical * scale, "logical {logical} at scale {scale}");
                assert_eq!(to_logical(device, scale), logical, "round trip at scale {scale}");
            }
        }
        // A 2x surface holds twice as many device pixels per logical pixel.
        assert_eq!(to_device(800, 2), 1600);
        assert_eq!(to_logical(1600, 2), 800);
        // A bogus scale of 0 behaves like 1 instead of dividing by zero.
        assert_eq!(to_device(100, 0), 100);
        assert_eq!(to_logical(100, 0), 100);
    }

    #[test]
    fn buffer_scale_rounds_fractional_scaling_up() {
        assert_eq!(output_buffer_scale(1, None, None), 1);
        assert_eq!(output_buffer_scale(2, None, None), 2);
        // 3840x2160 presented as 1920x1080 logical: exactly 2.
        assert_eq!(output_buffer_scale(1, Some((3840, 2160)), Some((1920, 1080))), 2);
        // Fractional 1.5 (2560x1440 -> 1707x960 logical): rounded up to 2.
        assert_eq!(output_buffer_scale(1, Some((2560, 1440)), Some((1707, 960))), 2);
        // Rotated 90 degrees at scale 1: the axes are swapped, not scaled.
        assert_eq!(output_buffer_scale(1, Some((2560, 1440)), Some((1440, 2560))), 1);
        // Never below 1 or above the clamp, whatever the compositor reports.
        assert_eq!(output_buffer_scale(0, Some((0, 0)), Some((0, 0))), 1);
        assert_eq!(output_buffer_scale(99, None, None), 8);
    }

    #[test]
    fn zoom_is_separate_from_buffer_scale() {
        // 100x50 image at zoom 2 is 200x100 LOGICAL, and 400x200 DEVICE on a
        // 2x output: the two factors multiply, neither stands for the other.
        let (lw, lh) = zoomed_size(100, 50, 2.0);
        assert_eq!((lw, lh), (200, 100));
        assert_eq!((to_device(lw as i32, 2), to_device(lh as i32, 2)), (400, 200));
        // A tiny zoom still leaves a mappable 1x1 surface.
        assert_eq!(zoomed_size(10, 10, 0.01), (1, 1));
        assert_eq!(zoomed_size(7, 3, 1.0), (7, 3));
    }

    #[test]
    fn click_through_border_is_dimmed() {
        let accent = Color::rgba(0x7a, 0xa2, 0xf7, 255);
        let solid = border_color(accent, 1.0, false);
        let ghost = border_color(accent, 1.0, true);
        assert_eq!(solid.a, 255);
        assert!(ghost.a < solid.a, "click-through border must be visibly dimmer");
        assert!(ghost.a > 0, "and must still be visible");
        assert_eq!((ghost.r, ghost.g, ghost.b), (accent.r, accent.g, accent.b));
        // A translucent pin keeps a readable border: the opacity floor is 0.5.
        assert_eq!(border_color(accent, 0.0, false).a, border_color(accent, 0.5, false).a);
        // An out-of-range opacity is clamped, not wrapped around.
        assert_eq!(border_color(accent, 4.0, false).a, 255);
        assert_eq!(border_color(Color::rgba(1, 2, 3, 200), 4.0, false).a, 200);
    }
}
