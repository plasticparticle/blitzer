//! The drawing area: renders the cached preview, the crop/selection overlays
//! and the in-progress shape; owns the pointer gestures and the tool state
//! machine.

use crate::state::{core_color, handles, EditorState, Handle, Press, Tool};
use crate::templates::Geometry;
use crate::window::Ui;
use blitzer_annotate::{Color, LensShape, RectF, Shape};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use gtk4 as gtk;
use std::rc::Rc;

pub const MIN_ZOOM: f64 = 0.1;
pub const MAX_ZOOM: f64 = 8.0;

/// An active pointer drag.
struct Drag {
    /// `Tool::Select` means "move the selected layer", whatever tool is active.
    tool: Tool,
    start: [f32; 2],
    last: [f32; 2],
    points: Vec<[f32; 2]>,
    /// Select tool: whether an undo snapshot was taken for this move.
    began: bool,
    /// Resizing instead of moving: the handle and the shape as it was.
    resize: Option<(Handle, Shape)>,
}

/// Per-canvas transient state (not part of the document).
#[derive(Default)]
pub struct View {
    drag: Option<Drag>,
    /// Shape being drawn, painted as a cheap cairo approximation.
    preview: Option<Shape>,
    /// Crop rectangle being dragged.
    crop_preview: Option<RectF>,
    /// Cairo copy of the preview pixmap, keyed by `EditorState::generation`.
    surface: Option<(u64, cairo::ImageSurface)>,
}

impl Default for Drag {
    fn default() -> Self {
        Drag { tool: Tool::Select, start: [0.0; 2], last: [0.0; 2], points: Vec::new(), began: false, resize: None }
    }
}

/// Offset and scale mapping source pixels to widget pixels for a widget of
/// `w × h`: the image is centred when smaller than the viewport.
pub fn transform(st: &EditorState, w: i32, h: i32) -> (f64, f64, f64) {
    let zoom = st.zoom;
    let iw = st.doc.source.width as f64 * zoom;
    let ih = st.doc.source.height as f64 * zoom;
    let ox = ((w as f64 - iw) / 2.0).max(0.0).floor();
    let oy = ((h as f64 - ih) / 2.0).max(0.0).floor();
    (ox, oy, zoom)
}

/// Widget coordinates → source coordinates.
fn to_source(ui: &Ui, wx: f64, wy: f64) -> (f32, f32) {
    let st = ui.state.borrow();
    let (ox, oy, zoom) = transform(&st, ui.area.width(), ui.area.height());
    (((wx - ox) / zoom) as f32, ((wy - oy) / zoom) as f32)
}

/// Sets the zoom, resizes the scrollable content and redraws.
pub fn set_zoom(ui: &Ui, zoom: f64) {
    let (w, h) = {
        let mut st = ui.state.borrow_mut();
        st.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        st.fit_pending = false;
        ((st.doc.source.width as f64 * st.zoom).ceil() as i32, (st.doc.source.height as f64 * st.zoom).ceil() as i32)
    };
    ui.area.set_content_width(w);
    ui.area.set_content_height(h);
    ui.area.queue_draw();
}

pub fn zoom_by(ui: &Ui, factor: f64) {
    let z = ui.state.borrow().zoom * factor;
    set_zoom(ui, z);
}

/// Zoom so the whole image is visible in the scrolled viewport (never
/// upscaled).
pub fn fit(ui: &Ui) {
    let (viewport_w, viewport_h) = (ui.scroller.width().max(1), ui.scroller.height().max(1));
    let z = {
        let st = ui.state.borrow();
        let (iw, ih) = (st.doc.source.width.max(1) as f64, st.doc.source.height.max(1) as f64);
        (viewport_w as f64 / iw).min(viewport_h as f64 / ih).min(1.0)
    };
    set_zoom(ui, z);
}

