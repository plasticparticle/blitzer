//! Editor state: the document, the source pixels, undo/redo, selection and
//! the current tool settings. Toolkit-free; shared with GTK closures through
//! `Rc<RefCell<EditorState>>`.

use crate::templates::{Geometry, Templates};
use anyhow::{anyhow, Context, Result};
use blitzer_annotate::{render, Color, Document, Layer, RectF, RenderOptions, Shape};
use blitzer_core::config::Config;
use blitzer_core::theme::Palette;
use std::path::{Path, PathBuf};
use tiny_skia::Pixmap;

/// Maximum number of undo snapshots kept.
const UNDO_CAP: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Select,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Freehand,
    Highlighter,
    Text,
    Bubble,
    Step,
    Blur,
    Pixelate,
    FillRemove,
    Spotlight,
    Magnify,
    Ocr,
    Crop,
}

impl Tool {
    pub const ALL: [Tool; 17] = [
        Tool::Select,
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Freehand,
        Tool::Highlighter,
        Tool::Text,
        Tool::Bubble,
        Tool::Step,
        Tool::Blur,
        Tool::Pixelate,
        Tool::FillRemove,
        Tool::Spotlight,
        Tool::Magnify,
        Tool::Ocr,
        Tool::Crop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Arrow => "Arrow",
            Tool::Line => "Line",
            Tool::Rect => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Freehand => "Freehand",
            Tool::Highlighter => "Highlighter",
            Tool::Text => "Text",
            Tool::Bubble => "Text bubble",
            Tool::Step => "Step number",
            Tool::Blur => "Blur",
            Tool::Pixelate => "Pixelate",
            Tool::FillRemove => "Fill / remove",
            Tool::Spotlight => "Spotlight",
            Tool::Magnify => "Magnifier",
            Tool::Ocr => "Copy text",
            Tool::Crop => "Crop",
        }
    }

    /// Keyboard shortcut (lower-case letter) and short label fallback.
    pub fn key(self) -> char {
        match self {
            Tool::Select => 'v',
            Tool::Arrow => 'a',
            Tool::Line => 'l',
            Tool::Rect => 'r',
            Tool::Ellipse => 'e',
            Tool::Freehand => 'p',
            Tool::Highlighter => 'h',
            Tool::Text => 't',
            Tool::Bubble => 'u',
            Tool::Step => 's',
            Tool::Blur => 'b',
            Tool::Pixelate => 'x',
            Tool::FillRemove => 'f',
            Tool::Spotlight => 'o',
            Tool::Magnify => 'm',
            Tool::Ocr => 'g',
            Tool::Crop => 'c',
        }
    }

    pub fn short(self) -> String {
        self.key().to_ascii_uppercase().to_string()
    }

    /// Icon name. The icons ship inside the binary (`resources/icons`) so they
    /// look the same under every icon theme; the window still falls back to
    /// [`Tool::short`] if one fails to resolve.
    pub fn icon(self) -> &'static str {
        match self {
            Tool::Select => "blitzer-select-symbolic",
            Tool::Arrow => "blitzer-arrow-symbolic",
            Tool::Line => "blitzer-line-symbolic",
            Tool::Rect => "blitzer-rect-symbolic",
            Tool::Ellipse => "blitzer-ellipse-symbolic",
            Tool::Freehand => "blitzer-freehand-symbolic",
            Tool::Highlighter => "blitzer-highlighter-symbolic",
            Tool::Text => "blitzer-text-symbolic",
            Tool::Bubble => "blitzer-bubble-symbolic",
            Tool::Step => "blitzer-step-symbolic",
            Tool::Blur => "blitzer-blur-symbolic",
            Tool::Pixelate => "blitzer-pixelate-symbolic",
            Tool::FillRemove => "blitzer-fill-remove-symbolic",
            Tool::Spotlight => "blitzer-spotlight-symbolic",
            Tool::Magnify => "blitzer-magnify-symbolic",
            Tool::Ocr => "blitzer-ocr-symbolic",
            Tool::Crop => "blitzer-crop-symbolic",
        }
    }

    /// The tool that draws `shape`, whose template its settings belong to.
    pub fn for_shape(shape: &Shape) -> Option<Tool> {
        Some(match shape {
            Shape::Arrow { .. } => Tool::Arrow,
            Shape::Line { .. } => Tool::Line,
            Shape::Rect { .. } => Tool::Rect,
            Shape::Ellipse { .. } => Tool::Ellipse,
            Shape::Freehand { .. } => Tool::Freehand,
            Shape::Highlighter { .. } => Tool::Highlighter,
            Shape::Text { .. } => Tool::Text,
            Shape::Step { .. } => Tool::Step,
            Shape::Blur { .. } => Tool::Blur,
            Shape::Pixelate { .. } => Tool::Pixelate,
            Shape::FillRemove { .. } => Tool::FillRemove,
            Shape::Spotlight { .. } => Tool::Spotlight,
            Shape::Magnify { .. } => Tool::Magnify,
            Shape::Callout { .. } => Tool::Bubble,
            Shape::Image { .. } => return None,
        })
    }

    pub fn from_key(c: char) -> Option<Tool> {
        Tool::ALL.iter().copied().find(|t| t.key() == c.to_ascii_lowercase())
    }

    /// Tools whose gesture is a rectangle drag.
    pub fn is_rect_drag(self) -> bool {
        matches!(self, Tool::Rect | Tool::Ellipse | Tool::Blur | Tool::Pixelate | Tool::FillRemove | Tool::Spotlight | Tool::Magnify | Tool::Crop)
    }

    /// Tools whose gesture is a from→to drag.
    pub fn is_line_drag(self) -> bool {
        matches!(self, Tool::Line | Tool::Arrow)
    }

    /// Tools that collect a point trail.
    pub fn is_path_drag(self) -> bool {
        matches!(self, Tool::Freehand | Tool::Highlighter)
    }

    /// Tools that act on a single click.
    pub fn is_click(self) -> bool {
        matches!(self, Tool::Text | Tool::Step)
    }

    /// Tools for which pressing on one of their own layers grabs it instead
    /// of drawing a new one: the ones whose layers are solid areas (a lens,
    /// a blurred patch) or point-like (text, steps), where drawing on top of
    /// one of the same kind is almost never meant.
    pub fn grabs_own_kind(self) -> bool {
        matches!(self, Tool::Text | Tool::Bubble | Tool::Step | Tool::Magnify | Tool::Blur | Tool::Pixelate | Tool::FillRemove | Tool::Spotlight)
    }
}

/// Result of resolving the command-line file into a document.
pub struct Opened {
    pub doc: Document,
    /// Where the `.blitz` sidecar is (or will be) written.
    pub blitz_path: PathBuf,
    /// Absolute path of the source PNG.
    pub source_png: PathBuf,
    /// `Some(false)` when the source no longer matches the stored hash.
    pub source_matches: Option<bool>,
}

/// Resolves `FILE.png` / `FILE.blitz` into a document plus its paths.
pub fn open_document(file: &Path) -> Result<Opened> {
    let file = std::path::absolute(file).with_context(|| format!("cannot resolve {}", file.display()))?;
    let is_blitz = file.extension().map(|e| e.eq_ignore_ascii_case("blitz")).unwrap_or(false);
    let (doc, blitz_path) = if is_blitz {
        let doc = Document::load(&file).with_context(|| format!("cannot load {}", file.display()))?;
        (doc, file.clone())
    } else {
        let sidecar = blitzer_core::paths::blitz_sidecar(&file);
        if sidecar.exists() {
            let doc = Document::load(&sidecar).with_context(|| format!("cannot load {}", sidecar.display()))?;
            (doc, sidecar)
        } else {
            let doc = Document::for_image(&file).with_context(|| format!("cannot open {}", file.display()))?;
            (doc, sidecar)
        }
    };
    let source_png = doc.source_path(&blitz_path);
    if !source_png.exists() {
        return Err(anyhow!("source image {} does not exist", source_png.display()));
    }
    let source_matches = doc.source_matches(&blitz_path);
    Ok(Opened { doc, blitz_path, source_png, source_matches })
}

