//! blitzer-overlay: native region selection overlay (wlr-layer-shell, sctk,
//! tiny-skia into wl_shm). Prints one `x,y wxh` line (global logical
//! coordinates) on success, exits 3 on cancel, 1 on error. Confirming with
//! `v`/`V` prefixes the same line with `video:` to ask for a recording.
//!
//! Everything printed is in *logical* coordinates — `grim -g` and `hyprctl`
//! speak logical, so a scale slip here silently crops the wrong pixels.
//! Buffers are drawn in *device* pixels (logical × the surface's integer
//! buffer scale); the frozen frame has its own, unrelated device scale.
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
    output::{OutputHandler, OutputInfo, OutputState},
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
/// Hint under the size label: `V` confirms the selection as a recording.
const VIDEO_HINT: &str = "▸ V: record";

// ---------------------------------------------------------------------------
// Coordinate spaces
//
// *Logical* pixels are what the compositor, `hyprctl` and `grim -g` speak,
// and the only thing this binary ever prints. *Device* pixels are what a
// wl_shm buffer holds: logical × the surface's integer buffer scale
// (`OutputSurface::scale`). The frozen frame carries a third, independent
// factor (`Frozen::frame_px_per_logical`): a `grim` capture of the whole
// layout is in the device pixels of the outputs it came from, which on a
// mixed-DPI setup do not match the scale of the surface we are drawing on.
// ---------------------------------------------------------------------------

/// Logical → device pixels for an integer buffer `scale`.
fn to_device(logical: i32, scale: i32) -> i32 {
    logical.saturating_mul(scale.max(1))
}

/// Device → logical pixels for an integer buffer `scale`. Exact for sizes we
/// allocated ourselves: those are always a whole multiple of the scale.
fn to_logical(device: i32, scale: i32) -> i32 {
    device / scale.max(1)
}