/// Wires the draw function and the gestures. Called once from the window.
pub fn install(ui: &Rc<Ui>) {
    let area = ui.area.clone();
    area.set_focusable(true);

    // First layout: fit to the viewport (deferred so we never resize inside
    // size-allocate).
    let weak = Rc::downgrade(ui);
    area.connect_resize(move |_, w, h| {
        let Some(ui) = weak.upgrade() else { return };
        if w <= 1 || h <= 1 || !ui.state.borrow().fit_pending {
            return;
        }
        ui.state.borrow_mut().fit_pending = false;
        let weak = Rc::downgrade(&ui);
        glib::idle_add_local_once(move || {
            if let Some(ui) = weak.upgrade() {
                fit(&ui);
            }
        });
    });

    let weak = Rc::downgrade(ui);
    area.set_draw_func(move |_, cr, w, h| {
        if let Some(ui) = weak.upgrade() {
            draw(&ui, cr, w, h);
        }
    });

    // Resize cursor over the selection's handles.
    let motion = gtk::EventControllerMotion::new();
    let weak = Rc::downgrade(ui);
    motion.connect_motion(move |_, wx, wy| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.view.borrow().drag.is_some() {
            return;
        }
        let (x, y) = to_source(&ui, wx, wy);
        let cursor = match ui.state.borrow().handle_at(x, y) {
            Some(Handle::Corner(0 | 3)) => Some("nwse-resize"),
            Some(Handle::Corner(_)) => Some("nesw-resize"),
            Some(Handle::End(_)) => Some("move"),
            None => None,
        };
        ui.area.set_cursor_from_name(cursor);
    });
    area.add_controller(motion);

    let drag = gtk::GestureDrag::new();
    drag.set_button(gdk::BUTTON_PRIMARY);
    let weak = Rc::downgrade(ui);
    drag.connect_drag_begin(move |_, x, y| {
        if let Some(ui) = weak.upgrade() {
            ui.area.grab_focus();
            on_drag_begin(&ui, x, y);
        }
    });
    let weak = Rc::downgrade(ui);
    drag.connect_drag_update(move |g, dx, dy| {
        if let (Some(ui), Some((sx, sy))) = (weak.upgrade(), g.start_point()) {
            on_drag_update(&ui, sx + dx, sy + dy);
        }
    });
    let weak = Rc::downgrade(ui);
    drag.connect_drag_end(move |g, dx, dy| {
        if let (Some(ui), Some((sx, sy))) = (weak.upgrade(), g.start_point()) {
            on_drag_end(&ui, sx + dx, sy + dy);
        }
    });
    area.add_controller(drag);

    // Clicks act on release: a press may still become a drag (moving a text
    // or step), and GTK only reports the release when the pointer stayed put.
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    let weak = Rc::downgrade(ui);
    click.connect_released(move |_, n, x, y| {
        if let Some(ui) = weak.upgrade() {
            on_click(&ui, n, x, y);
        }
    });
    area.add_controller(click);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let weak = Rc::downgrade(ui);
    scroll.connect_scroll(move |c, _dx, dy| {
        let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
        if !c.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        zoom_by(&ui, if dy < 0.0 { 1.1 } else { 1.0 / 1.1 });
        glib::Propagation::Stop
    });
    area.add_controller(scroll);
}

// ----- gestures ----------------------------------------------------------

fn on_drag_begin(ui: &Ui, wx: f64, wy: f64) {
    let (x, y) = to_source(ui, wx, wy);
    {
        let mut st = ui.state.borrow_mut();
        let mut view = ui.view.borrow_mut();
        let tool = st.tool;
        view.drag = match st.press(x, y) {
            Press::Resize(id, handle) => {
                let orig = st.doc.get(&id).map(|l| l.shape.clone());
                orig.map(|shape| Drag { tool: Tool::Select, start: [x, y], last: [x, y], resize: Some((handle, shape)), ..Default::default() })
            }
            Press::Move(_) => Some(Drag { tool: Tool::Select, start: [x, y], last: [x, y], ..Default::default() }),
            Press::Draw if !tool.is_click() => Some(Drag { tool, start: [x, y], last: [x, y], points: vec![[x, y]], ..Default::default() }),
            Press::Draw | Press::Nothing => None,
        };
    }
    ui.refresh();
}