/// What the settings panel edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A placed layer (edits are undoable and also update its tool's template).
    Layer(String),
    /// The template for the next shape of a tool.
    Template(Tool),
}

/// A grip on the selected layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    /// Corner of the layer's frame: 0 top-left, 1 top-right, 2 bottom-left,
    /// 3 bottom-right. Dragging it keeps the opposite corner in place.
    Corner(usize),
    /// End of a line or arrow: 0 `from`, 1 `to`.
    End(usize),
    /// The point a text bubble points at.
    Tail,
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

/// Grab radius of a handle, in widget pixels.
pub const HANDLE_GRAB: f64 = 9.0;

/// The rectangle a shape is resized by: its own rect where it has one, the
/// box of its points, or its bounds.
fn frame(shape: &Shape) -> RectF {
    match shape {
        Shape::Rect { rect, .. }
        | Shape::Ellipse { rect, .. }
        | Shape::Blur { rect, .. }
        | Shape::Pixelate { rect, .. }
        | Shape::FillRemove { rect, .. }
        | Shape::Image { rect, .. }
        | Shape::Spotlight { rect, .. }
        | Shape::Magnify { rect, .. }
        | Shape::Callout { rect, .. } => *rect,
        Shape::Freehand { points, .. } | Shape::Highlighter { points, .. } => {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for p in points {
                (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
            }
            if points.is_empty() {
                shape.bounds()
            } else {
                RectF::from_corners(x0, y0, x1, y1)
            }
        }
        _ => shape.bounds(),
    }
}

fn corners(r: RectF) -> [[f32; 2]; 4] {
    [[r.x, r.y], [r.right(), r.y], [r.x, r.bottom()], [r.right(), r.bottom()]]
}

/// Where the handles of `shape` are, in source coordinates.
pub fn handles(shape: &Shape) -> Vec<(Handle, [f32; 2])> {
    match shape {
        Shape::Line { from, to, .. } | Shape::Arrow { from, to, .. } => vec![(Handle::End(0), *from), (Handle::End(1), *to)],
        Shape::Callout { rect, tail, .. } => corners(*rect).into_iter().enumerate().map(|(i, p)| (Handle::Corner(i), p)).chain([(Handle::Tail, *tail)]).collect(),
        _ => corners(frame(shape)).into_iter().enumerate().map(|(i, p)| (Handle::Corner(i), p)).collect(),
    }
}

/// `orig` with `handle` dragged to `p`.
pub fn resized(orig: &Shape, handle: Handle, p: [f32; 2]) -> Shape {
    let mut shape = orig.clone();
    match (handle, &mut shape) {
        (Handle::End(i), Shape::Line { from, to, .. } | Shape::Arrow { from, to, .. }) => *(if i == 0 { from } else { to }) = p,
        (Handle::Tail, Shape::Callout { tail, .. }) => *tail = p,
        (Handle::Corner(i), _) => {
            let old = frame(orig);
            let anchor = corners(old)[3 - i.min(3)];
            let new = RectF::from_corners(anchor[0], anchor[1], p[0], p[1]);
            match &mut shape {
                Shape::Rect { rect, .. }
                | Shape::Ellipse { rect, .. }
                | Shape::Blur { rect, .. }
                | Shape::Pixelate { rect, .. }
                | Shape::FillRemove { rect, .. }
                | Shape::Image { rect, .. }
                | Shape::Spotlight { rect, .. }
                | Shape::Magnify { rect, .. }
                | Shape::Callout { rect, .. } => *rect = RectF::new(new.x, new.y, new.w.max(1.0), new.h.max(1.0)),
                Shape::Freehand { points, .. } | Shape::Highlighter { points, .. } => {
                    // Map the old box onto the new one; a flat axis stays flat.
                    let sx = if old.w > 0.0 { new.w / old.w } else { 1.0 };
                    let sy = if old.h > 0.0 { new.h / old.h } else { 1.0 };
                    for pt in points.iter_mut() {
                        *pt = [new.x + (pt[0] - old.x) * sx, new.y + (pt[1] - old.y) * sy];
                    }
                }
                Shape::Text { font, .. } => font.size = (font.size * uniform(old, new)).clamp(4.0, 800.0),
                Shape::Step { size, .. } => *size = (*size * uniform(old, new)).clamp(8.0, 800.0),
                Shape::Line { .. } | Shape::Arrow { .. } => {}
            }
            // Text and steps scale about their own origin; pin the anchor
            // corner back where it was.
            if matches!(shape, Shape::Text { .. } | Shape::Step { .. }) {
                let now = corners(frame(&shape))[3 - i.min(3)];
                shape.translate(anchor[0] - now[0], anchor[1] - now[1]);
            }
        }
        _ => {}
    }
    shape
}

/// Scale for shapes that keep their proportions: the larger of the two
/// axis ratios, so dragging either way grows it.
fn uniform(old: RectF, new: RectF) -> f32 {
    let r = |n: f32, o: f32| if o > 0.0 { n / o } else { 1.0 };
    r(new.w, old.w).max(r(new.h, old.h)).max(0.05)
}

/// Sizes a bubble's body to its text about the body's centre. `grow_only`
/// keeps a body the user made larger.
pub fn fit_bubble(shape: &mut Shape, grow_only: bool) {
    let Shape::Callout { rect, style, font, text, .. } = shape else { return };
    let (w, h) = blitzer_annotate::bubble_size(*style, font, text);
    let (w, h) = if grow_only { (w.max(rect.w), h.max(rect.h)) } else { (w, h) };
    let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    *rect = RectF::new((cx - w / 2.0).round(), (cy - h / 2.0).round(), w, h);
}

/// What a primary-button press on the canvas starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    /// Drag a handle of the selected layer with this id.
    Resize(String, Handle),
    /// Drag the layer with this id (now selected).
    Move(String),
    /// The tool draws: a drag for shape tools, a click for Text and Step.
    Draw,
    /// Nothing under the pointer for the Select tool.
    Nothing,
}

/// Everything the window and the canvas share.
pub struct EditorState {
    pub doc: Document,
    pub source: Pixmap,
    pub source_png: PathBuf,
    pub blitz_path: PathBuf,
    pub config: Config,
    pub palette: Palette,
    /// `--compat`: export always overwrites, Enter is the quick flow.
    pub compat: bool,
    pub tool: Tool,
    pub templates: Templates,
    /// Templates changed since they were last written to disk.
    pub templates_dirty: bool,
    /// Id of the selected layer.
    pub selected: Option<String>,
    pub dirty: bool,
    /// View scale (source px → widget px).
    pub zoom: f64,
    /// Fit the image to the viewport on the next resize.
    pub fit_pending: bool,
    /// Incremented whenever the rendered preview changes; the canvas keys its
    /// cairo surface cache on it.
    pub generation: u64,
    undo: Vec<Document>,
    redo: Vec<Document>,
    preview_cache: Option<Pixmap>,
    /// Layer and field of the last panel edit: consecutive edits to the same
    /// field (a spin button being scrolled) share one undo step.
    coalesce: Option<(String, &'static str)>,
    /// Text being typed into a layer on the canvas.
    pub editing: Option<TextEdit>,
    /// Which swatch palette is shown, and the user's own colours.
    pub swatch_sets: crate::swatches::Swatches,
    /// The capture has not been saved: `source_png` is temporary.
    pub draft: Option<Draft>,
}

/// An unsaved capture. Its file is deleted when the editor closes.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// Where saving puts the screenshot.
    target: PathBuf,
    /// The PNG already exported, which exporting again replaces.
    exported: Option<PathBuf>,
}

