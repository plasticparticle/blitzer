//! blitzer-overlay: native region selection overlay (wlr-layer-shell, sctk,
//! tiny-skia into wl_shm). Prints one `x,y wxh` line (global logical
//! coordinates) on success, exits 3 on cancel, 1 on error.
//!
//! CLI contract (see `blitzer_core::capture::select_native`):
//!
//! ```text
//! blitzer-overlay --mode smart|region [--palette <JSON Palette>]
//!                 [--freeze PATH.ppm --layout "x,y wxh"] [--rects-stdin]
//! ```

mod font;
mod ppm;

use anyhow::{anyhow, bail, Context, Result};
use blitzer_core::geometry::Rect;
use blitzer_core::theme::{Color, Palette};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::io::Read;
use std::process::ExitCode;
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, PixmapPaint, Stroke, Transform};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    Connection, QueueHandle,
};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
/// A press/release pair with less movement than this is a click, not a drag.
const CLICK_SLOP: i32 = 3;
const BORDER_WIDTH: f32 = 2.0;

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

struct Args {
    /// Accepted for forward compatibility; `smart` and `region` behave the same.
    #[allow(dead_code)]
    mode: String,
    palette: Palette,
    freeze: Option<std::path::PathBuf>,
    layout: Option<Rect>,
    rects_stdin: bool,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let mut out = Args { mode: "smart".into(), palette: Palette::default(), freeze: None, layout: None, rects_stdin: false };
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| anyhow!("{name} needs a value"));
        match a.as_str() {
            "--mode" => out.mode = value("--mode")?,
            "--palette" => {
                let json = value("--palette")?;
                out.palette = serde_json::from_str(&json).context("invalid --palette JSON")?;
            }
            "--freeze" => out.freeze = Some(value("--freeze")?.into()),
            "--layout" => {
                let s = value("--layout")?;
                out.layout = Some(s.parse::<Rect>().map_err(|e| anyhow!("{e}"))?);
            }
            "--rects-stdin" => out.rects_stdin = true,
            "-h" | "--help" => {
                println!("usage: blitzer-overlay --mode smart|region [--palette JSON] [--freeze PATH.ppm --layout \"x,y wxh\"] [--rects-stdin]");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`"),
        }
    }
    if out.freeze.is_some() != out.layout.is_some() {
        bail!("--freeze and --layout must be given together");
    }
    Ok(out)
}

fn read_rects_stdin() -> Vec<Rect> {
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() {
        return Vec::new();
    }
    s.lines().filter(|l| !l.trim().is_empty()).filter_map(|l| l.parse::<Rect>().ok()).filter(|r| !r.is_empty()).collect()
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// The frozen desktop frame in layout coordinates. `scale` = pixels per
/// logical unit (grim writes physical pixels).
struct Frozen {
    pixmap: tiny_skia::Pixmap,
    layout: Rect,
    scale: f32,
}

struct OutputSurface {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    /// Global logical position of this output (layout coordinates).
    origin: (i32, i32),
    width: u32,
    height: u32,
    configured: bool,
    /// A frame callback is outstanding; do not draw until it fires.
    frame_pending: bool,
    /// Something changed since the last draw.
    needs_redraw: bool,
}

impl OutputSurface {
    fn rect(&self) -> Rect {
        Rect::new(self.origin.0, self.origin.1, self.width as i32, self.height as i32)
    }
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    anchor: (i32, i32),
    last: (i32, i32),
    /// Space was held at press time: the drag translates the selection.
    moving: bool,
    /// Pointer travelled further than `CLICK_SLOP` since the press.
    moved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Selected(Rect),
    Cancelled,
}

struct Overlay {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,

    surfaces: Vec<OutputSurface>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<ThemedPointer>,
    set_cursor: bool,

    palette: Palette,
    frozen: Option<Frozen>,
    snap_rects: Vec<Rect>,

    modifiers: Modifiers,
    space_held: bool,
    pointer_pos: Option<(i32, i32)>,
    drag: Option<Drag>,
    selection: Option<Rect>,
    hover: Option<Rect>,
    outcome: Option<Outcome>,
}

impl Overlay {
    /// Smallest snap rect containing the point. Input is largest-first, so
    /// the last containing one is the smallest.
    fn snap_at(&self, x: i32, y: i32) -> Option<Rect> {
        self.snap_rects.iter().rev().find(|r| r.contains(x, y)).copied()
    }

    fn request_redraw(&mut self, qh: &QueueHandle<Self>) {
        for i in 0..self.surfaces.len() {
            self.surfaces[i].needs_redraw = true;
            if self.surfaces[i].configured && !self.surfaces[i].frame_pending {
                self.draw(qh, i);
            }
        }
    }

    fn confirm(&mut self, rect: Rect) {
        if !rect.is_empty() {
            self.outcome = Some(Outcome::Selected(rect));
        }
    }

    fn confirm_current(&mut self) {
        if let Some(sel) = self.selection.filter(|r| !r.is_empty()) {
            self.confirm(sel);
        } else if let Some(h) = self.hover {
            self.confirm(h);
        }
    }

    fn update_hover(&mut self) {
        self.hover = match (self.drag, self.pointer_pos) {
            (None, Some((x, y))) => self.snap_at(x, y),
            _ => None,
        };
    }

    fn create_surface_for(&mut self, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.surfaces.iter().any(|s| s.output == output) {
            return;
        }
        let origin = self.output_origin(&output);
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("blitzer-overlay"), Some(&output));
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.set_size(0, 0);
        layer.commit();
        self.surfaces.push(OutputSurface { output, layer, origin, width: 0, height: 0, configured: false, frame_pending: false, needs_redraw: true });
    }

    fn output_origin(&self, output: &wl_output::WlOutput) -> (i32, i32) {
        match self.output_state.info(output) {
            Some(info) => info.logical_position.unwrap_or(info.location),
            None => (0, 0),
        }
    }

    /// Renders surface `idx` into a fresh wl_shm buffer and commits it.
    fn draw(&mut self, qh: &QueueHandle<Self>, idx: usize) {
        let surface_rect = self.surfaces[idx].rect();
        let (width, height) = (surface_rect.w as u32, surface_rect.h as u32);
        if width == 0 || height == 0 {
            return;
        }
        let stride = width as i32 * 4;
        let (buffer, canvas) = match self.pool.create_buffer(width as i32, height as i32, stride, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("blitzer-overlay: create buffer: {e}");
                return;
            }
        };

        {
            let mut pm = PixmapMut::from_bytes(canvas, width, height).expect("canvas size matches");
            render(&mut pm, surface_rect, &self.palette, self.frozen.as_ref(), self.selection, self.hover);
        }
        // tiny-skia writes premultiplied RGBA; wl_shm ARGB8888 is little-endian
        // premultiplied BGRA. Swap R and B in place.
        for px in canvas.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }

        let s = &mut self.surfaces[idx];
        let wl = s.layer.wl_surface();
        // Buffers are drawn at logical size with buffer scale 1; on HiDPI
        // outputs the compositor upscales. Good enough for the MVP.
        wl.damage_buffer(0, 0, width as i32, height as i32);
        wl.frame(qh, wl.clone());
        if let Err(e) = buffer.attach_to(wl) {
            eprintln!("blitzer-overlay: attach buffer: {e}");
        }
        s.layer.commit();
        s.frame_pending = true;
        s.needs_redraw = false;
    }

    // ---- input -----------------------------------------------------------

    fn on_press(&mut self, button: u32, gx: i32, gy: i32) {
        match button {
            BTN_LEFT => {
                let moving = self.space_held && self.selection.map(|r| !r.is_empty()).unwrap_or(false);
                self.drag = Some(Drag { anchor: (gx, gy), last: (gx, gy), moving, moved: false });
                if !moving {
                    self.selection = Some(Rect::new(gx, gy, 0, 0));
                }
                self.hover = None;
            }
            BTN_RIGHT => self.outcome = Some(Outcome::Cancelled),
            _ => {}
        }
    }

    fn on_motion(&mut self, gx: i32, gy: i32) {
        self.pointer_pos = Some((gx, gy));
        if let Some(mut d) = self.drag {
            if (gx - d.anchor.0).abs() > CLICK_SLOP || (gy - d.anchor.1).abs() > CLICK_SLOP {
                d.moved = true;
            }
            if d.moving {
                if let Some(sel) = self.selection.as_mut() {
                    sel.x += gx - d.last.0;
                    sel.y += gy - d.last.1;
                }
            } else {
                self.selection = Some(Rect::from_corners(d.anchor.0, d.anchor.1, gx, gy));
            }
            d.last = (gx, gy);
            self.drag = Some(d);
        } else {
            self.update_hover();
        }
    }

    fn on_release(&mut self, button: u32, gx: i32, gy: i32) {
        if button != BTN_LEFT {
            return;
        }
        let Some(d) = self.drag.take() else { return };
        if d.moving {
            // Moved selection stays; Enter (or another drag) confirms.
            self.update_hover();
            return;
        }
        if d.moved {
            let sel = Rect::from_corners(d.anchor.0, d.anchor.1, gx, gy);
            self.selection = Some(sel);
            self.confirm(sel);
            return;
        }
        // A click: pick the smallest window rect under the pointer.
        self.selection = None;
        if let Some(r) = self.snap_at(gx, gy) {
            self.confirm(r);
        }
        self.update_hover();
    }

    fn on_key(&mut self, keysym: Keysym) {
        let step = if self.modifiers.shift { 10 } else { 1 };
        let nudge = |sel: &mut Option<Rect>, dx: i32, dy: i32| {
            if let Some(r) = sel.as_mut() {
                r.x += dx;
                r.y += dy;
            }
        };
        match keysym {
            Keysym::Escape => self.outcome = Some(Outcome::Cancelled),
            Keysym::Return | Keysym::KP_Enter => self.confirm_current(),
            Keysym::space => self.space_held = true,
            Keysym::Left => nudge(&mut self.selection, -step, 0),
            Keysym::Right => nudge(&mut self.selection, step, 0),
            Keysym::Up => nudge(&mut self.selection, 0, -step),
            Keysym::Down => nudge(&mut self.selection, 0, step),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn paint_for(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = false;
    p
}

fn skia_rect(r: Rect) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_xywh(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
}

fn fill_rect(pm: &mut PixmapMut, r: Rect, paint: &Paint) {
    if let Some(sr) = skia_rect(r) {
        pm.fill_rect(sr, paint, Transform::identity(), None);
    }
}

/// Draws one output's view. `surface` is the output's rectangle in layout
/// coordinates; everything else is in layout coordinates as well.
fn render(pm: &mut PixmapMut, surface: Rect, palette: &Palette, frozen: Option<&Frozen>, selection: Option<Rect>, hover: Option<Rect>) {
    pm.fill(tiny_skia::Color::TRANSPARENT);

    // 1. Frozen frame (or nothing: the live desktop shows through).
    if let Some(f) = frozen {
        let ox = (surface.x - f.layout.x) as f32;
        let oy = (surface.y - f.layout.y) as f32;
        let quality = if (f.scale - 1.0).abs() < 1e-3 { tiny_skia::FilterQuality::Nearest } else { tiny_skia::FilterQuality::Bilinear };
        let paint = PixmapPaint { quality, ..PixmapPaint::default() };
        // Source pixel (px) maps to canvas ((px - ox*scale) / scale).
        let t = Transform::from_translate(-ox * f.scale, -oy * f.scale).post_scale(1.0 / f.scale, 1.0 / f.scale);
        pm.draw_pixmap(0, 0, f.pixmap.as_ref(), &paint, t, None);
    }

    // 2. Dim everything except the active rectangle.
    let active = selection.filter(|r| !r.is_empty()).or(hover);
    let dim = paint_for(palette.dim());
    let local = |r: Rect| r.relative_to(&surface);
    let full = Rect::new(0, 0, surface.w, surface.h);
    match active.and_then(|a| a.intersect(&surface)).map(local) {
        Some(cut) => {
            // Four bands around the cutout.
            fill_rect(pm, Rect::new(0, 0, full.w, cut.y), &dim);
            fill_rect(pm, Rect::new(0, cut.bottom(), full.w, full.h - cut.bottom()), &dim);
            fill_rect(pm, Rect::new(0, cut.y, cut.x, cut.h), &dim);
            fill_rect(pm, Rect::new(cut.right(), cut.y, full.w - cut.right(), cut.h), &dim);
        }
        None => fill_rect(pm, full, &dim),
    }

    // 3. Accent border around the active rectangle (drawn even when the
    //    rectangle lies partly on another output, so it joins up).
    if let Some(a) = active {
        let l = local(a);
        let half = BORDER_WIDTH / 2.0;
        if let Some(r) = tiny_skia::Rect::from_xywh(l.x as f32 - half, l.y as f32 - half, l.w as f32 + BORDER_WIDTH, l.h as f32 + BORDER_WIDTH) {
            let path = PathBuilder::from_rect(r);
            let mut paint = paint_for(palette.accent);
            paint.anti_alias = true;
            let stroke = Stroke { width: BORDER_WIDTH, ..Stroke::default() };
            pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    // 4. Size label near the bottom-right corner of the selection.
    if let Some(sel) = selection.filter(|r| !r.is_empty()) {
        draw_size_label(pm, surface, sel, palette);
    }
}

fn draw_size_label(pm: &mut PixmapMut, surface: Rect, sel: Rect, palette: &Palette) {
    const PX: i32 = 2; // font pixel size
    const PAD: i32 = 6;
    let text = format!("{}x{}", sel.w, sel.h);
    let tw = font::text_width(&text, PX);
    let th = font::GLYPH_H * PX;
    let bw = tw + PAD * 2;
    let bh = th + PAD * 2;
    // Prefer below the selection, right-aligned; fall back to inside.
    let mut bx = sel.right() - bw;
    let mut by = sel.bottom() + 6;
    if by + bh > surface.bottom() {
        by = sel.bottom() - bh - 6;
    }
    if bx < surface.x {
        bx = sel.x;
    }
    let bx = bx - surface.x;
    let by = by - surface.y;

    if let Some(path) = rounded_rect(bx as f32, by as f32, bw as f32, bh as f32, 4.0) {
        let mut bg = paint_for(palette.background.with_alpha(230));
        bg.anti_alias = true;
        pm.fill_path(&path, &bg, FillRule::Winding, Transform::identity(), None);
        let mut border = paint_for(palette.accent);
        border.anti_alias = true;
        pm.stroke_path(&path, &border, &Stroke { width: 1.0, ..Stroke::default() }, Transform::identity(), None);
    }
    let fg = paint_for(palette.foreground);
    font::draw_text(pm, &text, bx + PAD, by + PAD, PX, &fg);
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

// ---------------------------------------------------------------------------
// sctk handlers
// ---------------------------------------------------------------------------

impl CompositorHandler for Overlay {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(i) = self.surfaces.iter().position(|s| s.layer.wl_surface() == surface) {
            self.surfaces[i].frame_pending = false;
            if self.surfaces[i].needs_redraw {
                self.draw(qh, i);
            }
        }
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Overlay {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.create_surface_for(qh, output);
    }

    fn update_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let origin = self.output_origin(&output);
        if let Some(s) = self.surfaces.iter_mut().find(|s| s.output == output) {
            if s.origin != origin {
                s.origin = origin;
                self.request_redraw(qh);
            }
        }
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.surfaces.retain(|s| s.output != output);
    }
}

impl LayerShellHandler for Overlay {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfaces.retain(|s| &s.layer != layer);
        if self.surfaces.is_empty() {
            self.outcome = Some(Outcome::Cancelled);
        }
    }

    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, layer: &LayerSurface, configure: LayerSurfaceConfigure, _: u32) {
        let Some(i) = self.surfaces.iter().position(|s| &s.layer == layer) else { return };
        {
            let s = &mut self.surfaces[i];
            let (w, h) = configure.new_size;
            if w != 0 && h != 0 {
                s.width = w;
                s.height = h;
            } else if let Some((lw, lh)) = self.output_state.info(&s.output).and_then(|i| i.logical_size) {
                s.width = lw.max(1) as u32;
                s.height = lh.max(1) as u32;
            }
            s.origin = match self.output_state.info(&s.output) {
                Some(info) => info.logical_position.unwrap_or(info.location),
                None => s.origin,
            };
            s.configured = true;
            s.needs_redraw = true;
        }
        if !self.surfaces[i].frame_pending {
            self.draw(qh, i);
        }
    }
}

impl SeatHandler for Overlay {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(k) => self.keyboard = Some(k),
                Err(e) => eprintln!("blitzer-overlay: keyboard: {e}"),
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            let cursor_surface = self.compositor.create_surface(qh);
            match self.seat_state.get_pointer_with_theme(qh, &seat, self.shm.wl_shm(), cursor_surface, ThemeSpec::default()) {
                Ok(p) => self.pointer = Some(p),
                Err(e) => eprintln!("blitzer-overlay: pointer: {e}"),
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
                p.pointer().release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for Overlay {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {
        self.space_held = false;
    }

    fn press_key(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.on_key(event.keysym);
        self.request_redraw(qh);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        if event.keysym == Keysym::space {
            self.space_held = false;
        }
    }

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, modifiers: Modifiers, _: u32) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for Overlay {
    fn pointer_frame(&mut self, conn: &Connection, qh: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let mut changed = false;
        for event in events {
            let Some(origin) = self.surfaces.iter().find(|s| s.layer.wl_surface() == &event.surface).map(|s| s.origin) else { continue };
            let gx = event.position.0.round() as i32 + origin.0;
            let gy = event.position.1.round() as i32 + origin.1;
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.set_cursor = true;
                    self.on_motion(gx, gy);
                }
                PointerEventKind::Leave { .. } => {}
                PointerEventKind::Motion { .. } => self.on_motion(gx, gy),
                PointerEventKind::Press { button, .. } => {
                    self.on_motion(gx, gy);
                    self.on_press(button, gx, gy);
                }
                PointerEventKind::Release { button, .. } => self.on_release(button, gx, gy),
                PointerEventKind::Axis { .. } => {}
            }
            changed = true;
        }
        if self.set_cursor {
            if let Some(p) = &self.pointer {
                // Errors (no theme, no enter serial yet) are cosmetic.
                let _ = p.set_cursor(conn, CursorIcon::Crosshair);
            }
            self.set_cursor = false;
        }
        if changed {
            self.request_redraw(qh);
        }
    }
}

impl ShmHandler for Overlay {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(Overlay);
delegate_output!(Overlay);
delegate_shm!(Overlay);
delegate_seat!(Overlay);
delegate_keyboard!(Overlay);
delegate_pointer!(Overlay);
delegate_layer!(Overlay);
delegate_registry!(Overlay);

impl ProvidesRegistryState for Overlay {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn load_frozen(path: &std::path::Path, layout: Rect) -> Result<Frozen> {
    let img = ppm::read_p6(path).with_context(|| format!("read frozen frame {}", path.display()))?;
    let mut pixmap = tiny_skia::Pixmap::new(img.width, img.height).ok_or_else(|| anyhow!("frozen frame has zero size"))?;
    for (dst, src) in pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(img.rgb.as_chunks::<3>().0) {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = 255;
    }
    let scale = if layout.w > 0 { img.width as f32 / layout.w as f32 } else { 1.0 };
    Ok(Frozen { pixmap, layout, scale: if scale > 0.0 { scale } else { 1.0 } })
}

fn run() -> Result<Outcome> {
    let args = parse_args()?;
    let snap_rects = if args.rects_stdin { read_rects_stdin() } else { Vec::new() };
    let frozen = match (&args.freeze, args.layout) {
        (Some(p), Some(l)) => match load_frozen(p, l) {
            Ok(f) => Some(f),
            Err(e) => {
                eprintln!("blitzer-overlay: {e:#}; continuing without frozen frame");
                None
            }
        },
        _ => None,
    };

    let conn = Connection::connect_to_env().context("connect to Wayland display")?;
    let (globals, mut event_queue) = registry_queue_init(&conn).context("initialise registry")?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell = LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;
    let pool = SlotPool::new(1920 * 1080 * 4, &shm).context("create shm pool")?;

    let mut app = Overlay {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        surfaces: Vec::new(),
        keyboard: None,
        pointer: None,
        set_cursor: false,
        palette: args.palette,
        frozen,
        snap_rects,
        modifiers: Modifiers::default(),
        space_held: false,
        pointer_pos: None,
        drag: None,
        selection: None,
        hover: None,
        outcome: None,
    };

    // Surfaces are created from `new_output`, which fires once the output
    // globals have been fully advertised (and again on hotplug).
    loop {
        event_queue.blocking_dispatch(&mut app).context("wayland dispatch")?;
        if let Some(o) = app.outcome {
            // Unmap everything before the parent grabs the screen.
            app.surfaces.clear();
            let _ = conn.flush();
            return Ok(o);
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(Outcome::Selected(r)) => {
            println!("{}", r.to_slurp());
            ExitCode::SUCCESS
        }
        Ok(Outcome::Cancelled) => ExitCode::from(3),
        Err(e) => {
            eprintln!("blitzer-overlay: {e:#}");
            ExitCode::from(1)
        }
    }
}
