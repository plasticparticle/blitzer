//! Editor state: the document, the source pixels, undo/redo, selection and
//! the current tool settings. Toolkit-free; shared with GTK closures through
//! `Rc<RefCell<EditorState>>`.

use anyhow::{anyhow, Context, Result};
use blitzer_annotate::{render, Color, Document, Font, RectF, RenderOptions, SampleMode, Shape, Stroke, TextBox};
use blitzer_core::config::Config;
use blitzer_core::theme::Palette;
use std::path::{Path, PathBuf};
use tiny_skia::Pixmap;

/// Maximum number of undo snapshots kept.
const UNDO_CAP: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Freehand,
    Highlighter,
    Text,
    Step,
    Blur,
    Pixelate,
    FillRemove,
    Spotlight,
    Crop,
}

impl Tool {
    pub const ALL: [Tool; 14] = [
        Tool::Select,
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Freehand,
        Tool::Highlighter,
        Tool::Text,
        Tool::Step,
        Tool::Blur,
        Tool::Pixelate,
        Tool::FillRemove,
        Tool::Spotlight,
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
            Tool::Step => "Step number",
            Tool::Blur => "Blur",
            Tool::Pixelate => "Pixelate",
            Tool::FillRemove => "Fill / remove",
            Tool::Spotlight => "Spotlight",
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
            Tool::Step => 's',
            Tool::Blur => 'b',
            Tool::Pixelate => 'x',
            Tool::FillRemove => 'f',
            Tool::Spotlight => 'o',
            Tool::Crop => 'c',
        }
    }

    pub fn short(self) -> String {
        self.key().to_ascii_uppercase().to_string()
    }

    /// Candidate Adwaita icon name; the window checks the icon theme and falls
    /// back to [`Tool::short`] when it is missing.
    pub fn icon(self) -> Option<&'static str> {
        match self {
            Tool::Select => Some("input-mouse-symbolic"),
            Tool::Arrow => Some("go-next-symbolic"),
            Tool::Line => None,
            Tool::Rect => Some("checkbox-symbolic"),
            Tool::Ellipse => Some("radio-symbolic"),
            Tool::Freehand => Some("document-edit-symbolic"),
            Tool::Highlighter => None,
            Tool::Text => Some("insert-text-symbolic"),
            Tool::Step => Some("view-list-ordered-symbolic"),
            Tool::Blur => Some("weather-fog-symbolic"),
            Tool::Pixelate => Some("view-app-grid-symbolic"),
            Tool::FillRemove => Some("edit-clear-symbolic"),
            Tool::Spotlight => Some("display-brightness-symbolic"),
            Tool::Crop => Some("image-crop-symbolic"),
        }
    }

    pub fn from_key(c: char) -> Option<Tool> {
        Tool::ALL.iter().copied().find(|t| t.key() == c.to_ascii_lowercase())
    }

    /// Tools whose gesture is a rectangle drag.
    pub fn is_rect_drag(self) -> bool {
        matches!(self, Tool::Rect | Tool::Ellipse | Tool::Blur | Tool::Pixelate | Tool::FillRemove | Tool::Spotlight | Tool::Crop)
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
    pub color: Color,
    pub stroke_width: f32,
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
}

impl EditorState {
    pub fn new(opened: Opened, config: Config, palette: Palette, compat: bool) -> Result<Self> {
        let source = Pixmap::load_png(&opened.source_png).map_err(|e| anyhow!("cannot decode {}: {e}", opened.source_png.display()))?;
        let color = config.editor.colors.iter().find_map(|s| palette.resolve(s)).map(core_color).unwrap_or(Color::rgb(0xff, 0x55, 0x55));
        let stroke_width = config.editor.stroke_width.clamp(1.0, 40.0);
        Ok(EditorState {
            doc: opened.doc,
            source,
            source_png: opened.source_png,
            blitz_path: opened.blitz_path,
            config,
            palette,
            compat,
            tool: Tool::Arrow,
            color,
            stroke_width,
            selected: None,
            dirty: false,
            zoom: 1.0,
            fit_pending: true,
            generation: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            preview_cache: None,
        })
    }