impl Draft {
    pub fn new(target: PathBuf) -> Self {
        Draft { target, exported: None }
    }
}

/// In-place typing into a text or bubble layer.
#[derive(Debug, Clone, PartialEq)]
pub struct TextEdit {
    pub id: String,
    /// Caret position, in characters.
    pub caret: usize,
    /// The text and dirty flag before editing, to drop a no-op undo step.
    before: String,
    was_dirty: bool,
}

impl EditorState {
    pub fn new(opened: Opened, config: Config, palette: Palette, compat: bool) -> Result<Self> {
        let source = Pixmap::load_png(&opened.source_png).map_err(|e| anyhow!("cannot decode {}: {e}", opened.source_png.display()))?;
        let color = config.editor.colors.iter().find_map(|s| palette.resolve(s)).map(core_color).unwrap_or(Color::rgb(0xff, 0x55, 0x55));
        let stroke_width = config.editor.stroke_width.clamp(1.0, 40.0);
        let mut templates = Templates::defaults(color, stroke_width, &config.editor.font_family, config.editor.font_size);
        if let Ok(saved) = std::fs::read_to_string(Templates::path()) {
            templates.merge_saved(&saved);
        }
        Ok(EditorState {
            doc: opened.doc,
            source,
            source_png: opened.source_png,
            blitz_path: opened.blitz_path,
            config,
            palette,
            compat,
            tool: Tool::Arrow,
            templates,
            templates_dirty: false,
            selected: None,
            dirty: false,
            zoom: 1.0,
            fit_pending: true,
            generation: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            preview_cache: None,
            coalesce: None,
            editing: None,
            swatch_sets: crate::swatches::Swatches::load(),
            draft: None,
        })
    }