fn on_drag_update(ui: &Ui, wx: f64, wy: f64) {
    let (x, y) = to_source(ui, wx, wy);
    {
        let mut st = ui.state.borrow_mut();
        let mut view = ui.view.borrow_mut();
        let view: &mut View = &mut view;
        let Some(drag) = view.drag.as_mut() else { return };
        let (tool, start) = (drag.tool, drag.start);
        match tool {
            Tool::Select => {
                if !drag.began {
                    st.begin_change();
                    drag.began = true;
                }
                match &drag.resize {
                    Some((handle, orig)) => st.resize_selected(orig, *handle, [x, y]),
                    None => st.translate_selected(x - drag.last[0], y - drag.last[1]),
                }
                drag.last = [x, y];
            }
            Tool::Crop => {
                let (sw, sh) = (st.doc.source.width, st.doc.source.height);
                view.crop_preview = Some(clamp_rect(RectF::from_corners(start[0], start[1], x, y), sw, sh));
            }
            t if t.is_rect_drag() => view.preview = st.place(t, Geometry::Rect(RectF::from_corners(start[0], start[1], x, y))).map(|l| l.shape),
            t if t.is_line_drag() => view.preview = st.place(t, Geometry::Line(start, [x, y])).map(|l| l.shape),
            t if t.is_path_drag() => {
                if dist(drag.last, [x, y]) >= 2.0 {
                    drag.points.push([x, y]);
                    drag.last = [x, y];
                }
                view.preview = st.place(t, Geometry::Points(drag.points.clone())).map(|l| l.shape);
            }
            _ => {}
        }
    }
    ui.area.queue_draw();
}

fn on_drag_end(ui: &Ui, wx: f64, wy: f64) {
    let (x, y) = to_source(ui, wx, wy);
    {
        let mut st = ui.state.borrow_mut();
        let mut view = ui.view.borrow_mut();
        let Some(drag) = view.drag.take() else { return };
        view.preview = None;
        view.crop_preview = None;
        let start = drag.start;
        match drag.tool {
            Tool::Select => {}
            Tool::Crop => {
                let r = RectF::from_corners(start[0], start[1], x, y);
                if r.w < 3.0 && r.h < 3.0 {
                    if st.doc.canvas.crop.is_some() {
                        st.set_crop(None);
                    }
                } else {
                    let r = clamp_rect(r, st.doc.source.width, st.doc.source.height);
                    if r.w >= 1.0 && r.h >= 1.0 {
                        st.set_crop(Some(r));
                    }
                }
            }
            t if t.is_rect_drag() => {
                let r = RectF::from_corners(start[0], start[1], x, y);
                if r.w >= 1.0 && r.h >= 1.0 {
                    if let Some(layer) = st.place(t, Geometry::Rect(r)) {
                        st.push_layer(layer);
                    }
                }
            }
            t if t.is_line_drag() => {
                if dist(start, [x, y]) >= 1.0 {
                    if let Some(layer) = st.place(t, Geometry::Line(start, [x, y])) {
                        st.push_layer(layer);
                    }
                }
            }
            t if t.is_path_drag() => {
                let mut points = drag.points;
                if dist(drag.last, [x, y]) >= 2.0 {
                    points.push([x, y]);
                }
                if points.len() >= 2 {
                    if let Some(layer) = st.place(t, Geometry::Points(points)) {
                        st.push_layer(layer);
                    }
                }
            }
            _ => {}
        }
    }
    ui.refresh();
}

/// A click that did not turn into a drag. `n` counts clicks in a row.
fn on_click(ui: &Rc<Ui>, n: i32, wx: f64, wy: f64) {
    let (x, y) = to_source(ui, wx, wy);
    let (tool, text_hit) = {
        let st = ui.state.borrow();
        (st.tool, st.text_at(x, y))
    };
    match (tool, n) {
        // Clicking text with the Text tool edits it; anywhere else places new text.
        (Tool::Text, 1) => open_text_popover(ui, wx, wy, [x, y], text_hit),
        (Tool::Select, 2) if text_hit.is_some() => open_text_popover(ui, wx, wy, [x, y], text_hit),
        (Tool::Step, 1) => {
            {
                let mut st = ui.state.borrow_mut();
                // A click on an existing step only selected it (see `EditorState::press`).
                let on_step = st.hit_where(x, y, |s| matches!(s, Shape::Step { .. })).is_some();
                if !on_step {
                    if let Some(layer) = st.place(Tool::Step, Geometry::At([x, y])) {
                        st.push_layer(layer);
                    }
                }
            }
            ui.refresh();
        }
        _ => {}
    }
}

