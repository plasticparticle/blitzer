//! The drawing area: renders the cached preview, the crop/selection overlays
//! and the in-progress shape; owns the pointer gestures and the tool state
//! machine.

use crate::state::{core_color, handles, EditorState, Handle, Press, Tool};
use crate::templates::Geometry;
use crate::window::Ui;
use blitzer_annotate::{BubbleStyle, Color, Layer, LensShape, RectF, RenderOptions, Shape};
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
    /// Layer being drawn. Painted with the real renderer, so it looks while
    /// dragging as it will once placed.
    preview: Option<Layer>,
    /// Crop rectangle being dragged.
    crop_preview: Option<RectF>,
    /// Copy text: the area being dragged, or being read.
    pub ocr_preview: Option<RectF>,
    /// Copy text: the words found last time, in source coordinates.
    pub ocr_words: Vec<RectF>,
    /// Copy text: tesseract is running.
    pub ocr_busy: bool,
    /// Cairo copy of the preview pixmap, keyed by `EditorState::generation`.
    surface: Option<(u64, cairo::ImageSurface)>,
    /// Typing was under way when the current press began.
    pressed_while_typing: bool,
    /// Caret blink phase.
    caret_on: bool,
    /// A blink timer is running.
    blinking: bool,
    /// Input method for typing on the canvas (dead keys, compose, IME).
    im: Option<gtk::IMMulticontext>,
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
            Some(Handle::End(_) | Handle::Tail) => Some("move"),
            None => None,
        };
        ui.area.set_cursor_from_name(cursor);
    });
    area.add_controller(motion);

    // Typing into a text or bubble layer. Keys only go to the input method
    // while typing, so tool letters keep working otherwise.
    let im = gtk::IMMulticontext::new();
    im.set_client_widget(Some(&area));
    let weak = Rc::downgrade(ui);
    im.connect_commit(move |_, s| {
        if let Some(ui) = weak.upgrade() {
            ui.state.borrow_mut().text_insert(s);
            typed(&ui);
        }
    });
    ui.view.borrow_mut().im = Some(im.clone());
    let keys = gtk::EventControllerKey::new();
    let weak = Rc::downgrade(ui);
    let im2 = im.clone();
    keys.connect_key_pressed(move |c, key, _, mods| {
        let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
        if ui.state.borrow().editing.is_none() {
            return glib::Propagation::Proceed;
        }
        on_typing_key(&ui, &im2, c, key, mods)
    });
    let weak = Rc::downgrade(ui);
    let im2 = im.clone();
    keys.connect_key_released(move |c, _, _, _| {
        if let (Some(ui), Some(ev)) = (weak.upgrade(), c.current_event()) {
            if ui.state.borrow().editing.is_some() {
                im2.filter_keypress(&ev);
            }
        }
    });
    area.add_controller(keys);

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
    drag.connect_drag_end(move |g: &gtk::GestureDrag, dx, dy| {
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
        // A press outside the layer being typed into finishes typing.
        let mut st = ui.state.borrow_mut();
        let typing = st.editing.as_ref().map(|e| e.id.clone());
        ui.view.borrow_mut().pressed_while_typing = typing.is_some();
        if let Some(id) = typing {
            let inside = st.doc.get(&id).map(|l| l.bounds().inflate(6.0).contains(x, y)).unwrap_or(false);
            if !inside {
                st.end_text_edit();
            }
        }
    }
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
            Tool::Ocr => {
                let (sw, sh) = (st.doc.source.width, st.doc.source.height);
                view.ocr_preview = Some(clamp_rect(RectF::from_corners(start[0], start[1], x, y), sw, sh));
            }
            Tool::Crop => {
                let (sw, sh) = (st.doc.source.width, st.doc.source.height);
                view.crop_preview = Some(clamp_rect(RectF::from_corners(start[0], start[1], x, y), sw, sh));
            }
            t if t.is_rect_drag() => view.preview = st.place(t, Geometry::Rect(RectF::from_corners(start[0], start[1], x, y))),
            t if t.is_line_drag() || t == Tool::Bubble => view.preview = st.place(t, Geometry::Line(start, [x, y])),
            t if t.is_path_drag() => {
                if dist(drag.last, [x, y]) >= 2.0 {
                    drag.points.push([x, y]);
                    drag.last = [x, y];
                }
                view.preview = st.place(t, Geometry::Points(drag.points.clone()));
            }
            _ => {}
        }
    }
    ui.area.queue_draw();
}