    /// Window title: file name plus a dirty marker.
    pub fn title(&self) -> String {
        if self.draft.is_some() {
            return if self.dirty { "Unsaved screenshot •".into() } else { "Unsaved screenshot".into() };
        }
        let name = self.source_png.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "blitzer".into());
        if self.dirty {
            format!("{name} •")
        } else {
            name
        }
    }

    /// Colour swatches of the chosen palette; the default one is the
    /// config's `editor.colors`, resolved through the theme.
    pub fn swatches(&self) -> Vec<Color> {
        let mut default: Vec<Color> = self.config.editor.colors.iter().filter_map(|s| self.palette.resolve(s)).map(core_color).collect();
        if default.is_empty() {
            default.push(Color::rgb(0xff, 0x55, 0x55));
        }
        let p = &self.palette;
        let theme: Vec<Color> = [p.red, p.yellow, p.green, p.cyan, p.blue, p.magenta, p.accent, p.foreground, p.background].into_iter().map(core_color).collect();
        self.swatch_sets.colors(&default, &theme)
    }

    // ----- rendering ---------------------------------------------------

    fn render_options(&self) -> RenderOptions {
        RenderOptions { base_dir: self.blitz_path.parent().map(Path::to_path_buf), no_canvas: false, up_to: None }
    }

    /// Source + layers without crop/padding/shadow (the canvas draws those).
    pub fn preview(&mut self) -> &Pixmap {
        if self.preview_cache.is_none() {
            let opts = RenderOptions { no_canvas: true, ..self.render_options() };
            let pm = render(&self.doc, &self.source, &opts).unwrap_or_else(|_| self.source.clone());
            self.preview_cache = Some(pm);
        }
        self.preview_cache.as_ref().expect("preview cache filled above")
    }

    /// Fully composed output (crop, padding, shadow, background).
    pub fn render_full(&self) -> Result<Pixmap> {
        render(&self.doc, &self.source, &self.render_options()).map_err(|e| anyhow!("render failed: {e}"))
    }

    pub fn invalidate(&mut self) {
        self.preview_cache = None;
        self.generation = self.generation.wrapping_add(1);
    }

    // ----- undo / redo -------------------------------------------------

    /// Snapshot the document before a mutation.
    pub fn begin_change(&mut self) {
        self.coalesce = None;
        self.undo.push(self.doc.clone());
        if self.undo.len() > UNDO_CAP {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
        self.invalidate();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        let cur = std::mem::replace(&mut self.doc, prev);
        self.redo.push(cur);
        self.after_history_step();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        let cur = std::mem::replace(&mut self.doc, next);
        self.undo.push(cur);
        self.after_history_step();
        true
    }

    fn after_history_step(&mut self) {
        self.coalesce = None;
        self.dirty = true;
        if let Some(id) = &self.selected {
            if self.doc.get(id).is_none() {
                self.selected = None;
            }
        }
        self.invalidate();
    }

    // ----- selection & mutation ----------------------------------------

    pub fn selected_bounds(&self) -> Option<RectF> {
        self.selected.as_ref().and_then(|id| self.doc.get(id)).map(|l| l.bounds())
    }

    /// Hit-tests and updates the selection. Returns whether a layer is selected.
    pub fn select_at(&mut self, x: f32, y: f32) -> bool {
        self.select(self.doc.hit_test(x, y).map(|l| l.id.clone()));
        self.selected.is_some()
    }

    pub fn select(&mut self, id: Option<String>) {
        if id != self.selected {
            self.coalesce = None;
        }
        self.selected = id;
    }

    /// Topmost visible, unlocked layer under the point that `keep` accepts.
    pub fn hit_where(&self, x: f32, y: f32, keep: impl Fn(&Shape) -> bool) -> Option<String> {
        self.doc.known_layers().rev().find(|l| l.visible && !l.locked && keep(&l.shape) && l.bounds().inflate(6.0).contains(x, y)).map(|l| l.id.clone())
    }

    /// Decides what a press at (x, y) does with the current tool. Select
    /// moves whatever it hits; the tools that [`Tool::grabs_own_kind`] move
    /// an existing layer of theirs under the pointer instead of drawing a new
    /// one, so a lens or text just placed can be dragged without switching
    /// tools.
    pub fn press(&mut self, x: f32, y: f32) -> Press {
        // The selected layer's handles win over every tool, so a shape just
        // drawn can be resized without switching to Select.
        if let Some(h) = self.handle_at(x, y) {
            return Press::Resize(self.selected.clone().expect("handle of the selection"), h);
        }
        let own_kind = |tool: Tool| move |shape: &Shape| Tool::for_shape(shape) == Some(tool);
        match self.tool {
            Tool::Select => match self.select_at(x, y) {
                true => Press::Move(self.selected.clone().expect("selected above")),
                false => Press::Nothing,
            },
            t if t.grabs_own_kind() => match self.hit_where(x, y, own_kind(t)) {
                Some(id) => {
                    self.select(Some(id.clone()));
                    Press::Move(id)
                }
                None => Press::Draw,
            },
            _ => Press::Draw,
        }
    }

    /// The selected layer's handle under the point, if any.
    pub fn handle_at(&self, x: f32, y: f32) -> Option<Handle> {
        let layer = self.selected.as_ref().and_then(|id| self.doc.get(id)).filter(|l| !l.locked)?;
        let reach = (HANDLE_GRAB / self.zoom.max(0.01)) as f32;
        handles(&layer.shape).into_iter().filter(|(_, p)| (p[0] - x).abs() <= reach && (p[1] - y).abs() <= reach).min_by(|a, b| dist2(a.1, [x, y]).total_cmp(&dist2(b.1, [x, y]))).map(|(h, _)| h)
    }

    /// Sets the selected layer's shape to `orig` with `handle` at `p`.
    pub fn resize_selected(&mut self, orig: &Shape, handle: Handle, p: [f32; 2]) {
        let Some(id) = self.selected.clone() else { return };
        if let Some(layer) = self.doc.get_mut(&id) {
            layer.shape = resized(orig, handle, p);
            self.invalidate();
        }
    }

    /// Text layer under the point, for click-to-edit.
    pub fn text_at(&self, x: f32, y: f32) -> Option<String> {
        self.hit_where(x, y, |s| matches!(s, Shape::Text { .. } | Shape::Callout { .. }))
    }

    pub fn translate_selected(&mut self, dx: f32, dy: f32) {
        if let Some(id) = self.selected.clone() {
            if let Some(layer) = self.doc.get_mut(&id) {
                layer.translate(dx, dy);
                self.invalidate();
            }
        }
    }

    /// A new layer for `tool` at `geometry`, styled from its template.
    pub fn place(&self, tool: Tool, geometry: Geometry) -> Option<Layer> {
        let mut layer = self.templates.build(tool, geometry)?;
        if let Shape::Step { n, .. } = &mut layer.shape {
            *n = self.doc.next_step();
        }
        Some(layer)
    }

    pub fn push_layer(&mut self, layer: Layer) {
        self.begin_change();
        let id = self.doc.push_layer(layer);
        self.select(Some(id));
    }

    /// Replaces the string of a text or bubble layer, without an undo step
    /// of its own (editing takes one when it starts). A bubble grows to fit.
    fn set_text_live(&mut self, id: &str, new: String) {
        let Some(layer) = self.doc.get_mut(id) else { return };
        match &mut layer.shape {
            Shape::Text { text, .. } | Shape::Callout { text, .. } => *text = new,
            _ => return,
        }
        fit_bubble(&mut layer.shape, true);
        self.invalidate();
    }

    /// Starts typing into layer `id` with the caret at `caret` (default: the
    /// end). Takes the undo step the whole edit shares.
    pub fn begin_text_edit(&mut self, id: &str, caret: Option<usize>) {
        self.end_text_edit();
        let Some(before) = self.text_of(id) else { return };
        let was_dirty = self.dirty;
        self.begin_change();
        let len = before.chars().count();
        self.select(Some(id.to_string()));
        self.editing = Some(TextEdit { id: id.to_string(), caret: caret.unwrap_or(len).min(len), before, was_dirty });
    }

    /// Adds `layer` (a fresh text or bubble) and starts typing into it.
    pub fn begin_new_text(&mut self, layer: Layer) {
        self.end_text_edit();
        let was_dirty = self.dirty;
        self.push_layer(layer);
        let Some(id) = self.selected.clone() else { return };
        self.editing = Some(TextEdit { id, caret: 0, before: String::new(), was_dirty });
    }

    /// Finishes typing: an empty layer is removed, and an edit that changed
    /// nothing leaves no undo step behind.
    pub fn end_text_edit(&mut self) {
        let Some(edit) = self.editing.take() else { return };
        let now = self.text_of(&edit.id).unwrap_or_default();
        if now.trim().is_empty() {
            self.doc.remove(&edit.id);
            self.select(None);
            self.invalidate();
            if edit.before.trim().is_empty() {
                // It never had text: as if it had not been placed.
                self.undo.pop();
                self.dirty = edit.was_dirty;
            }
        } else if now == edit.before {
            self.undo.pop();
            self.dirty = edit.was_dirty;
        }
    }

    fn edit_text(&mut self, f: impl FnOnce(&mut Vec<char>, &mut usize)) {
        let Some(edit) = self.editing.clone() else { return };
        let Some(text) = self.text_of(&edit.id) else {
            self.editing = None;
            return;
        };
        let mut chars: Vec<char> = text.chars().collect();
        let mut caret = edit.caret.min(chars.len());
        f(&mut chars, &mut caret);
        if let Some(e) = self.editing.as_mut() {
            e.caret = caret;
        }
        self.set_text_live(&edit.id, chars.into_iter().collect());
    }

    pub fn text_insert(&mut self, s: &str) {
        self.edit_text(|chars, caret| {
            for ch in s.chars().filter(|c| *c == '\n' || !c.is_control()) {
                chars.insert(*caret, ch);
                *caret += 1;
            }
        });
    }

    pub fn text_backspace(&mut self) {
        self.edit_text(|chars, caret| {
            if *caret > 0 {
                *caret -= 1;
                chars.remove(*caret);
            }
        });
    }

    pub fn text_delete(&mut self) {
        self.edit_text(|chars, caret| {
            if *caret < chars.len() {
                chars.remove(*caret);
            }
        });
    }

    /// Moves the caret: `dx` characters sideways, or `dy` lines up or down
    /// keeping the column; `Home`/`End` are `line_edge(false/true)`.
    pub fn caret_move(&mut self, dx: i32, dy: i32) {
        self.edit_text(|chars, caret| {
            if dy == 0 {
                *caret = (*caret as i64 + dx as i64).clamp(0, chars.len() as i64) as usize;
                return;
            }
            let start = chars[..*caret].iter().rposition(|c| *c == '\n').map(|i| i + 1).unwrap_or(0);
            let col = *caret - start;
            if dy < 0 {
                if start == 0 {
                    *caret = 0;
                    return;
                }
                let prev_start = chars[..start - 1].iter().rposition(|c| *c == '\n').map(|i| i + 1).unwrap_or(0);
                *caret = prev_start + col.min(start - 1 - prev_start);
            } else {
                let Some(end) = chars[*caret..].iter().position(|c| *c == '\n').map(|i| *caret + i) else {
                    *caret = chars.len();
                    return;
                };
                let next_end = chars[end + 1..].iter().position(|c| *c == '\n').map(|i| end + 1 + i).unwrap_or(chars.len());
                *caret = end + 1 + col.min(next_end - end - 1);
            }
        });
    }

    pub fn caret_line_edge(&mut self, end: bool) {
        self.edit_text(|chars, caret| {
            *caret = if end {
                chars[*caret..].iter().position(|c| *c == '\n').map(|i| *caret + i).unwrap_or(chars.len())
            } else {
                chars[..*caret].iter().rposition(|c| *c == '\n').map(|i| i + 1).unwrap_or(0)
            };
        });
    }

    /// The caret as a vertical bar in source pixels: top, bottom.
    pub fn caret_bar(&self) -> Option<([f32; 2], [f32; 2])> {
        let edit = self.editing.as_ref()?;
        let (origin, text, font) = self.doc.get(&edit.id)?.shape.text_origin()?;
        let (stops, line_h) = blitzer_annotate::text::carets(font, text);
        let p = stops.get(edit.caret.min(stops.len() - 1))?;
        let top = [origin[0] + p[0], origin[1] + p[1]];
        Some((top, [top[0], top[1] + line_h]))
    }

    /// The character position nearest (x, y) inside the edited layer.
    pub fn caret_at(&self, x: f32, y: f32) -> Option<usize> {
        let edit = self.editing.as_ref()?;
        let (origin, text, font) = self.doc.get(&edit.id)?.shape.text_origin()?;
        let (stops, line_h) = blitzer_annotate::text::carets(font, text);
        let line = ((y - origin[1]) / line_h.max(1.0)).floor().max(0.0);
        let last_line = stops.iter().map(|p| p[1]).fold(0.0f32, f32::max);
        let row = (line * line_h).min(last_line);
        stops.iter().enumerate().filter(|(_, p)| (p[1] - row).abs() < 0.5).min_by(|(_, a), (_, b)| (a[0] + origin[0] - x).abs().total_cmp(&(b[0] + origin[0] - x).abs())).map(|(i, _)| i)
    }

    /// The text of a text or bubble layer.
    pub fn text_of(&self, id: &str) -> Option<String> {
        match self.doc.get(id).map(|l| &l.shape) {
            Some(Shape::Text { text, .. } | Shape::Callout { text, .. }) => Some(text.clone()),
            _ => None,
        }
    }

    pub fn set_crop(&mut self, crop: Option<RectF>) {
        self.begin_change();
        self.doc.canvas.crop = crop;
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(id) = self.selected.take() else { return false };
        self.begin_change();
        self.doc.remove(&id);
        true
    }

    pub fn clear_all(&mut self) {
        if self.doc.layers.is_empty() && self.doc.canvas.crop.is_none() {
            return;
        }
        self.begin_change();
        self.doc.layers.clear();
        self.doc.canvas.crop = None;
        self.select(None);
    }

    // ----- settings panel ----------------------------------------------

    /// The selected layer if there is one, else the current tool's template.
    pub fn target(&self) -> Option<Target> {
        match &self.selected {
            Some(id) if self.doc.get(id).is_some() => Some(Target::Layer(id.clone())),
            _ => self.templates.get(self.tool).map(|_| Target::Template(self.tool)),
        }
    }

    pub fn target_layer(&self) -> Option<&Layer> {
        match self.target()? {
            Target::Layer(id) => self.doc.get(&id),
            Target::Template(tool) => self.templates.get(tool),
        }
    }

    /// Applies a panel edit to the target. On a placed layer the edit is
    /// undoable (coalesced per field) and also updates that tool's template,
    /// so the next shape keeps the look the user just chose.
    pub fn edit(&mut self, field: &'static str, apply: impl Fn(&mut Layer)) {
        match self.target() {
            Some(Target::Layer(id)) => {
                if self.coalesce.as_ref() != Some(&(id.clone(), field)) {
                    self.begin_change();
                    self.coalesce = Some((id.clone(), field));
                }
                let Some(layer) = self.doc.get_mut(&id) else { return };
                apply(layer);
                let tool = Tool::for_shape(&layer.shape);
                self.invalidate();
                if let Some(template) = tool.and_then(|t| self.templates.get_mut(t)) {
                    apply(template);
                    self.templates_dirty = true;
                }
            }
            Some(Target::Template(tool)) => {
                if let Some(template) = self.templates.get_mut(tool) {
                    apply(template);
                    self.templates_dirty = true;
                }
            }
            None => {}
        }
    }

    /// Writes the templates if they changed. Best effort: failing to remember
    /// tool settings must not get in the way of closing the editor.
    pub fn save_templates(&mut self) {
        if !self.templates_dirty {
            return;
        }
        let path = Templates::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&path, self.templates.to_json()).is_ok() {
            self.templates_dirty = false;
        }
    }

    // ----- canvas properties -------------------------------------------

    /// Toggles the "shadow/padding" presentation from `editor.shadow`.
    pub fn toggle_shadow(&mut self) -> bool {
        self.begin_change();
        let canvas = &mut self.doc.canvas;
        if canvas.shadow.is_some() || canvas.padding > 0.0 {
            canvas.shadow = None;
            canvas.padding = 0.0;
            canvas.radius = 0.0;
            canvas.background = None;
            false
        } else {
            canvas.padding = 32.0;
            canvas.radius = 12.0;
            canvas.shadow = Some(Default::default());
            canvas.background = Some(core_color(self.palette.background));
            true
        }
    }

    // ----- persistence -------------------------------------------------

    /// Writes the `.blitz` sidecar and links it in the history database.
    pub fn save(&mut self) -> Result<()> {
        self.keep_draft()?;
        self.doc.save(&self.blitz_path).with_context(|| format!("cannot write {}", self.blitz_path.display()))?;
        self.dirty = false;
        if let Ok(db) = blitzer_core::history::HistoryDb::open_default() {
            if let Ok(Some(entry)) = db.find_by_path(&self.source_png) {
                // Best effort: the row is a convenience, not the source of truth.
                let _ = db.set_blitz(entry.id, &self.blitz_path);
            }
        }
        Ok(())
    }

    /// Moves an unsaved capture to where screenshots are kept.
    fn keep_draft(&mut self) -> Result<()> {
        let Some(draft) = &self.draft else { return Ok(()) };
        let target = new_file(&draft.target)?;
        std::fs::copy(&self.source_png, &target).with_context(|| format!("cannot write {}", target.display()))?;
        let _ = std::fs::remove_file(&self.source_png);
        self.doc.source.path = target.file_name().map(PathBuf::from).unwrap_or_else(|| target.clone());
        self.blitz_path = blitzer_core::paths::blitz_sidecar(&target);
        self.source_png = target;
        self.draft = None;
        self.add_to_history(&self.source_png, self.source.width(), self.source.height());
        Ok(())
    }

    /// Deletes an unsaved capture's temporary file.
    pub fn drop_draft(&mut self) {
        if self.draft.take().is_some() {
            let _ = std::fs::remove_file(&self.source_png);
        }
    }

    /// Screenshots are kept in `dir` from now on.
    pub fn set_screenshot_dir(&mut self, dir: Option<PathBuf>) {
        self.config.paths.screenshots = dir;
        if let Some(draft) = &mut self.draft {
            if let Some(name) = draft.target.file_name() {
                draft.target = blitzer_core::paths::screenshot_dir(self.config.paths.screenshots.as_deref()).join(name);
            }
        }
    }

    /// Best effort: the history is a convenience, not the source of truth.
    fn add_to_history(&self, path: &Path, width: u32, height: u32) {
        let h = &self.config.history;
        if !h.enabled {
            return;
        }
        if let Ok(db) = blitzer_core::history::HistoryDb::open_default() {
            let entry = blitzer_core::history::NewEntry { path: path.to_path_buf(), kind: "image".into(), width, height, ..Default::default() };
            let _ = db.add(&entry, h.thumbnails, h.thumb_size);
            let _ = db.prune(h.max_entries);
        }
    }

    /// Effective export mode (`--compat` forces overwrite).
    pub fn export_mode(&self) -> &str {
        if self.compat {
            "overwrite"
        } else {
            self.config.editor.export_mode.as_str()
        }
    }

    /// Exports the flattened PNG per `editor.export_mode`; returns the file
    /// written. Copies to the clipboard when `editor.copy_on_export` is set and
    /// sends the "Geblitzt." notification.
    ///
    /// Exporting an unsaved capture saves the flattened image as the
    /// screenshot itself, and nothing else.
    pub fn export(&mut self) -> Result<PathBuf> {
        if self.draft.is_some() {
            let out = self.export_draft()?;
            self.announce_export(&out)?;
            return Ok(out);
        }
        let out = if self.export_mode() == "overwrite" { self.prepare_overwrite()? } else { annotated_path(&self.source_png) };
        let pm = self.render_full()?;
        pm.save_png(&out).map_err(|e| anyhow!("cannot write {}: {e}", out.display()))?;
        self.announce_export(&out)?;
        Ok(out)
    }

    fn export_draft(&mut self) -> Result<PathBuf> {
        let Some(draft) = &self.draft else { return Err(anyhow!("not a draft")) };
        let again = draft.exported.clone();
        let out = match &again {
            Some(p) => p.clone(),
            None => new_file(&draft.target)?,
        };
        let pm = self.render_full()?;
        pm.save_png(&out).map_err(|e| anyhow!("cannot write {}: {e}", out.display()))?;
        if again.is_none() {
            self.add_to_history(&out, pm.width(), pm.height());
        }
        if let Some(draft) = &mut self.draft {
            draft.exported = Some(out.clone());
        }
        self.dirty = false;
        Ok(out)
    }

    fn announce_export(&self, out: &Path) -> Result<()> {
        if self.config.editor.copy_on_export {
            blitzer_core::clipboard::copy_file(out, "image/png").map_err(|e| anyhow!("clipboard: {e}"))?;
        }
        let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        blitzer_core::notify::notify(blitzer_core::NOTIFY_CAPTURED, Some(&name), Some(out));
        Ok(())
    }

    /// Overwrite mode: keeps the pristine pixels as `<stem>.source.png`, points
    /// the project at them and returns the original path as export target.
    fn prepare_overwrite(&mut self) -> Result<PathBuf> {
        let name = self.source_png.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(stem) = name.strip_suffix(".source.png") {
            // Already relocated by an earlier export.
            return Ok(self.source_png.with_file_name(format!("{stem}.png")));
        }
        let original = self.source_png.clone();
        let stem = original.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "screenshot".into());
        let moved = original.with_file_name(format!("{stem}.source.png"));
        if !moved.exists() {
            std::fs::rename(&original, &moved).with_context(|| format!("cannot move {} to {}", original.display(), moved.display()))?;
        }
        self.doc.source.path = moved.file_name().map(PathBuf::from).unwrap_or_else(|| moved.clone());
        self.doc.source.sha256 = blitzer_annotate::sha256_file(&moved).ok();
        self.source_png = moved;
        self.doc.save(&self.blitz_path).with_context(|| format!("cannot write {}", self.blitz_path.display()))?;
        Ok(original)
    }

    /// Copies the flattened PNG to the clipboard without leaving a file behind.
    /// The source pixels under `area` (or the whole image, inside the crop
    /// if there is one), prepared for tesseract and written to a private
    /// temporary PNG. Annotations are left out: the text is the screenshot's.
    pub fn ocr_input(&self, area: Option<RectF>) -> Result<OcrInput> {
        let (sw, sh) = (self.source.width() as f32, self.source.height() as f32);
        let r = area.or(self.doc.canvas.crop).unwrap_or(RectF { x: 0.0, y: 0.0, w: sw, h: sh });
        let x0 = r.x.clamp(0.0, sw).floor();
        let y0 = r.y.clamp(0.0, sh).floor();
        let x1 = (r.x + r.w).clamp(0.0, sw).ceil();
        let y1 = (r.y + r.h).clamp(0.0, sh).ceil();
        if x1 - x0 < 2.0 || y1 - y0 < 2.0 {
            return Err(anyhow!("the area is too small to hold text"));
        }
        // Screen text is small for tesseract, which is tuned for 300 dpi
        // scans: twice the size reads markedly better, unless that is huge.
        let scale = if (x1 - x0) * (y1 - y0) <= 4_000_000.0 { 2.0 } else { 1.0 };
        let (w, h) = (((x1 - x0) * scale) as u32, ((y1 - y0) * scale) as u32);
        let mut pm = Pixmap::new(w, h).ok_or_else(|| anyhow!("cannot allocate {w}×{h}"))?;
        pm.fill(tiny_skia::Color::WHITE);
        let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
        pm.draw_pixmap(0, 0, self.source.as_ref(), &paint, tiny_skia::Transform::from_scale(scale, scale).pre_translate(-x0, -y0), None);
        prepare_for_ocr(&mut pm);
        let dir = blitzer_core::paths::runtime_dir();
        blitzer_core::paths::ensure_dir(&dir).map_err(|e| anyhow!("{e}"))?;
        let path = dir.join(format!("editor-ocr-{}.png", std::process::id()));
        pm.save_png(&path).map_err(|e| anyhow!("cannot write {}: {e}", path.display()))?;
        Ok(OcrInput { path, origin: [x0, y0], scale })
    }

    pub fn copy_to_clipboard(&self) -> Result<()> {
        let pm = self.render_full()?;
        let dir = blitzer_core::paths::runtime_dir();
        blitzer_core::paths::ensure_dir(&dir).map_err(|e| anyhow!("{e}"))?;
        let tmp = dir.join(format!("editor-{}.png", std::process::id()));
        pm.save_png(&tmp).map_err(|e| anyhow!("cannot write {}: {e}", tmp.display()))?;
        let res = blitzer_core::clipboard::copy_file(&tmp, "image/png").map_err(|e| anyhow!("clipboard: {e}"));
        let _ = std::fs::remove_file(&tmp);
        res
    }
}