    /// Window title: file name plus a dirty marker.
    pub fn title(&self) -> String {
        let name = self.source_png.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "blitzer".into());
        if self.dirty {
            format!("{name} •")
        } else {
            name
        }
    }

    /// Colour swatches from the config, resolved through the palette.
    pub fn swatches(&self) -> Vec<Color> {
        let mut out: Vec<Color> = self.config.editor.colors.iter().filter_map(|s| self.palette.resolve(s)).map(core_color).collect();
        if out.is_empty() {
            out.push(Color::rgb(0xff, 0x55, 0x55));
        }
        out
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
        self.selected = self.doc.hit_test(x, y).map(|l| l.id.clone());
        self.selected.is_some()
    }

    pub fn translate_selected(&mut self, dx: f32, dy: f32) {
        if let Some(id) = self.selected.clone() {
            if let Some(layer) = self.doc.get_mut(&id) {
                layer.translate(dx, dy);
                self.invalidate();
            }
        }
    }

    pub fn push_shape(&mut self, shape: Shape) {
        self.begin_change();
        let id = self.doc.push(shape);
        self.selected = Some(id);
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
        self.selected = None;
    }

    /// Current colour for new shapes; also recolours the selected layer.
    pub fn set_color(&mut self, c: Color) {
        self.color = c;
        if let Some(id) = self.selected.clone() {
            let changed = self.doc.get(&id).map(|l| layer_color(&l.shape) != Some(c)).unwrap_or(false);
            if changed {
                self.begin_change();
                if let Some(layer) = self.doc.get_mut(&id) {
                    apply_color(&mut layer.shape, c);
                }
            }
        }
    }

    /// Current stroke width for new shapes; also restrokes the selected layer.
    pub fn set_stroke_width(&mut self, w: f32) {
        let w = w.clamp(1.0, 40.0);
        self.stroke_width = w;
        if let Some(id) = self.selected.clone() {
            let changed = self.doc.get(&id).map(|l| layer_width(&l.shape).map(|cur| (cur - w).abs() > 0.01).unwrap_or(false)).unwrap_or(false);
            if changed {
                self.begin_change();
                if let Some(layer) = self.doc.get_mut(&id) {
                    apply_width(&mut layer.shape, w);
                }
            }
        }
    }

    pub fn stroke(&self) -> Stroke {
        Stroke::new(self.color, self.stroke_width)
    }

    pub fn highlighter_width(&self) -> f32 {
        (self.stroke_width * 4.0).clamp(12.0, 48.0)
    }

    // ----- shape factories (tool → Shape) ------------------------------

    pub fn rect_shape(&self, tool: Tool, rect: RectF) -> Option<Shape> {
        Some(match tool {
            Tool::Rect => Shape::Rect { rect, stroke: self.stroke(), fill: None, radius: 0.0 },
            Tool::Ellipse => Shape::Ellipse { rect, stroke: self.stroke(), fill: None },
            Tool::Blur => Shape::Blur { rect, radius: 12 },
            Tool::Pixelate => Shape::Pixelate { rect, block: 12 },
            Tool::FillRemove => Shape::FillRemove { rect, sample: SampleMode::Edges, color: None },
            Tool::Spotlight => Shape::Spotlight { rect, dim: Color::rgba(0, 0, 0, 0x99), radius: 0.0 },
            _ => return None,
        })
    }

    pub fn line_shape(&self, tool: Tool, from: [f32; 2], to: [f32; 2]) -> Option<Shape> {
        Some(match tool {
            Tool::Line => Shape::Line { from, to, stroke: self.stroke() },
            Tool::Arrow => Shape::Arrow { from, to, stroke: self.stroke(), head: Default::default() },
            _ => return None,
        })
    }

    pub fn path_shape(&self, tool: Tool, points: Vec<[f32; 2]>) -> Option<Shape> {
        Some(match tool {
            Tool::Freehand => Shape::Freehand { points, stroke: self.stroke() },
            Tool::Highlighter => Shape::Highlighter { points, color: self.color.with_alpha(0x90), width: self.highlighter_width() },
            _ => return None,
        })
    }

    pub fn text_shape(&self, at: [f32; 2], text: String) -> Shape {
        let font = Font { family: self.config.editor.font_family.clone(), size: self.config.editor.font_size.max(4.0), weight: 700, italic: false };
        Shape::Text { at, text, font, color: self.color, text_box: Some(TextBox::default()) }
    }

    pub fn step_shape(&self, at: [f32; 2]) -> Shape {
        let size = (self.stroke_width * 7.0).clamp(24.0, 64.0);
        Shape::Step { at, n: self.doc.next_step(), size, fill: self.color, text: contrast_text(self.color) }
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
    pub fn export(&mut self) -> Result<PathBuf> {
        let out = if self.export_mode() == "overwrite" { self.prepare_overwrite()? } else { annotated_path(&self.source_png) };
        let pm = self.render_full()?;
        pm.save_png(&out).map_err(|e| anyhow!("cannot write {}: {e}", out.display()))?;
        if self.config.editor.copy_on_export {
            blitzer_core::clipboard::copy_file(&out, "image/png").map_err(|e| anyhow!("clipboard: {e}"))?;
        }
        let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        blitzer_core::notify::notify(blitzer_core::NOTIFY_CAPTURED, Some(&name), Some(&out));
        Ok(out)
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

fn layer_color(shape: &Shape) -> Option<Color> {
    match shape {
        Shape::Rect { stroke, .. } | Shape::Ellipse { stroke, .. } | Shape::Line { stroke, .. } | Shape::Arrow { stroke, .. } | Shape::Freehand { stroke, .. } | Shape::Callout { stroke, .. } => {
            Some(stroke.color)
        }
        Shape::Highlighter { color, .. } | Shape::Text { color, .. } => Some(*color),
        Shape::Step { fill, .. } => Some(*fill),
        Shape::FillRemove { color, .. } => *color,
        Shape::Blur { .. } | Shape::Pixelate { .. } | Shape::Image { .. } | Shape::Spotlight { .. } => None,
    }
}

fn apply_color(shape: &mut Shape, c: Color) {
    match shape {
        Shape::Rect { stroke, .. } | Shape::Ellipse { stroke, .. } | Shape::Line { stroke, .. } | Shape::Arrow { stroke, .. } | Shape::Freehand { stroke, .. } | Shape::Callout { stroke, .. } => {
            stroke.color = c
        }
        Shape::Highlighter { color, .. } => *color = c.with_alpha(0x90),
        Shape::Text { color, .. } => *color = c,
        Shape::Step { fill, text, .. } => {
            *fill = c;
            *text = contrast_text(c);
        }
        Shape::FillRemove { .. } | Shape::Blur { .. } | Shape::Pixelate { .. } | Shape::Image { .. } | Shape::Spotlight { .. } => {}
    }
}

fn layer_width(shape: &Shape) -> Option<f32> {
    match shape {
        Shape::Rect { stroke, .. } | Shape::Ellipse { stroke, .. } | Shape::Line { stroke, .. } | Shape::Arrow { stroke, .. } | Shape::Freehand { stroke, .. } | Shape::Callout { stroke, .. } => {
            Some(stroke.width)
        }
        Shape::Highlighter { width, .. } => Some(*width),
        Shape::Step { size, .. } => Some(*size),
        _ => None,
    }
}

fn apply_width(shape: &mut Shape, w: f32) {
    match shape {
        Shape::Rect { stroke, .. } | Shape::Ellipse { stroke, .. } | Shape::Line { stroke, .. } | Shape::Arrow { stroke, .. } | Shape::Freehand { stroke, .. } | Shape::Callout { stroke, .. } => {
            stroke.width = w
        }
        Shape::Highlighter { width, .. } => *width = (w * 4.0).clamp(12.0, 48.0),
        Shape::Step { size, .. } => *size = (w * 7.0).clamp(24.0, 64.0),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_and_paths() {
        assert_eq!(contrast_text(Color::WHITE), Color::BLACK);
        assert_eq!(contrast_text(Color::rgb(0x20, 0x20, 0x20)), Color::WHITE);
        assert_eq!(annotated_path(Path::new("/tmp/shot.png")), PathBuf::from("/tmp/shot-annotated.png"));
        assert_eq!(Tool::from_key('R'), Some(Tool::Rect));
        assert_eq!(Tool::from_key('q'), None);
    }
}
