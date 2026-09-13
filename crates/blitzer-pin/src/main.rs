//! blitzer-pin: pin an image to the screen as an always-on-top floating
//! preview (wlr-layer-shell, Layer::Top, sctk + tiny-skia into wl_shm).
//!
//! ```text
//! blitzer-pin FILE.png [--at X,Y] [--scale F] [--opacity F]
//! ```
//!
//! Left-drag moves, scroll zooms, Escape or middle-click closes, `c` copies
//! the file to the clipboard, `o` opens it in blitzer-editor, `t` toggles
//! opacity between 1.0 and 0.5. One process per pin.

use anyhow::{anyhow, bail, Context, Result};
use blitzer_core::theme::Palette;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm,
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
use std::path::PathBuf;
use std::process::ExitCode;
use tiny_skia::{FilterQuality, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke, Transform};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    Connection, QueueHandle,
};

const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;
const ZOOM_STEP: f32 = 1.1;
const MIN_SCALE: f32 = 0.1;
const MAX_SCALE: f32 = 8.0;
const DEFAULT_POS: (i32, i32) = (40, 40);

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
    shm: Shm,
    pool: SlotPool,

    layer: LayerSurface,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,

    file: PathBuf,
    image: Pixmap,
    palette: Palette,
    /// Position of the pin's top-left corner on the output (layer margins).
    pos: (i32, i32),
    scale: f32,
    opacity: f32,
    /// Initial 80 %-of-output clamp has been applied.
    clamped: bool,

    /// Surface size from the last configure.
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
    fn desired_size(&self) -> (u32, u32) {
        let w = (self.image.width() as f32 * self.scale).round().max(1.0) as u32;
        let h = (self.image.height() as f32 * self.scale).round().max(1.0) as u32;
        (w, h)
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
        let (width, height) = (self.width, self.height);
        if width == 0 || height == 0 {
            return;
        }
        let stride = width as i32 * 4;
        let (buffer, canvas) = match self.pool.create_buffer(width as i32, height as i32, stride, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("blitzer-pin: create buffer: {e}");
                return;
            }
        };

        {
            let mut pm = PixmapMut::from_bytes(canvas, width, height).expect("canvas size matches");
            pm.fill(tiny_skia::Color::TRANSPARENT);

            // Fit the image into the surface (normally exactly image × scale).
            let sx = width as f32 / self.image.width() as f32;
            let sy = height as f32 / self.image.height() as f32;
            let quality = if (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3 { FilterQuality::Nearest } else { FilterQuality::Bilinear };
            let paint = PixmapPaint { opacity: self.opacity, quality, ..PixmapPaint::default() };
            pm.draw_pixmap(0, 0, self.image.as_ref(), &paint, Transform::from_scale(sx, sy), None);

            // 1px accent border just inside the surface edge.
            if let Some(r) = tiny_skia::Rect::from_xywh(0.5, 0.5, width as f32 - 1.0, height as f32 - 1.0) {
                let a = self.palette.accent;
                let mut border = Paint::default();
                border.set_color_rgba8(a.r, a.g, a.b, (a.a as f32 * self.opacity.max(0.5)) as u8);
                border.anti_alias = false;
                pm.stroke_path(&PathBuilder::from_rect(r), &border, &Stroke { width: 1.0, ..Stroke::default() }, Transform::identity(), None);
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
                let r = std::process::Command::new("blitzer-editor")
                    .arg(&self.file)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                match r {
                    // Detached: the child outlives us; nobody waits for it.
                    Ok(child) => drop(child),
                    Err(e) => eprintln!("blitzer-pin: blitzer-editor: {e}"),
                }
            }
            Keysym::t | Keysym::T => {
                self.opacity = if self.opacity < 0.99 { 1.0 } else { 0.5 };
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// sctk handlers
// ---------------------------------------------------------------------------

impl CompositorHandler for Pin {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        if self.needs_redraw {
            self.draw(qh);
        }
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, output: &wl_output::WlOutput) {
        self.clamp_to_output(output);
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
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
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
    let init_w = (image.width() as f32 * scale).round().max(1.0) as u32;
    let init_h = (image.height() as f32 * scale).round().max(1.0) as u32;
    layer.set_size(init_w, init_h);
    layer.commit();

    let pool = SlotPool::new((init_w * init_h * 4).max(64 * 64 * 4) as usize, &shm).context("create shm pool")?;

    let mut app = Pin {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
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