/// A region of the source prepared for text recognition.
#[derive(Debug, Clone)]
pub struct OcrInput {
    pub path: PathBuf,
    /// Source position of the image's top-left pixel.
    pub origin: [f32; 2],
    /// Image pixels per source pixel.
    pub scale: f32,
}

impl OcrInput {
    /// A word box from tesseract, in source coordinates.
    pub fn to_source(&self, r: blitzer_core::geometry::Rect) -> RectF {
        RectF { x: self.origin[0] + r.x as f32 / self.scale, y: self.origin[1] + r.y as f32 / self.scale, w: r.w as f32 / self.scale, h: r.h as f32 / self.scale }
    }
}

/// Grey, and dark text on light: tesseract reads light text on a dark
/// background (a dark theme, a terminal) much worse than the other way round.
fn prepare_for_ocr(pm: &mut Pixmap) {
    let data = pm.data_mut();
    let mut sum = 0u64;
    for px in data.as_chunks_mut::<4>().0 {
        let l = ((px[0] as u32 * 299 + px[1] as u32 * 587 + px[2] as u32 * 114) / 1000) as u8;
        px[0] = l;
        px[1] = l;
        px[2] = l;
        px[3] = 255;
        sum += l as u64;
    }
    let n = (data.len() / 4).max(1) as u64;
    if sum / n < 128 {
        for px in data.as_chunks_mut::<4>().0 {
            let l = 255 - px[0];
            px[0] = l;
            px[1] = l;
            px[2] = l;
        }
    }
}