fn on_drag_end(ui: &Rc<Ui>, wx: f64, wy: f64) {
    let (x, y) = to_source(ui, wx, wy);
    let mut typing = false;
    // Copy text: `Some(area)`, `Some(None)` for the whole image.
    let mut read_text: Option<Option<RectF>> = None;
    {
        let mut st = ui.state.borrow_mut();
        let mut view = ui.view.borrow_mut();
        let Some(drag) = view.drag.take() else { return };
        view.preview = None;
        view.crop_preview = None;
        let start = drag.start;
        match drag.tool {
            Tool::Select => {}
            Tool::Ocr => {
                let r = RectF::from_corners(start[0], start[1], x, y);
                // A click reads everything; the preview then marks the whole image.
                read_text = Some(if r.w < 3.0 && r.h < 3.0 { None } else { Some(clamp_rect(r, st.doc.source.width, st.doc.source.height)) });
                view.ocr_preview = read_text.flatten();
            }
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
            // A short drag is a click: `on_click` places the bubble then.
            Tool::Bubble if dist(start, [x, y]) >= 8.0 => {
                if let Some(layer) = st.place(Tool::Bubble, Geometry::Line(start, [x, y])) {
                    st.begin_new_text(layer);
                    typing = true;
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
    if typing {
        start_typing(ui);
    }
    if let Some(area) = read_text {
        crate::ocr_tool::run(ui, area);
    }
    ui.refresh();
}

/// A click that did not turn into a drag. `n` counts clicks in a row.
fn on_click(ui: &Rc<Ui>, n: i32, wx: f64, wy: f64) {
    let (x, y) = to_source(ui, wx, wy);
    let was_typing = std::mem::take(&mut ui.view.borrow_mut().pressed_while_typing);
    {
        let mut st = ui.state.borrow_mut();
        // A click inside the text being typed moves the caret.
        if let Some(caret) = st.editing.as_ref().and(st.caret_at(x, y)) {
            if let Some(e) = st.editing.as_mut() {
                e.caret = caret;
            }
            drop(st);
            typed(ui);
            return;
        }
    }
    let (tool, text_hit) = {
        let st = ui.state.borrow();
        (st.tool, st.text_at(x, y))
    };
    let typing = match (tool, n, text_hit) {
        // Clicking text (or a bubble) types into it.
        (Tool::Text | Tool::Bubble, 1, Some(id)) | (Tool::Select, 2, Some(id)) => {
            let mut st = ui.state.borrow_mut();
            st.begin_text_edit(&id, None);
            let caret = st.caret_at(x, y);
            if let (Some(c), Some(e)) = (caret, st.editing.as_mut()) {
                e.caret = c;
            }
            true
        }
        // A click that only finished typing places nothing new.
        (Tool::Text | Tool::Bubble, 1, None) if !was_typing => {
            let mut st = ui.state.borrow_mut();
            match st.place(tool, Geometry::At([x, y])) {
                Some(layer) => {
                    st.begin_new_text(layer);
                    true
                }
                None => false,
            }
        }
        (Tool::Step, 1, _) => {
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
            false
        }
        _ => false,
    };
    if typing {
        start_typing(ui);
    }
    ui.refresh();
}

/// Typing has begun (`EditorState::editing` is set): take the keyboard and
/// blink the caret until it ends.
fn start_typing(ui: &Rc<Ui>) {
    ui.area.grab_focus();
    let im = ui.view.borrow().im.clone();
    if let Some(im) = im {
        im.reset();
        im.focus_in();
    }
    typed(ui);
    if std::mem::replace(&mut ui.view.borrow_mut().blinking, true) {
        return;
    }
    let weak = Rc::downgrade(ui);
    glib::timeout_add_local(std::time::Duration::from_millis(530), move || {
        let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
        let typing = ui.state.borrow().editing.is_some();
        let mut view = ui.view.borrow_mut();
        if !typing {
            view.blinking = false;
            view.caret_on = false;
            drop(view);
            if let Some(im) = ui.view.borrow().im.clone() {
                im.focus_out();
            }
            ui.area.queue_draw();
            return glib::ControlFlow::Break;
        }
        view.caret_on = !view.caret_on;
        drop(view);
        ui.area.queue_draw();
        glib::ControlFlow::Continue
    });
}

/// After a keystroke: show the caret steadily and repaint.
fn typed(ui: &Ui) {
    ui.view.borrow_mut().caret_on = true;
    ui.area.queue_draw();
}

/// Keys while typing. Editing keys act on the text; Escape (or Ctrl+Enter)
/// finishes; other Ctrl shortcuts finish typing and then run as usual; the
/// rest goes through the input method.
fn on_typing_key(ui: &Ui, im: &gtk::IMMulticontext, c: &gtk::EventControllerKey, key: gdk::Key, mods: gdk::ModifierType) -> glib::Propagation {
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    if let Some(ev) = c.current_event() {
        if !ctrl && im.filter_keypress(&ev) {
            return glib::Propagation::Stop;
        }
    }
    let mut st = ui.state.borrow_mut();
    match key {
        gdk::Key::Escape => st.end_text_edit(),
        gdk::Key::Return | gdk::Key::KP_Enter if ctrl => st.end_text_edit(),
        gdk::Key::Return | gdk::Key::KP_Enter => st.text_insert("\n"),
        gdk::Key::BackSpace => st.text_backspace(),
        gdk::Key::Delete | gdk::Key::KP_Delete => st.text_delete(),
        gdk::Key::Left | gdk::Key::KP_Left => st.caret_move(-1, 0),
        gdk::Key::Right | gdk::Key::KP_Right => st.caret_move(1, 0),
        gdk::Key::Up | gdk::Key::KP_Up => st.caret_move(0, -1),
        gdk::Key::Down | gdk::Key::KP_Down => st.caret_move(0, 1),
        gdk::Key::Home | gdk::Key::KP_Home => st.caret_line_edge(false),
        gdk::Key::End | gdk::Key::KP_End => st.caret_line_edge(true),
        _ if ctrl => {
            st.end_text_edit();
            drop(st);
            ui.refresh();
            return glib::Propagation::Proceed;
        }
        _ => return glib::Propagation::Stop,
    }
    let done = st.editing.is_none();
    drop(st);
    typed(ui);
    if done {
        ui.refresh();
    }
    glib::Propagation::Stop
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
        // A soft shadow and a hairline set the image off the canvas: a dark
        // screenshot on a dark theme otherwise has no visible edge at all.
        let (iw, ih) = (surface.width() as f64 * zoom, surface.height() as f64 * zoom);
        let _ = cr.save();
        for i in 1..=12 {
            let d = i as f64;
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.035 * (13.0 - d) / 12.0);
            cr.rectangle(ox - d, oy - d + 3.0, iw + 2.0 * d, ih + 2.0 * d);
            let _ = cr.fill();
        }
        let fg = core_color(st.palette.foreground);
        set_color(cr, fg, 0.22);
        cr.set_line_width(1.0);
        cr.rectangle(ox - 0.5, oy - 0.5, iw + 1.0, ih + 1.0);
        let _ = cr.stroke();
        let _ = cr.restore();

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

    // Copy text: the words found, and the area being dragged or read.
    if st.tool == Tool::Ocr {
        set_color(cr, accent, 0.28);
        for r in &view.ocr_words {
            cr.rectangle(tx(r.x) - 1.0, ty(r.y) - 1.0, r.w as f64 * zoom + 2.0, r.h as f64 * zoom + 2.0);
        }
        let _ = cr.fill();
        let area = view.ocr_preview.or_else(|| view.ocr_busy.then(|| st.doc.canvas.crop.unwrap_or(RectF { x: 0.0, y: 0.0, w: st.doc.source.width as f32, h: st.doc.source.height as f32 })));
        if let Some(r) = area {
            set_color(cr, accent, if view.ocr_busy { 0.18 } else { 0.10 });
            cr.rectangle(tx(r.x), ty(r.y), r.w as f64 * zoom, r.h as f64 * zoom);
            let _ = cr.fill();
            set_color(cr, accent, 1.0);
            cr.set_line_width(1.5);
            cr.set_dash(&[5.0, 3.0], 0.0);
            cr.rectangle(tx(r.x) + 0.5, ty(r.y) + 0.5, r.w as f64 * zoom, r.h as f64 * zoom);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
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

    if let Some(layer) = &view.preview {
        match exact_preview(st.preview(), layer) {
            Some((surface, x, y)) => {
                let _ = cr.save();
                cr.translate(ox, oy);
                cr.scale(zoom, zoom);
                // Only this patch, so the rest of the image is not repainted.
                cr.rectangle(x as f64, y as f64, surface.width() as f64, surface.height() as f64);
                cr.clip();
                if cr.set_source_surface(&surface, x as f64, y as f64).is_ok() {
                    let _ = cr.paint();
                }
                let _ = cr.restore();
            }
            None => draw_preview(cr, &layer.shape, &tx, &ty, zoom),
        }
    }

    // Caret of the text being typed: a light bar with a dark rim, so it
    // shows on any fill.
    if let (true, Some((top, bottom))) = (view.caret_on, st.caret_bar()) {
        let (x, y0, y1) = (tx(top[0]).round() + 0.5, ty(top[1]), ty(bottom[1]));
        cr.set_line_cap(cairo::LineCap::Butt);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.8);
        cr.set_line_width(4.0);
        cr.move_to(x, y0);
        cr.line_to(x, y1);
        let _ = cr.stroke();
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        cr.set_line_width(2.0);
        cr.move_to(x, y0);
        cr.line_to(x, y1);
        let _ = cr.stroke();
    }
}

/// The in-progress layer rendered for real onto the patch of the image it
/// touches, with that patch's top-left corner in image pixels. Rendering on
/// the image itself is what makes blur, the magnifier and the highlighter
/// (which all read the pixels beneath) come out right.
///
/// `None` for the spotlight, which dims the whole image rather than a patch,
/// and for a layer entirely outside the image; those get the outline sketch.
fn exact_preview(base: &tiny_skia::Pixmap, layer: &Layer) -> Option<(cairo::ImageSurface, u32, u32)> {
    let (patch, x, y) = preview_patch(base, layer)?;
    to_surface(&patch).map(|surface| (surface, x, y))
}

fn preview_patch(base: &tiny_skia::Pixmap, layer: &Layer) -> Option<(tiny_skia::Pixmap, u32, u32)> {
    if matches!(layer.shape, Shape::Spotlight { .. }) {
        return None;
    }
    let outline = layer.outline.as_ref().map(|o| o.width.max(0.0)).unwrap_or(0.0);
    let shadow = layer.shadow.as_ref().map(|s| 3.0 * s.blur as f32 + s.offset[0].abs().max(s.offset[1].abs())).unwrap_or(0.0);
    let (x, y, w, h) = layer.bounds().inflate(outline + shadow + 4.0).clamp_to(base.width(), base.height())?;
    let mut patch = tiny_skia::Pixmap::new(w, h)?;
    patch.draw_pixmap(-(x as i32), -(y as i32), base.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
    let mut local = layer.clone();
    local.translate(-(x as f32), -(y as f32));
    blitzer_annotate::render::draw_layer(&mut patch, &local, &RenderOptions::default());
    Some((patch, x, y))
}

/// Outline sketch of a shape being dragged, for what [`exact_preview`] does
/// not cover.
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
        Shape::Callout { rect, tail, fill, style, .. } => {
            set_color(cr, *fill, 1.0);
            cr.set_line_width(2.0);
            let (x, y, w, h) = (tx(rect.x), ty(rect.y), rect.w as f64 * zoom, rect.h as f64 * zoom);
            match style {
                BubbleStyle::Speech | BubbleStyle::Box | BubbleStyle::Label => cr.rectangle(x, y, w, h),
                _ => ellipse_path(cr, x, y, w, h),
            }
            let _ = cr.stroke();
            cr.move_to(x + w / 2.0, y + h / 2.0);
            cr.line_to(tx(tail[0]), ty(tail[1]));
            let _ = cr.stroke();
        }
        Shape::Text { .. } | Shape::Step { .. } | Shape::Image { .. } => {}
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

#[cfg(test)]
mod tests {
    use super::*;
    use blitzer_annotate::{ArrowHead, Document, Shadow, Stroke};

    /// What the user drags is what they get: the preview patch shows the
    /// same pixels as the image rendered with the layer placed.
    #[test]
    fn the_drag_preview_is_the_final_rendering() {
        let mut base = tiny_skia::Pixmap::new(200, 120).unwrap();
        for (i, px) in base.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *px = [(i % 200) as u8, (i / 200 * 2) as u8, 90, 255];
        }
        let mut arrow = Layer::new(Shape::Arrow { from: [30.0, 90.0], to: [150.0, 30.0], stroke: Stroke::new(Color::rgb(255, 85, 85), 6.0), head: ArrowHead::Open, head_size: 1.5 });
        arrow.shadow = Some(Shadow { blur: 6, offset: [0.0, 4.0], color: Color::rgba(0, 0, 0, 0x99) });
        let lens = Layer::new(Shape::Magnify { rect: RectF::new(40.0, 20.0, 80.0, 60.0), lens: LensShape::Circle, zoom: 2.0, border: Stroke::new(Color::WHITE, 3.0) });
        // Partly outside the image: the patch is clipped, not skipped.
        let edge = Layer::new(Shape::Rect { rect: RectF::new(170.0, 90.0, 80.0, 80.0), stroke: Stroke::new(Color::WHITE, 4.0), fill: None, radius: 6.0 });
        for layer in [arrow, lens, edge] {
            let mut doc = Document::new("s.png", 200, 120);
            doc.push_layer(layer.clone());
            let full = blitzer_annotate::render(&doc, &base, &RenderOptions { no_canvas: true, ..Default::default() }).unwrap();
            let (patch, x, y) = preview_patch(&base, &layer).expect("a patch");
            // Identical but for anti-aliased edge pixels, which tiny-skia
            // rounds a few shades differently on a smaller pixmap.
            let (mut worst, mut differing) = (0u8, 0usize);
            for row in 0..patch.height() {
                let got = &patch.data()[(row * patch.width() * 4) as usize..((row + 1) * patch.width() * 4) as usize];
                let at = (((y + row) * 200 + x) * 4) as usize;
                for (a, b) in got.iter().zip(&full.data()[at..at + got.len()]) {
                    worst = worst.max(a.abs_diff(*b));
                    differing += usize::from(a != b);
                }
            }
            let kind = layer.shape.kind_name();
            assert!(worst <= 16, "{kind}: a channel is off by {worst}");
            assert!(differing * 200 < patch.data().len(), "{kind}: {differing} of {} bytes differ", patch.data().len());
        }
        let spot = Layer::new(Shape::Spotlight { rect: RectF::new(10.0, 10.0, 50.0, 50.0), dim: Color::rgba(0, 0, 0, 0x99), radius: 0.0 });
        assert!(preview_patch(&base, &spot).is_none(), "the spotlight dims the whole image");
    }
}