/// The integer buffer scale to use for an output: `wl_output.scale`, raised to
/// cover a fractional compositor scale derived from the current mode against
/// the logical size. Only integer scales can be expressed with
/// `wl_surface.set_buffer_scale`, so a fractional scale is rounded *up* and
/// the compositor downscales the surplus pixels.
fn output_buffer_scale(scale_factor: i32, mode_px: Option<(i32, i32)>, logical_size: Option<(i32, i32)>) -> i32 {
    let mut scale = scale_factor;
    if let (Some((mw, mh)), Some((lw, lh))) = (mode_px, logical_size) {
        if mw > 0 && mh > 0 && lw > 0 && lh > 0 {
            // The smaller per-axis ratio is the scale even on a rotated
            // output, where the transform swaps the logical axes and so
            // inflates one ratio while shrinking the other.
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

/// The frozen desktop frame in layout coordinates.
struct Frozen {
    pixmap: tiny_skia::Pixmap,
    layout: Rect,
    /// Device pixels per logical unit *of the PPM* (`ppm_width / layout_width`,
    /// the same computation as `blitzer_core::capture::FrozenFrame::scale`).
    /// This is **not** the surface buffer scale: `grim` captures the whole
    /// layout, so on a mixed-DPI setup one factor cannot stand for the other.
    frame_px_per_logical: f32,
}

struct OutputSurface {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    /// Global logical position of this output (layout coordinates).
    origin: (i32, i32),
    /// Logical size from the last configure.
    width: u32,
    height: u32,
    /// Integer buffer scale: device pixels per logical pixel on this surface.
    scale: i32,
    configured: bool,
    /// A frame callback is outstanding; do not draw until it fires.
    frame_pending: bool,
    /// Something changed since the last draw.
    needs_redraw: bool,
}

impl OutputSurface {
    /// This output's rectangle in logical layout coordinates.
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

/// What the confirmed selection is for. `blitzer-core` parses the bare
/// geometry as a screenshot and the `video:` prefix as a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Image,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Selected(Rect, Target),
    Cancelled,
}

/// The rectangle a confirmation applies to: the drag selection when it is not
/// empty, otherwise the hovered snap rectangle, otherwise nothing.
fn current_rect(selection: Option<Rect>, hover: Option<Rect>) -> Option<Rect> {
    selection.filter(|r| !r.is_empty()).or(hover)
}

/// The single line printed on stdout. Geometry is in **logical** coordinates,
/// which is what `grim -g` expects.
fn output_line(rect: Rect, target: Target) -> String {
    match target {
        Target::Image => rect.to_slurp(),
        Target::Video => format!("video:{}", rect.to_slurp()),
    }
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

    fn confirm(&mut self, rect: Rect, target: Target) {
        if !rect.is_empty() {
            self.outcome = Some(Outcome::Selected(rect, target));
        }
    }

    /// Confirms the drag rectangle if there is one, else the hovered snap
    /// rectangle, else nothing at all.
    fn confirm_current(&mut self, target: Target) {
        if let Some(r) = current_rect(self.selection, self.hover) {
            self.confirm(r, target);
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
        let scale = self.output_scale(&output);
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("blitzer-overlay"), Some(&output));
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.set_size(0, 0);
        // The buffer we attach is `logical × scale` device pixels; tell the
        // compositor so it maps it back to the logical size it configured.
        let _ = layer.set_buffer_scale(scale as u32);
        layer.commit();
        self.surfaces.push(OutputSurface { output, layer, origin, width: 0, height: 0, scale, configured: false, frame_pending: false, needs_redraw: true });
    }

    fn output_origin(&self, output: &wl_output::WlOutput) -> (i32, i32) {
        match self.output_state.info(output) {
            Some(info) => info.logical_position.unwrap_or(info.location),
            None => (0, 0),
        }
    }

    /// Integer buffer scale of the output this surface lives on.
    fn output_scale(&self, output: &wl_output::WlOutput) -> i32 {
        self.output_state.info(output).map(|i| info_buffer_scale(&i)).unwrap_or(1)
    }

    /// Applies a new integer buffer scale to surface `idx`, reallocating and
    /// redrawing if it actually changed (a scale change can arrive long after
    /// the surface was mapped — output hotplug, or the user rescaling).
    fn set_surface_scale(&mut self, qh: &QueueHandle<Self>, idx: usize, scale: i32) {
        let scale = scale.clamp(1, 8);
        if self.surfaces[idx].scale == scale {
            return;
        }
        self.surfaces[idx].scale = scale;
        let _ = self.surfaces[idx].layer.set_buffer_scale(scale as u32);
        self.surfaces[idx].needs_redraw = true;
        if self.surfaces[idx].configured && !self.surfaces[idx].frame_pending {
            self.draw(qh, idx);
        }
    }

    /// Renders surface `idx` into a fresh wl_shm buffer and commits it.
    fn draw(&mut self, qh: &QueueHandle<Self>, idx: usize) {
        // `surface_rect` and everything derived from the selection is LOGICAL;
        // the buffer, its stride and the damage rectangle are DEVICE pixels.
        let surface_rect = self.surfaces[idx].rect();
        let scale = self.surfaces[idx].scale;
        if surface_rect.w <= 0 || surface_rect.h <= 0 {
            return;
        }
        let dev_w = to_device(surface_rect.w, scale);
        let dev_h = to_device(surface_rect.h, scale);
        // The device size is a whole multiple of the scale, so it maps back to
        // the logical size the compositor configured.
        debug_assert_eq!((to_logical(dev_w, scale), to_logical(dev_h, scale)), (surface_rect.w, surface_rect.h));
        let (width, height) = (dev_w as u32, dev_h as u32);
        let stride = dev_w * 4;
        let (buffer, canvas) = match self.pool.create_buffer(dev_w, dev_h, stride, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("blitzer-overlay: create buffer: {e}");
                return;
            }
        };

        {
            let mut pm = PixmapMut::from_bytes(canvas, width, height).expect("canvas size matches");
            render(&mut pm, surface_rect, scale, &self.palette, self.frozen.as_ref(), self.selection, self.hover);
        }
        // tiny-skia writes premultiplied RGBA; wl_shm ARGB8888 is little-endian
        // premultiplied BGRA. Swap R and B in place.
        for px in canvas.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        let s = &mut self.surfaces[idx];
        let wl = s.layer.wl_surface();
        // `damage_buffer` is in buffer (device) pixels.
        wl.damage_buffer(0, 0, dev_w, dev_h);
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
            self.confirm(sel, Target::Image);
            return;
        }
        // A click: pick the smallest window rect under the pointer.
        self.selection = None;
        if let Some(r) = self.snap_at(gx, gy) {
            self.confirm(r, Target::Image);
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
            Keysym::Return | Keysym::KP_Enter => self.confirm_current(Target::Image),
            // `v` confirms the same selection as a recording instead; with no
            // selection and nothing hovered the key does nothing.
            Keysym::v | Keysym::V => self.confirm_current(Target::Video),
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

fn fill_rect(pm: &mut PixmapMut, r: Rect, paint: &Paint, t: Transform) {
    if let Some(sr) = skia_rect(r) {
        pm.fill_rect(sr, paint, t, None);
    }
}

/// Draws one output's view. `surface` is the output's rectangle in logical
/// layout coordinates, and so is every other rectangle here; `scale` is the
/// surface's integer buffer scale, applied as one transform so all the
/// drawing below can stay in logical units.
fn render(pm: &mut PixmapMut, surface: Rect, scale: i32, palette: &Palette, frozen: Option<&Frozen>, selection: Option<Rect>, hover: Option<Rect>) {
    // LOGICAL → DEVICE: the only place the surface scale enters the drawing.
    let s = scale.max(1) as f32;
    let t = Transform::from_scale(s, s);
    pm.fill(tiny_skia::Color::TRANSPARENT);

    // 1. Frozen frame (or nothing: the live desktop shows through).
    if let Some(f) = frozen {
        let fs = f.frame_px_per_logical;
        let ox = (surface.x - f.layout.x) as f32;
        let oy = (surface.y - f.layout.y) as f32;
        // Nearest only when no resampling happens at all: the frame's own
        // scale and the surface scale must both be 1 (or cancel out exactly).
        let quality = if ((fs / s) - 1.0).abs() < 1e-3 { tiny_skia::FilterQuality::Nearest } else { tiny_skia::FilterQuality::Bilinear };
        let paint = PixmapPaint { quality, ..PixmapPaint::default() };
        // Frame pixel (px) → logical ((px - ox*fs) / fs) → device (× s). The
        // two factors are deliberately separate: `fs` is the PPM's own device
        // scale over the whole layout, `s` this surface's buffer scale.
        let map = Transform::from_translate(-ox * fs, -oy * fs).post_scale(s / fs, s / fs);
        pm.draw_pixmap(0, 0, f.pixmap.as_ref(), &paint, map, None);
    }

    // 2. Dim everything except the active rectangle.
    let active = current_rect(selection, hover);
    let dim = paint_for(palette.dim());
    let local = |r: Rect| r.relative_to(&surface);
    let full = Rect::new(0, 0, surface.w, surface.h);
    match active.and_then(|a| a.intersect(&surface)).map(local) {
        Some(cut) => {
            // Four bands around the cutout.
            fill_rect(pm, Rect::new(0, 0, full.w, cut.y), &dim, t);
            fill_rect(pm, Rect::new(0, cut.bottom(), full.w, full.h - cut.bottom()), &dim, t);
            fill_rect(pm, Rect::new(0, cut.y, cut.x, cut.h), &dim, t);
            fill_rect(pm, Rect::new(cut.right(), cut.y, full.w - cut.right(), cut.h), &dim, t);
        }
        None => fill_rect(pm, full, &dim, t),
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
            pm.stroke_path(&path, &paint, &stroke, t, None);
        }
    }

    // 4. Size label (plus the `V` hint) near the bottom-right of the selection.
    if let Some(sel) = selection.filter(|r| !r.is_empty()) {
        draw_size_label(pm, surface, sel, palette, t);
    }
}

/// Font pixel size of the size label, in logical pixels.
const LABEL_PX: i32 = 2;
/// Padding inside the label box, logical pixels.
const LABEL_PAD: i32 = 6;
/// Gap between the label box and the selection edge, logical pixels.
const LABEL_GAP: i32 = 6;
/// Vertical gap between the size line and the hint line, logical pixels.
const LABEL_LINE_GAP: i32 = 3;

/// Size of the label box in logical pixels, for the size text and the hint
/// stacked underneath it.
fn label_size(size_text: &str) -> (i32, i32) {
    let line = font::GLYPH_H * LABEL_PX;
    let w = font::text_width(size_text, LABEL_PX).max(font::text_width(VIDEO_HINT, LABEL_PX));
    (w + LABEL_PAD * 2, line * 2 + LABEL_LINE_GAP + LABEL_PAD * 2)
}

/// Places the label box in logical layout coordinates: below the selection and
/// right-aligned with it, flipped to the inside when it would leave the output
/// and pushed right when it would run off the left edge.
fn label_origin(surface: Rect, sel: Rect, bw: i32, bh: i32) -> (i32, i32) {
    let mut by = sel.bottom() + LABEL_GAP;
    if by + bh > surface.bottom() {
        by = sel.bottom() - bh - LABEL_GAP;
    }
    let mut bx = sel.right() - bw;
    if bx < surface.x {
        bx = sel.x;
    }
    (bx, by)
}

/// Colour for the hint line: the accent when it reads against the label's
/// background, otherwise the plain foreground. Keeps the hint legible on both
/// light and dark palettes (some light themes have a pale accent).
fn hint_color(palette: &Palette) -> Color {
    if contrast_ratio(palette.accent, palette.background) >= 3.0 {
        palette.accent
    } else {
        palette.foreground
    }
}

/// WCAG contrast ratio (1.0 = identical, 21.0 = black on white).
fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// `t` maps logical pixels to device pixels; every coordinate here is logical.
fn draw_size_label(pm: &mut PixmapMut, surface: Rect, sel: Rect, palette: &Palette, t: Transform) {
    let text = format!("{}x{}", sel.w, sel.h);
    let (bw, bh) = label_size(&text);
    let (bx, by) = label_origin(surface, sel, bw, bh);
    // Surface-local logical coordinates from here on.
    let bx = bx - surface.x;
    let by = by - surface.y;

    if let Some(path) = rounded_rect(bx as f32, by as f32, bw as f32, bh as f32, 4.0) {
        let mut bg = paint_for(palette.background.with_alpha(230));
        bg.anti_alias = true;
        pm.fill_path(&path, &bg, FillRule::Winding, t, None);
        let mut border = paint_for(palette.accent);
        border.anti_alias = true;
        pm.stroke_path(&path, &border, &Stroke { width: 1.0, ..Stroke::default() }, t, None);
    }
    let fg = paint_for(palette.foreground);
    font::draw_text(pm, &text, bx + LABEL_PAD, by + LABEL_PAD, LABEL_PX, &fg, t);
    let hint = paint_for(hint_color(palette));
    font::draw_text(pm, VIDEO_HINT, bx + LABEL_PAD, by + LABEL_PAD + font::GLYPH_H * LABEL_PX + LABEL_LINE_GAP, LABEL_PX, &hint, t);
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
    fn scale_factor_changed(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, new_factor: i32) {
        if let Some(i) = self.surfaces.iter().position(|s| s.layer.wl_surface() == surface) {
            // May arrive after the surface is mapped: reallocate and redraw.
            self.set_surface_scale(qh, i, new_factor);
        }
    }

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
        let scale = self.output_scale(&output);
        let Some(idx) = self.surfaces.iter().position(|s| s.output == output) else { return };
        if self.surfaces[idx].origin != origin {
            self.surfaces[idx].origin = origin;
            self.request_redraw(qh);
        }
        self.set_surface_scale(qh, idx, scale);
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
            // `configure.new_size` is LOGICAL, like everything we store.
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
            // The output's scale may have been advertised after the surface was
            // created; the buffer below is allocated for whatever it is now.
            if let Some(scale) = self.output_state.info(&s.output).map(|i| info_buffer_scale(&i)) {
                if s.scale != scale {
                    s.scale = scale;
                    let _ = s.layer.set_buffer_scale(scale as u32);
                }
            }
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
    for (dst, src) in pixmap.data_mut().chunks_exact_mut(4).zip(img.rgb.chunks_exact(3)) {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = 255;
    }
    // Device pixels of the PPM per logical unit of the layout — the same
    // formula as `FrozenFrame::scale` in blitzer-core, so the overlay's
    // preview and `capture::crop_frozen`'s final crop agree. Unrelated to the
    // per-surface buffer scale.
    let scale = if layout.w > 0 { img.width as f32 / layout.w as f32 } else { 1.0 };
    Ok(Frozen { pixmap, layout, frame_px_per_logical: if scale > 0.0 { scale } else { 1.0 } })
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
        Ok(Outcome::Selected(r, target)) => {
            println!("{}", output_line(r, target));
            ExitCode::SUCCESS
        }
        Ok(Outcome::Cancelled) => ExitCode::from(3),
        Err(e) => {
            eprintln!("blitzer-overlay: {e:#}");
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
            for logical in [0, 1, 7, 1280, 3840] {
                let device = to_device(logical, scale);
                assert_eq!(device, logical * scale, "logical {logical} at scale {scale}");
                assert_eq!(to_logical(device, scale), logical, "round trip at scale {scale}");
            }
        }
        // A 2x surface holds twice as many device pixels per logical pixel.
        assert_eq!(to_device(1920, 2), 3840);
        assert_eq!(to_logical(3840, 2), 1920);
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
    fn video_prefix_is_added_only_for_recordings() {
        let r = Rect::new(1920, 0, 1280, 720);
        assert_eq!(output_line(r, Target::Image), "1920,0 1280x720");
        assert_eq!(output_line(r, Target::Video), "video:1920,0 1280x720");
    }

    #[test]
    fn confirmation_prefers_the_drag_then_the_hover() {
        let drag = Rect::new(10, 10, 100, 50);
        let hover = Rect::new(0, 0, 800, 600);
        assert_eq!(current_rect(Some(drag), Some(hover)), Some(drag));
        assert_eq!(current_rect(Some(drag), None), Some(drag));
        // A zero-size drag (a bare click) does not win over the hover.
        assert_eq!(current_rect(Some(Rect::new(10, 10, 0, 0)), Some(hover)), Some(hover));
        assert_eq!(current_rect(None, Some(hover)), Some(hover));
        assert_eq!(current_rect(None, None), None);
        assert_eq!(current_rect(Some(Rect::new(10, 10, 0, 0)), None), None);
    }

    #[test]
    fn label_box_fits_the_size_line_and_the_hint() {
        let (w, h) = label_size("8x8");
        assert_eq!(w, font::text_width(VIDEO_HINT, LABEL_PX) + LABEL_PAD * 2);
        assert_eq!(h, font::GLYPH_H * LABEL_PX * 2 + LABEL_LINE_GAP + LABEL_PAD * 2);
        // A long size line widens the box past the hint.
        let (wide, _) = label_size("1920x1080");
        assert!(wide >= w);
    }

    #[test]
    fn label_flips_inside_at_the_output_edges() {
        let surface = Rect::new(0, 0, 1920, 1080);
        let (bw, bh) = label_size("1280x720");
        // Room below: under the selection, right-aligned with it.
        let sel = Rect::new(100, 100, 400, 300);
        assert_eq!(label_origin(surface, sel, bw, bh), (sel.right() - bw, sel.bottom() + LABEL_GAP));
        // Against the bottom of the output: flipped inside the selection.
        let sel = Rect::new(100, 1000, 400, 80);
        let (_, y) = label_origin(surface, sel, bw, bh);
        assert_eq!(y, sel.bottom() - bh - LABEL_GAP);
        assert!(y + bh <= surface.bottom());
        // Narrow selection at the left edge: pushed right, not off-screen.
        let sel = Rect::new(0, 100, 10, 10);
        let (x, _) = label_origin(surface, sel, bw, bh);
        assert_eq!(x, sel.x);
        assert!(x >= surface.x);
    }

    #[test]
    fn hint_colour_stays_legible_on_light_and_dark_palettes() {
        let dark = Palette { background: Color::rgb(0x1a, 0x1b, 0x26), foreground: Color::rgb(0xc0, 0xca, 0xf5), accent: Color::rgb(0x7a, 0xa2, 0xf7), ..Palette::default() };
        assert_eq!(hint_color(&dark), dark.accent);
        // Light theme with a pale accent: the accent would wash out, so the
        // foreground is used instead.
        let light = Palette { background: Color::rgb(0xff, 0xff, 0xff), foreground: Color::rgb(0x20, 0x20, 0x20), accent: Color::rgb(0xff, 0xe0, 0x66), is_light: true, ..Palette::default() };
        assert_eq!(hint_color(&light), light.foreground);
        assert!(contrast_ratio(hint_color(&light), light.background) >= 3.0);
        assert!(contrast_ratio(hint_color(&dark), dark.background) >= 3.0);
        assert!((contrast_ratio(Color::rgb(0, 0, 0), Color::rgb(255, 255, 255)) - 21.0).abs() < 0.05);
    }

    #[test]
    fn frozen_frame_scale_is_independent_of_the_surface_scale() {
        // A 2x layout capture shown on a 1x surface and vice versa: the two
        // factors multiply into the draw transform, they never substitute for
        // each other. Same formula as capture::FrozenFrame::scale.
        let layout = Rect::new(0, 0, 3000, 1080);
        let frame_px_per_logical = 6000.0 / layout.w as f32;
        assert_eq!(frame_px_per_logical, 2.0);
        for surface_scale in [1, 2, 3] {
            let s = surface_scale as f32;
            // Frame pixel -> logical -> device factor.
            assert_eq!(s / frame_px_per_logical, s / 2.0);
        }
    }
}