/// A free file name at `target`, in a directory that exists.
fn new_file(target: &Path) -> Result<PathBuf> {
    if let Some(dir) = target.parent() {
        blitzer_core::paths::ensure_dir(dir).map_err(|e| anyhow!("{e}"))?;
    }
    Ok(blitzer_core::paths::unused(target))
}

/// `<stem>-annotated.png` next to the source.
pub fn annotated_path(source: &Path) -> PathBuf {
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "screenshot".into());
    source.with_file_name(format!("{stem}-annotated.png"))
}

/// Converts a theme colour into an annotation colour.
pub fn core_color(c: blitzer_core::theme::Color) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a)
}

/// Rec. 601 luma, 0..255.
pub fn luma(c: Color) -> f32 {
    0.299 * c.r as f32 + 0.587 * c.g as f32 + 0.114 * c.b as f32
}

/// White or black, whichever reads on `fill`.
pub fn contrast_text(fill: Color) -> Color {
    if luma(fill) > 150.0 {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitzer_annotate::Stroke;

    /// A state over a real 200×100 PNG in a temp dir, templates at defaults.
    fn state() -> (tempfile::TempDir, EditorState) {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        Pixmap::new(200, 100).unwrap().save_png(&png).unwrap();
        let opened = open_document(&png).unwrap();
        let mut st = EditorState::new(opened, Config::default(), Palette::default(), false).unwrap();
        st.templates = Templates::defaults(Color::rgb(255, 0, 0), 4.0, "sans-serif", 12.0);
        (dir, st)
    }

    /// A draft in a temp dir, with history off so the real one is not touched.
    fn draft() -> (tempfile::TempDir, EditorState, PathBuf) {
        let (dir, mut st) = state();
        st.config.history.enabled = false;
        let target = dir.path().join("shots/screenshot-1.png");
        st.draft = Some(Draft::new(target.clone()));
        (dir, st, target)
    }

    #[test]
    fn an_unsaved_capture_is_gone_when_the_editor_closes() {
        let (_dir, mut st, target) = draft();
        assert_eq!(st.title(), "Unsaved screenshot");
        let temp = st.source_png.clone();
        st.drop_draft();
        assert!(!temp.exists() && !target.exists());
        // A saved one stays.
        let (_dir, mut st) = state();
        st.drop_draft();
        assert!(st.source_png.exists());
    }

    #[test]
    fn saving_an_unsaved_capture_keeps_it_in_the_screenshot_folder() {
        let (_dir, mut st, target) = draft();
        let temp = st.source_png.clone();
        // Never over an existing file.
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "mine").unwrap();
        st.save().unwrap();
        let kept = target.with_file_name("screenshot-1-2.png");
        assert_eq!(st.source_png, kept);
        assert!(!temp.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine");
        // The project opens again, and closing deletes nothing.
        assert_eq!(open_document(&kept.with_extension("blitz")).unwrap().source_png, kept);
        st.drop_draft();
        assert!(kept.exists());
    }

    #[test]
    fn exporting_an_unsaved_capture_writes_one_image() {
        let (_dir, mut st, target) = draft();
        st.dirty = true;
        assert_eq!(st.export_draft().unwrap(), target);
        assert!(!st.dirty, "nothing left to ask about on close");
        assert_eq!(st.export_draft().unwrap(), target, "exporting again replaces it");
        st.drop_draft();
        let files: Vec<_> = std::fs::read_dir(target.parent().unwrap()).unwrap().collect();
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn copy_text_reads_the_area_enlarged_and_maps_words_back() {
        let (_dir, mut st) = state();
        // Light text on a dark background arrives dark on light.
        st.source.fill(tiny_skia::Color::BLACK);
        let input = st.ocr_input(Some(RectF { x: 10.0, y: 20.0, w: 50.0, h: 30.0 })).unwrap();
        let png = Pixmap::load_png(&input.path).unwrap();
        std::fs::remove_file(&input.path).unwrap();
        assert_eq!((png.width(), png.height()), (100, 60));
        assert_eq!(&png.data()[..4], &[255, 255, 255, 255]);
        assert_eq!(input.origin, [10.0, 20.0]);
        let r = input.to_source(blitzer_core::geometry::Rect::new(20, 40, 10, 10));
        assert_eq!((r.x, r.y, r.w, r.h), (20.0, 40.0, 5.0, 5.0));
        // No area: the whole image, or the crop.
        st.set_crop(Some(RectF { x: 50.0, y: 0.0, w: 100.0, h: 100.0 }));
        let input = st.ocr_input(None).unwrap();
        std::fs::remove_file(&input.path).unwrap();
        assert_eq!(input.origin, [50.0, 0.0]);
        assert!(st.ocr_input(Some(RectF { x: 5.0, y: 5.0, w: 1.0, h: 1.0 })).is_err());
    }

    #[test]
    fn text_tool_moves_existing_text_instead_of_placing() {
        let (_dir, mut st) = state();
        st.tool = Tool::Text;
        let mut layer = st.place(Tool::Text, Geometry::At([5.0, 5.0])).unwrap();
        if let Shape::Text { text, .. } = &mut layer.shape {
            *text = "Hi".into();
        }
        st.push_layer(layer);
        let id = st.selected.clone().unwrap();
        st.select(None);
        assert_eq!(st.press(7.0, 8.0), Press::Move(id.clone()), "press on the text grabs it");
        assert_eq!(st.selected.as_deref(), Some(id.as_str()));
        st.translate_selected(10.0, 0.0);
        assert!(matches!(st.doc.get(&id).unwrap().shape, Shape::Text { at: [15.0, 5.0], .. }));
        assert_eq!(st.press(190.0, 90.0), Press::Draw, "empty canvas places new text");
        st.tool = Tool::Arrow;
        assert_eq!(st.press(16.0, 8.0), Press::Draw, "drawing tools draw over layers");
        st.tool = Tool::Select;
        assert_eq!(st.press(16.0, 8.0), Press::Move(id.clone()));
        assert_eq!(st.text_at(16.0, 8.0), Some(id.clone()));
        st.begin_text_edit(&id, None);
        st.text_backspace();
        st.text_backspace();
        st.end_text_edit();
        assert!(st.doc.get(&id).is_none(), "emptying the text deletes the layer");
    }

    #[test]
    fn typing_in_place_edits_moves_the_caret_and_undoes_as_one_step() {
        let (_dir, mut st) = state();
        let layer = st.place(Tool::Text, Geometry::At([5.0, 5.0])).unwrap();
        st.begin_new_text(layer);
        let id = st.selected.clone().unwrap();
        st.text_insert("Hllo");
        st.caret_move(-3, 0);
        st.text_insert("a");
        st.caret_line_edge(true);
        st.text_insert("\nWelt");
        st.caret_move(0, -1);
        assert_eq!(st.editing.as_ref().unwrap().caret, 4, "up keeps the column");
        st.text_delete();
        st.text_backspace();
        assert_eq!(st.text_of(&id).as_deref(), Some("Hal\nWelt"));
        let (top, bottom) = st.caret_bar().unwrap();
        assert!(bottom[1] > top[1] && top[0] > 5.0, "caret {top:?}..{bottom:?}");
        assert_eq!(st.caret_at(top[0], top[1] + 1.0), st.editing.as_ref().map(|e| e.caret));
        st.end_text_edit();
        assert!(st.undo());
        assert!(st.doc.get(&id).is_none(), "one undo removes the typed text with its layer");

        // Opening text and leaving it unchanged leaves no undo step.
        let mut layer = st.place(Tool::Text, Geometry::At([5.0, 5.0])).unwrap();
        if let Shape::Text { text, .. } = &mut layer.shape {
            *text = "x".into();
        }
        st.push_layer(layer);
        let id = st.selected.clone().unwrap();
        let steps = st.undo.len();
        st.begin_text_edit(&id, None);
        st.end_text_edit();
        assert_eq!(st.undo.len(), steps);
        // A new text left empty is as if never placed.
        let layer = st.place(Tool::Text, Geometry::At([50.0, 50.0])).unwrap();
        st.begin_new_text(layer);
        st.end_text_edit();
        assert_eq!((st.undo.len(), st.doc.layers.len()), (steps, 1));
    }

    #[test]
    fn bubbles_point_at_the_drag_start_and_grow_with_their_text() {
        let (_dir, mut st) = state();
        let layer = st.place(Tool::Bubble, Geometry::Line([10.0, 90.0], [100.0, 30.0])).unwrap();
        let Shape::Callout { rect, tail, .. } = layer.shape.clone() else { panic!() };
        assert_eq!(tail, [10.0, 90.0]);
        assert!((rect.x + rect.w / 2.0 - 100.0).abs() <= 1.0 && (rect.y + rect.h / 2.0 - 30.0).abs() <= 1.0, "{rect:?}");
        st.begin_new_text(layer);
        let id = st.selected.clone().unwrap();
        st.text_insert("a much longer remark than the placeholder");
        let Shape::Callout { rect: grown, .. } = &st.doc.get(&id).unwrap().shape else { panic!() };
        assert!(grown.w > rect.w);
        // The tail has a handle of its own.
        assert!(handles(&st.doc.get(&id).unwrap().shape).iter().any(|(h, p)| *h == Handle::Tail && *p == [10.0, 90.0]));
        let moved = resized(&st.doc.get(&id).unwrap().shape, Handle::Tail, [0.0, 0.0]);
        assert!(matches!(moved, Shape::Callout { tail: [0.0, 0.0], .. }));
        assert_eq!(Tool::for_shape(&moved), Some(Tool::Bubble));
    }

    /// The bug: with the Magnifier active, dragging the lens just made drew
    /// a second lens instead of moving it.
    #[test]
    fn area_tools_grab_their_own_layers() {
        let (_dir, mut st) = state();
        st.tool = Tool::Magnify;
        let layer = st.place(Tool::Magnify, Geometry::Rect(RectF::new(10.0, 10.0, 60.0, 40.0))).unwrap();
        st.push_layer(layer);
        let id = st.selected.clone().unwrap();
        assert_eq!(st.press(40.0, 30.0), Press::Move(id.clone()), "inside the lens just made");
        st.select(None);
        assert_eq!(st.press(40.0, 30.0), Press::Move(id.clone()), "and any lens later");
        assert_eq!(st.selected.as_deref(), Some(id.as_str()), "grabbing selects, so the handles show");
        assert_eq!(st.press(150.0, 90.0), Press::Draw, "outside one, the tool draws");
        st.tool = Tool::Rect;
        assert_eq!(st.press(40.0, 30.0), Press::Draw, "other tools still draw over it");
    }

    /// The bug: with a drawing tool active, dragging a corner of the shape
    /// just drawn started a new shape instead of resizing it.
    #[test]
    fn handles_of_the_selection_win_over_drawing() {
        let (_dir, mut st) = state();
        st.zoom = 1.0;
        st.tool = Tool::Magnify;
        let layer = st.place(Tool::Magnify, Geometry::Rect(RectF::new(10.0, 10.0, 40.0, 30.0))).unwrap();
        st.push_layer(layer);
        let id = st.selected.clone().unwrap();
        assert_eq!(st.press(51.0, 41.0), Press::Resize(id.clone(), Handle::Corner(3)), "bottom-right corner");
        assert_eq!(st.press(30.0, 25.0), Press::Move(id.clone()), "inside the lens grabs it to move");
        let orig = st.doc.get(&id).unwrap().shape.clone();
        st.resize_selected(&orig, Handle::Corner(3), [90.0, 70.0]);
        assert!(matches!(st.doc.get(&id).unwrap().shape, Shape::Magnify { rect, .. } if rect == RectF::new(10.0, 10.0, 80.0, 60.0)));
        // Past the anchor the rect flips instead of going negative.
        st.resize_selected(&orig, Handle::Corner(3), [0.0, 0.0]);
        assert!(matches!(st.doc.get(&id).unwrap().shape, Shape::Magnify { rect, .. } if rect == RectF::new(0.0, 0.0, 10.0, 10.0)));
        st.select(None);
        assert_eq!(st.press(51.0, 41.0), Press::Draw, "no selection, no handles");
    }

    #[test]
    fn resizing_each_kind() {
        let s = Stroke::new(Color::BLACK, 2.0);
        // Lines move the grabbed end only.
        let line = Shape::Arrow { from: [0.0, 0.0], to: [10.0, 10.0], stroke: s.clone(), head: Default::default(), head_size: 1.0 };
        assert_eq!(handles(&line).len(), 2);
        assert!(matches!(resized(&line, Handle::End(1), [30.0, 5.0]), Shape::Arrow { from: [0.0, 0.0], to: [30.0, 5.0], .. }));
        // Top-left corner keeps the bottom-right in place.
        let rect = Shape::Rect { rect: RectF::new(10.0, 10.0, 20.0, 20.0), stroke: s.clone(), fill: None, radius: 0.0 };
        assert!(matches!(resized(&rect, Handle::Corner(0), [0.0, 5.0]), Shape::Rect { rect, .. } if rect == RectF::new(0.0, 5.0, 30.0, 25.0)));
        // Strokes scale with their box.
        let path = Shape::Freehand { points: vec![[0.0, 0.0], [10.0, 5.0], [20.0, 10.0]], stroke: s };
        let Shape::Freehand { points, .. } = resized(&path, Handle::Corner(3), [40.0, 20.0]) else { unreachable!() };
        assert_eq!(points, vec![[0.0, 0.0], [20.0, 10.0], [40.0, 20.0]]);
        // A step grows about the fixed corner.
        let step = Shape::Step { at: [20.0, 20.0], n: 1, size: 20.0, fill: Color::BLACK, text: Color::WHITE };
        let Shape::Step { at, size, .. } = resized(&step, Handle::Corner(3), [50.0, 50.0]) else { unreachable!() };
        assert_eq!((size, at), (40.0, [30.0, 30.0]), "top-left stays at (10, 10)");
    }

    #[test]
    fn panel_edits_target_layer_or_template() {
        let (_dir, mut st) = state();
        let set_width = |w: f32| {
            move |l: &mut Layer| {
                if let Shape::Arrow { stroke, .. } = &mut l.shape {
                    stroke.width = w;
                }
            }
        };
        assert_eq!(st.target(), Some(Target::Template(Tool::Arrow)));
        st.edit("width", set_width(9.0));
        assert!(!st.can_undo(), "template edits are not document changes");
        let layer = st.place(Tool::Arrow, Geometry::Line([0.0, 0.0], [20.0, 20.0])).unwrap();
        assert!(matches!(&layer.shape, Shape::Arrow { stroke, .. } if stroke.width == 9.0));
        st.push_layer(layer);
        let id = st.selected.clone().unwrap();
        assert_eq!(st.target(), Some(Target::Layer(id.clone())));
        let undo_before = st.undo.len();
        st.edit("width", set_width(10.0));
        st.edit("width", set_width(11.0));
        assert_eq!(st.undo.len(), undo_before + 1, "one undo step per field");
        st.edit("outline", |l| l.outline = Some(Default::default()));
        assert_eq!(st.undo.len(), undo_before + 2);
        assert!(st.templates.get(Tool::Arrow).unwrap().outline.is_some(), "layer edits update the template");
        st.undo();
        assert!(st.doc.get(&id).unwrap().outline.is_none());
        assert!(matches!(&st.doc.get(&id).unwrap().shape, Shape::Arrow { stroke, .. } if stroke.width == 11.0));
    }

    #[test]
    fn steps_number_themselves() {
        let (_dir, mut st) = state();
        for expected in 1..=2 {
            let layer = st.place(Tool::Step, Geometry::At([10.0, 10.0])).unwrap();
            assert!(matches!(layer.shape, Shape::Step { n, .. } if n == expected));
            st.push_layer(layer);
        }
    }

    #[test]
    fn contrast_and_paths() {
        assert_eq!(contrast_text(Color::WHITE), Color::BLACK);
        assert_eq!(contrast_text(Color::rgb(0x20, 0x20, 0x20)), Color::WHITE);
        assert_eq!(annotated_path(Path::new("/tmp/shot.png")), PathBuf::from("/tmp/shot-annotated.png"));
        assert_eq!(Tool::from_key('R'), Some(Tool::Rect));
        assert_eq!(Tool::from_key('q'), None);
    }
}