/// A popover with a text view at the click: places new text at `at`, or
/// edits the text layer `editing` (emptying it deletes the layer).
/// Ctrl+Enter confirms.
fn open_text_popover(ui: &Rc<Ui>, wx: f64, wy: f64, at: [f32; 2], editing: Option<String>) {
    if ui.popover_open.get() {
        return;
    }
    let existing = editing.as_ref().and_then(|id| match ui.state.borrow().doc.get(id).map(|l| &l.shape) {
        Some(Shape::Text { text, .. }) => Some(text.clone()),
        _ => None,
    });
    let pop = gtk::Popover::new();
    pop.set_parent(&ui.area);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(wx as i32, wy as i32, 1, 1)));

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let text = gtk::TextView::new();
    text.set_wrap_mode(gtk::WrapMode::WordChar);
    text.set_size_request(260, 80);
    text.add_css_class("blitzer-text-entry");
    if let Some(t) = &existing {
        text.buffer().set_text(t);
    }
    let ok = gtk::Button::with_label(if editing.is_some() { "Update" } else { "OK" });
    ok.add_css_class("suggested-action");
    ok.set_halign(gtk::Align::End);
    vbox.append(&text);
    vbox.append(&ok);
    pop.set_child(Some(&vbox));

    ui.popover_open.set(true);

    let weak = Rc::downgrade(ui);
    let pop2 = pop.clone();
    let text2 = text.clone();
    ok.connect_clicked(move |_| {
        if let Some(ui) = weak.upgrade() {
            let buf = text2.buffer();
            let (start, end) = buf.bounds();
            let s = buf.text(&start, &end, false).trim_end().to_string();
            let mut st = ui.state.borrow_mut();
            match &editing {
                Some(id) => st.set_text(id, s),
                None if !s.trim().is_empty() => {
                    if let Some(mut layer) = st.place(Tool::Text, Geometry::At(at)) {
                        if let Shape::Text { text, .. } = &mut layer.shape {
                            *text = s;
                        }
                        st.push_layer(layer);
                    }
                }
                None => {}
            }
        }
        pop2.popdown();
    });

    let confirm = gtk::EventControllerKey::new();
    let ok2 = ok.clone();
    confirm.connect_key_pressed(move |_, key, _, mods| {
        if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && mods.contains(gdk::ModifierType::CONTROL_MASK) {
            ok2.emit_clicked();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    text.add_controller(confirm);

    let weak = Rc::downgrade(ui);
    pop.connect_closed(move |p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
        if let Some(ui) = weak.upgrade() {
            ui.popover_open.set(false);
            ui.area.grab_focus();
            ui.refresh();
        }
    });

    pop.popup();
    text.grab_focus();
}

// ----- drawing -----------------------------------------------------------

fn draw(ui: &Ui, cr: &cairo::Context, w: i32, h: i32) {
    let mut st = ui.state.borrow_mut();
    let mut view = ui.view.borrow_mut();
    let (ox, oy, zoom) = transform(&st, w, h);

    let generation = st.generation;
    if view.surface.as_ref().map(|(g, _)| *g != generation).unwrap_or(true) {
        if let Some(surface) = to_surface(st.preview()) {
            // The smoke test waits for this line: a window can map with a
            // canvas that never paints (see `window::build`).
            if view.surface.is_none() && std::env::var_os("BLITZER_EDITOR_TRACE").is_some() {
                eprintln!("blitzer-editor: canvas painted {}x{} at zoom {zoom:.2}", surface.width(), surface.height());
            }
            view.surface = Some((generation, surface));
        }
    }
    if let Some((_, surface)) = &view.surface {
        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(zoom, zoom);
        if cr.set_source_surface(surface, 0.0, 0.0).is_ok() {
            let _ = cr.paint();
        }
        let _ = cr.restore();
    }

    let tx = |x: f32| ox + x as f64 * zoom;
    let ty = |y: f32| oy + y as f64 * zoom;
    let accent = core_color(st.palette.accent);

    // Crop: dim everything outside, dashed outline.
    if let Some(crop) = view.crop_preview.or(st.doc.canvas.crop) {
        let _ = cr.save();
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.rectangle(0.0, 0.0, w as f64, h as f64);
        cr.rectangle(tx(crop.x), ty(crop.y), crop.w as f64 * zoom, crop.h as f64 * zoom);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
        let _ = cr.fill();
        let _ = cr.restore();
        cr.set_line_width(1.0);
        cr.set_dash(&[6.0, 4.0], 0.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
        cr.rectangle(tx(crop.x) + 0.5, ty(crop.y) + 0.5, crop.w as f64 * zoom, crop.h as f64 * zoom);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
    }

    // Selection: dashed accent rectangle, with a handle on every grip
    // (`state::handles`: corners of the frame, or a line's two ends).
    if let Some(b) = st.selected_bounds() {
        let (x0, y0) = (tx(b.x), ty(b.y));
        let (bw, bh) = (b.w as f64 * zoom, b.h as f64 * zoom);
        set_color(cr, accent, 1.0);
        cr.set_line_width(1.5);
        cr.set_dash(&[5.0, 3.0], 0.0);
        cr.rectangle(x0 - 2.0, y0 - 2.0, bw + 4.0, bh + 4.0);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        let grips = st.selected.as_ref().and_then(|id| st.doc.get(id)).map(|l| handles(&l.shape)).unwrap_or_default();
        for (hx, hy) in grips.iter().map(|(_, p)| (tx(p[0]), ty(p[1]))) {
            cr.rectangle(hx - 4.0, hy - 4.0, 8.0, 8.0);
            set_color(cr, accent, 1.0);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        }
    }

    if let Some(shape) = &view.preview {
        draw_preview(cr, shape, &tx, &ty, zoom);
    }
}

/// Cheap cairo approximation of a shape while it is being dragged.
fn draw_preview(cr: &cairo::Context, shape: &Shape, tx: &dyn Fn(f32) -> f64, ty: &dyn Fn(f32) -> f64, zoom: f64) {
    let _ = cr.save();
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    match shape {
        Shape::Rect { rect, stroke, .. } => {
            set_color(cr, stroke.color, 1.0);
            cr.set_line_width(stroke.width as f64 * zoom);
            cr.rectangle(tx(rect.x), ty(rect.y), rect.w as f64 * zoom, rect.h as f64 * zoom);
            let _ = cr.stroke();
        }
        Shape::Ellipse { rect, stroke, .. } => {
            set_color(cr, stroke.color, 1.0);
            cr.set_line_width(stroke.width as f64 * zoom);
            ellipse_path(cr, tx(rect.x), ty(rect.y), rect.w as f64 * zoom, rect.h as f64 * zoom);
            let _ = cr.stroke();
        }
        Shape::Line { from, to, stroke } => {
            set_color(cr, stroke.color, 1.0);
            cr.set_line_width(stroke.width as f64 * zoom);
            cr.move_to(tx(from[0]), ty(from[1]));
            cr.line_to(tx(to[0]), ty(to[1]));
            let _ = cr.stroke();
        }
        Shape::Arrow { from, to, stroke, .. } => {
            set_color(cr, stroke.color, 1.0);
            let lw = stroke.width as f64 * zoom;
            cr.set_line_width(lw);
            let (x0, y0, x1, y1) = (tx(from[0]), ty(from[1]), tx(to[0]), ty(to[1]));
            cr.move_to(x0, y0);
            cr.line_to(x1, y1);
            let _ = cr.stroke();
            // Head: two strokes back from the tip.
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len = (dx * dx + dy * dy).sqrt().max(0.001);
            let (ux, uy) = (dx / len, dy / len);
            let head = (lw * 3.5).clamp(8.0, len.max(8.0));
            let (px, py) = (-uy * lw * 2.2, ux * lw * 2.2);
            cr.move_to(x1 - ux * head + px, y1 - uy * head + py);
            cr.line_to(x1, y1);
            cr.line_to(x1 - ux * head - px, y1 - uy * head - py);
            let _ = cr.stroke();
        }
        Shape::Freehand { points, stroke } => {
            set_color(cr, stroke.color, 1.0);
            cr.set_line_width(stroke.width as f64 * zoom);
            polyline(cr, points, tx, ty);
            let _ = cr.stroke();
        }
        Shape::Highlighter { points, color, width } => {
            set_color(cr, *color, 1.0);
            cr.set_line_width(*width as f64 * zoom);
            polyline(cr, points, tx, ty);
            let _ = cr.stroke();
        }
        Shape::Blur { rect, .. } | Shape::Pixelate { rect, .. } | Shape::FillRemove { rect, .. } | Shape::Spotlight { rect, .. } => {
            cr.rectangle(tx(rect.x), ty(rect.y), rect.w as f64 * zoom, rect.h as f64 * zoom);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.15);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.0);
            cr.set_dash(&[4.0, 3.0], 0.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
            let _ = cr.stroke();
        }
        Shape::Magnify { rect, lens, border, .. } => {
            let (x, y, w, h) = (tx(rect.x), ty(rect.y), rect.w as f64 * zoom, rect.h as f64 * zoom);
            match lens {
                LensShape::Square => cr.rectangle(x, y, w, h),
                LensShape::Circle => ellipse_path(cr, x, y, w, h),
            }
            set_color(cr, border.color, 1.0);
            cr.set_line_width((border.width as f64 * zoom).max(1.0));
            let _ = cr.stroke();
        }
        Shape::Text { .. } | Shape::Callout { .. } | Shape::Step { .. } | Shape::Image { .. } => {}
    }
    let _ = cr.restore();
}

fn polyline(cr: &cairo::Context, points: &[[f32; 2]], tx: &dyn Fn(f32) -> f64, ty: &dyn Fn(f32) -> f64) {
    let mut iter = points.iter();
    if let Some(p) = iter.next() {
        cr.move_to(tx(p[0]), ty(p[1]));
        if points.len() == 1 {
            cr.line_to(tx(p[0]) + 0.1, ty(p[1]));
        }
    }
    for p in iter {
        cr.line_to(tx(p[0]), ty(p[1]));
    }
}

fn ellipse_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let _ = cr.save();
    cr.translate(x + w / 2.0, y + h / 2.0);
    cr.scale(w / 2.0, h / 2.0);
    cr.new_sub_path();
    cr.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
    let _ = cr.restore();
}

fn set_color(cr: &cairo::Context, c: Color, alpha_mul: f64) {
    cr.set_source_rgba(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0, c.a as f64 / 255.0 * alpha_mul);
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn clamp_rect(r: RectF, w: u32, h: u32) -> RectF {
    RectF::from_corners(r.x.max(0.0), r.y.max(0.0), r.right().min(w as f32), r.bottom().min(h as f32))
}

/// tiny-skia premultiplied RGBA8 → cairo ARGB32 (premultiplied, native
/// endian; BGRA bytes on little-endian).
fn to_surface(pm: &tiny_skia::Pixmap) -> Option<cairo::ImageSurface> {
    let (w, h) = (pm.width(), pm.height());
    if w == 0 || h == 0 {
        return None;
    }
    let stride = w as usize * 4;
    let mut data = vec![0u8; stride * h as usize];
    for (dst, src) in data.as_chunks_mut::<4>().0.iter_mut().zip(pm.data().as_chunks::<4>().0) {
        if cfg!(target_endian = "little") {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        } else {
            dst[0] = src[3];
            dst[1] = src[0];
            dst[2] = src[1];
            dst[3] = src[2];
        }
    }
    cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, w as i32, h as i32, stride as i32).ok()
}
