//! `.blitz` document model. Sidecar JSON next to the source image.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// RGBA colour, straight (non-premultiplied) alpha.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for Color {
    fn default() -> Self {
        Color::BLACK
    }
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub fn parse(s: &str) -> Option<Color> {
        let hex = s.trim().strip_prefix('#')?;
        let v = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        match hex.len() {
            6 => Some(Color::rgb(v(0)?, v(2)?, v(4)?)),
            8 => Some(Color::rgba(v(0)?, v(2)?, v(4)?, v(6)?)),
            3 => {
                let d = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|x| x * 17);
                Some(Color::rgb(d(0)?, d(1)?, d(2)?))
            }
            _ => None,
        }
    }
    pub fn to_hex(&self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
    pub fn with_alpha(self, a: u8) -> Color {
        Color { a, ..self }
    }
    pub fn to_skia(&self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(self.r, self.g, self.b, self.a)
    }
}

impl TryFrom<String> for Color {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Color::parse(&s).ok_or_else(|| format!("invalid colour `{s}`"))
    }
}
impl From<Color> for String {
    fn from(c: Color) -> String {
        c.to_hex()
    }
}

/// Float rectangle in source-image pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        RectF { x, y, w, h }
    }
    pub fn from_corners(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        RectF { x: x0.min(x1), y: y0.min(y1), w: (x1 - x0).abs(), h: (y1 - y0).abs() }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px <= self.right() && py <= self.bottom()
    }
    pub fn inflate(&self, d: f32) -> RectF {
        RectF::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
    }
    pub fn union(&self, o: &RectF) -> RectF {
        RectF::from_corners(self.x.min(o.x), self.y.min(o.y), self.right().max(o.right()), self.bottom().max(o.bottom()))
    }
    pub fn to_skia(&self) -> Option<tiny_skia::Rect> {
        tiny_skia::Rect::from_xywh(self.x, self.y, self.w.max(0.01), self.h.max(0.01))
    }
    /// Clamp to integer pixel bounds inside `w × h`.
    pub fn clamp_to(&self, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
        let x0 = self.x.floor().max(0.0) as u32;
        let y0 = self.y.floor().max(0.0) as u32;
        let x1 = (self.right().ceil().max(0.0) as u32).min(w);
        let y1 = (self.bottom().ceil().max(0.0) as u32).min(h);
        if x1 > x0 && y1 > y0 {
            Some((x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stroke {
    pub color: Color,
    pub width: f32,
    /// Dash pattern in px, empty = solid.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dash: Vec<f32>,
}
impl Default for Stroke {
    fn default() -> Self {
        Stroke { color: Color::rgb(0xff, 0x55, 0x55), width: 6.0, dash: vec![] }
    }
}
impl Stroke {
    pub fn new(color: Color, width: f32) -> Self {
        Stroke { color, width, dash: vec![] }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ArrowHead {
    #[default]
    Filled,
    Open,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Font {
    pub family: String,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
}
impl Default for Font {
    fn default() -> Self {
        Font { family: "sans-serif".into(), size: 28.0, weight: 700, italic: false }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextBox {
    pub fill: Color,
    pub radius: f32,
    pub padding: f32,
}
impl Default for TextBox {
    fn default() -> Self {
        TextBox { fill: Color::rgba(0, 0, 0, 0xaa), radius: 6.0, padding: 8.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SampleMode {
    /// Median of the pixels along the rectangle's edge.
    #[default]
    Edges,
    /// Median of the whole rectangle.
    Inside,
    /// Explicit colour.
    Color,
}

/// Outline of a magnifier lens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LensShape {
    #[default]
    Square,
    Circle,
}

/// Ceilings the renderer applies to values read from a `.blitz` file. A
/// project is a document someone can send you: without these, a padding or
/// blur of a few million asks for gigabytes and takes the editor down.
pub mod limits {
    /// Canvas padding per side, px.
    pub const PADDING: f32 = 2048.0;
    /// Blur radius of a shadow or a blur layer, px.
    pub const BLUR: u32 = 256;
    /// Outline width, px.
    pub const OUTLINE: f32 = 128.0;
    /// Shadow offset per axis, px.
    pub const OFFSET: f32 = 1024.0;
    /// Font size, px.
    pub const FONT_SIZE: f32 = 2048.0;
}

/// Look of a callout: the body around its text and how it points at `tail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BubbleStyle {
    /// Rounded box with a pointed tail.
    #[default]
    Speech,
    /// Comic oval with a pointed tail.
    Oval,
    /// Cloud trailing off in shrinking circles.
    Thought,
    /// Spiky burst for loud remarks.
    Shout,
    /// Square-ish label box with an arrow to the point.
    Box,
    /// Bare text with an arrow, in the bubble colour.
    Label,
}

impl BubbleStyle {
    pub const ALL: [BubbleStyle; 6] = [BubbleStyle::Speech, BubbleStyle::Oval, BubbleStyle::Thought, BubbleStyle::Shout, BubbleStyle::Box, BubbleStyle::Label];

    pub fn label(self) -> &'static str {
        match self {
            BubbleStyle::Speech => "Speech bubble",
            BubbleStyle::Oval => "Oval speech bubble",
            BubbleStyle::Thought => "Thought bubble",
            BubbleStyle::Shout => "Shout",
            BubbleStyle::Box => "Text box with arrow",
            BubbleStyle::Label => "Arrow with text",
        }
    }
}

/// Text a bubble measures when it has none yet, so a fresh bubble has room.
pub const BUBBLE_PLACEHOLDER: &str = "Text";

/// Body size that fits `text` in a bubble of `style`.
pub fn bubble_size(style: BubbleStyle, font: &Font, text: &str) -> (f32, f32) {
    let shown = if text.trim().is_empty() { BUBBLE_PLACEHOLDER } else { text };
    let (tw, th) = crate::text::measure(font, shown);
    let pad = (font.size * 0.55).max(6.0);
    let (w, h) = match style {
        BubbleStyle::Speech | BubbleStyle::Box => (tw + 2.0 * pad, th + 1.4 * pad),
        BubbleStyle::Label => (tw + 0.6 * pad, th + 0.4 * pad),
        // An ellipse holds a rectangle √2 times smaller than itself.
        BubbleStyle::Oval => ((tw + pad) * 1.45, (th + pad) * 1.45),
        BubbleStyle::Thought => ((tw + pad) * 1.45 + font.size * 1.2, (th + pad) * 1.45 + font.size * 1.2),
        BubbleStyle::Shout => ((tw + pad) * 1.9, (th + pad) * 2.1),
    };
    (w.ceil(), h.ceil())
}

/// Width of the arrow a box or label bubble points with.
pub fn bubble_arrow_width(font: &Font) -> f32 {
    (font.size / 7.0).clamp(2.0, 10.0)
}

/// One annotation. Coordinates are source-image pixels, independent of crop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Shape {
    Rect {
        rect: RectF,
        #[serde(default)]
        stroke: Stroke,
        #[serde(default)]
        fill: Option<Color>,
        #[serde(default)]
        radius: f32,
    },
    Ellipse {
        rect: RectF,
        #[serde(default)]
        stroke: Stroke,
        #[serde(default)]
        fill: Option<Color>,
    },
    Line {
        from: [f32; 2],
        to: [f32; 2],
        #[serde(default)]
        stroke: Stroke,
    },
    Arrow {
        from: [f32; 2],
        to: [f32; 2],
        #[serde(default)]
        stroke: Stroke,
        #[serde(default)]
        head: ArrowHead,
        /// Head length and width relative to the default for the stroke width.
        #[serde(default = "one", skip_serializing_if = "is_one")]
        head_size: f32,
    },
    Freehand {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        stroke: Stroke,
    },
    Highlighter {
        points: Vec<[f32; 2]>,
        #[serde(default = "default_hl_color")]
        color: Color,
        #[serde(default = "default_hl_width")]
        width: f32,
    },
    Text {
        at: [f32; 2],
        text: String,
        #[serde(default)]
        font: Font,
        #[serde(default = "default_text_color")]
        color: Color,
        #[serde(default, rename = "box")]
        text_box: Option<TextBox>,
    },
    Callout {
        rect: RectF,
        tail: [f32; 2],
        text: String,
        #[serde(default)]
        font: Font,
        #[serde(default = "default_text_color")]
        color: Color,
        #[serde(default = "default_callout_fill")]
        fill: Color,
        #[serde(default)]
        stroke: Stroke,
        #[serde(default)]
        style: BubbleStyle,
    },
    Step {
        at: [f32; 2],
        n: u32,
        #[serde(default = "default_step_size")]
        size: f32,
        #[serde(default = "default_step_fill")]
        fill: Color,
        #[serde(default = "default_text_color")]
        text: Color,
    },
    Blur {
        rect: RectF,
        #[serde(default = "default_blur_radius")]
        radius: u32,
    },
    Pixelate {
        rect: RectF,
        #[serde(default = "default_block")]
        block: u32,
    },
    FillRemove {
        rect: RectF,
        #[serde(default)]
        sample: SampleMode,
        #[serde(default)]
        color: Option<Color>,
    },
    Image {
        rect: RectF,
        path: PathBuf,
        #[serde(default = "one")]
        opacity: f32,
    },
    Spotlight {
        rect: RectF,
        #[serde(default = "default_dim")]
        dim: Color,
        #[serde(default)]
        radius: f32,
    },
    /// A lens over `rect` showing the middle of that area enlarged `zoom`
    /// times, so the marked spot appears magnified in place.
    Magnify {
        rect: RectF,
        #[serde(default)]
        lens: LensShape,
        #[serde(default = "default_zoom")]
        zoom: f32,
        #[serde(default = "default_lens_border")]
        border: Stroke,
    },
}

fn default_hl_color() -> Color {
    Color::rgba(0xf1, 0xfa, 0x8c, 0x90)
}
fn default_hl_width() -> f32 {
    24.0
}
fn default_text_color() -> Color {
    Color::WHITE
}
fn default_callout_fill() -> Color {
    Color::rgb(0xff, 0x55, 0x55)
}
fn default_step_size() -> f32 {
    40.0
}
fn default_step_fill() -> Color {
    Color::rgb(0xff, 0x55, 0x55)
}
fn default_blur_radius() -> u32 {
    12
}
fn default_block() -> u32 {
    12
}
fn default_zoom() -> f32 {
    2.0
}
/// Zoom range the renderer honours.
pub const ZOOM_RANGE: (f32, f32) = (1.0, 16.0);
fn default_lens_border() -> Stroke {
    Stroke::new(Color::WHITE, 4.0)
}
fn default_dim() -> Color {
    Color::rgba(0, 0, 0, 0x99)
}
fn one() -> f32 {
    1.0
}
fn is_one(v: &f32) -> bool {
    (*v - 1.0).abs() < f32::EPSILON
}
fn yes() -> bool {
    true
}

/// Contour drawn around a layer's rendered silhouette, beneath it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Outline {
    pub color: Color,
    pub width: f32,
}
impl Default for Outline {
    fn default() -> Self {
        Outline { color: Color::WHITE, width: 3.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: String,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    /// Outline and drop shadow apply to every vector layer the same way (see
    /// [`Shape::supports_style`]); pixel effects ignore them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Outline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    #[serde(flatten)]
    pub shape: Shape,
}

/// A layer as stored: known shapes are typed, unknown kinds are kept verbatim
/// so newer files survive a round-trip through an older blitzer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StoredLayer {
    Known(Layer),
    Unknown(serde_json::Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Border {
    pub width: f32,
    pub color: Color,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shadow {
    pub blur: u32,
    pub offset: [f32; 2],
    pub color: Color,
}
impl Default for Shadow {
    fn default() -> Self {
        Shadow { blur: 24, offset: [0.0, 8.0], color: Color::rgba(0, 0, 0, 0x80) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Canvas {
    pub crop: Option<RectF>,
    /// Background behind padding/rounded corners; `None` = transparent.
    pub background: Option<Color>,
    pub border: Border,
    pub shadow: Option<Shadow>,
    pub padding: f32,
    pub radius: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Source {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub blitz: u32,
    pub source: Source,
    #[serde(default)]
    pub canvas: Canvas,
    #[serde(default)]
    pub layers: Vec<StoredLayer>,
    /// Free-form metadata (app, title, geometry) copied from the capture.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub meta: serde_json::Map<String, serde_json::Value>,
}

impl Document {
    pub fn new(source_path: impl Into<PathBuf>, width: u32, height: u32) -> Self {
        Document { blitz: crate::BLITZ_VERSION, source: Source { path: source_path.into(), sha256: None, width, height }, canvas: Canvas::default(), layers: vec![], meta: Default::default() }
    }

    /// Creates a document for an existing PNG, recording its hash.
    pub fn for_image(image: &Path) -> anyhow::Result<Self> {
        let (w, h) = png_dimensions(image)?;
        let mut d = Document::new(image.file_name().map(PathBuf::from).unwrap_or_else(|| image.to_path_buf()), w, h);
        d.source.sha256 = Some(sha256_file(image)?);
        Ok(d)
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let d: Document = serde_json::from_str(&text)?;
        if d.blitz > crate::BLITZ_VERSION {
            log::warn!("{}: format version {} is newer than supported {}", path.display(), d.blitz, crate::BLITZ_VERSION);
        }
        Ok(d)
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// Resolves the source image path relative to the `.blitz` file.
    pub fn source_path(&self, blitz_path: &Path) -> PathBuf {
        if self.source.path.is_absolute() {
            self.source.path.clone()
        } else {
            blitz_path.parent().unwrap_or(Path::new(".")).join(&self.source.path)
        }
    }

    /// Whether the referenced source still has the recorded hash.
    pub fn source_matches(&self, blitz_path: &Path) -> Option<bool> {
        let sha = self.source.sha256.as_ref()?;
        let actual = sha256_file(&self.source_path(blitz_path)).ok()?;
        Some(&actual == sha)
    }

    pub fn known_layers(&self) -> impl DoubleEndedIterator<Item = &Layer> {
        self.layers.iter().filter_map(|l| match l {
            StoredLayer::Known(l) => Some(l),
            _ => None,
        })
    }
    pub fn known_layers_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut Layer> {
        self.layers.iter_mut().filter_map(|l| match l {
            StoredLayer::Known(l) => Some(l),
            _ => None,
        })
    }

    pub fn push(&mut self, shape: Shape) -> String {
        self.push_layer(Layer::new(shape))
    }

    /// Appends a layer (style included) under a fresh id; returns the id.
    pub fn push_layer(&mut self, mut layer: Layer) -> String {
        let id = self.next_id();
        layer.id = id.clone();
        self.layers.push(StoredLayer::Known(layer));
        id
    }

    pub fn next_id(&self) -> String {
        let ids = self.layers.iter().filter_map(|l| match l {
            StoredLayer::Known(k) => Some(k.id.clone()),
            StoredLayer::Unknown(v) => v.get("id").and_then(|i| i.as_str()).map(str::to_string),
        });
        let max = ids.filter_map(|id| id.strip_prefix('l').and_then(|n| n.parse::<u64>().ok())).max().unwrap_or(0);
        format!("l{}", max + 1)
    }

    /// Next step number for the Step tool.
    pub fn next_step(&self) -> u32 {
        self.known_layers().filter_map(|l| if let Shape::Step { n, .. } = &l.shape { Some(*n) } else { None }).max().unwrap_or(0) + 1
    }

    pub fn remove(&mut self, id: &str) -> Option<Layer> {
        let idx = self.layers.iter().position(|l| matches!(l, StoredLayer::Known(k) if k.id == id))?;
        match self.layers.remove(idx) {
            StoredLayer::Known(l) => Some(l),
            _ => None,
        }
    }

    pub fn get(&self, id: &str) -> Option<&Layer> {
        self.known_layers().find(|l| l.id == id)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Layer> {
        self.known_layers_mut().find(|l| l.id == id)
    }

    /// Topmost visible layer whose bounds contain the point.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&Layer> {
        self.known_layers().rev().find(|l| l.visible && !l.locked && l.bounds().inflate(6.0).contains(x, y))
    }

    /// Output size after crop and padding.
    pub fn output_size(&self) -> (u32, u32) {
        let crop = self.canvas.crop.unwrap_or(RectF::new(0.0, 0.0, self.source.width as f32, self.source.height as f32));
        let pad = if self.canvas.padding.is_finite() { self.canvas.padding.clamp(0.0, limits::PADDING).round() * 2.0 } else { 0.0 };
        ((crop.w + pad).round().max(1.0) as u32, (crop.h + pad).round().max(1.0) as u32)
    }
}

impl Layer {
    /// An unstyled, visible layer; the id is assigned by [`Document::push_layer`].
    pub fn new(shape: Shape) -> Self {
        Layer { id: String::new(), visible: true, locked: false, outline: None, shadow: None, shape }
    }
    /// Axis-aligned bounds in source coordinates (stroke width and outline
    /// included, drop shadow excluded).
    pub fn bounds(&self) -> RectF {
        let outline = match (&self.outline, self.shape.supports_style()) {
            (Some(o), true) => o.width.max(0.0),
            _ => 0.0,
        };
        self.shape.bounds().inflate(outline)
    }
    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.shape.translate(dx, dy);
    }
}

fn pts_bounds(points: &[[f32; 2]], pad: f32) -> RectF {
    let mut r: Option<RectF> = None;
    for p in points {
        let pr = RectF::new(p[0], p[1], 0.0, 0.0);
        r = Some(r.map(|a| a.union(&pr)).unwrap_or(pr));
    }
    r.unwrap_or_default().inflate(pad)
}

impl Shape {
    pub fn bounds(&self) -> RectF {
        match self {
            Shape::Rect { rect, stroke, .. } | Shape::Ellipse { rect, stroke, .. } => rect.inflate(stroke.width / 2.0),
            Shape::Line { from, to, stroke } => pts_bounds(&[*from, *to], stroke.width * 2.0),
            Shape::Arrow { from, to, stroke, head_size, .. } => pts_bounds(&[*from, *to], stroke.width * 2.2 * head_size.max(1.0)),
            Shape::Freehand { points, stroke } => pts_bounds(points, stroke.width / 2.0),
            Shape::Highlighter { points, width, .. } => pts_bounds(points, width / 2.0),
            Shape::Text { at, text, font, text_box, .. } => {
                let (w, h) = crate::text::measure(font, text);
                let p = text_box.as_ref().map(|b| b.padding).unwrap_or(0.0);
                RectF::new(at[0] - p, at[1] - p, w + 2.0 * p, h + 2.0 * p)
            }
            Shape::Callout { rect, tail, stroke, font, .. } => {
                let reach = stroke.width.max(0.0) + bubble_arrow_width(font) * 2.5 + 1.0;
                rect.union(&RectF::new(tail[0], tail[1], 0.0, 0.0)).inflate(reach)
            }
            Shape::Step { at, size, .. } => RectF::new(at[0] - size / 2.0, at[1] - size / 2.0, *size, *size),
            Shape::Blur { rect, .. } | Shape::Pixelate { rect, .. } | Shape::FillRemove { rect, .. } | Shape::Image { rect, .. } | Shape::Spotlight { rect, .. } => *rect,
            Shape::Magnify { rect, border, .. } => rect.inflate(border.width.max(0.0) / 2.0),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        let mv = |p: &mut [f32; 2]| {
            p[0] += dx;
            p[1] += dy;
        };
        match self {
            Shape::Rect { rect, .. }
            | Shape::Ellipse { rect, .. }
            | Shape::Blur { rect, .. }
            | Shape::Pixelate { rect, .. }
            | Shape::FillRemove { rect, .. }
            | Shape::Image { rect, .. }
            | Shape::Spotlight { rect, .. }
            | Shape::Magnify { rect, .. } => rect.translate(dx, dy),
            Shape::Line { from, to, .. } | Shape::Arrow { from, to, .. } => {
                mv(from);
                mv(to);
            }
            Shape::Freehand { points, .. } | Shape::Highlighter { points, .. } => points.iter_mut().for_each(mv),
            Shape::Text { at, .. } | Shape::Step { at, .. } => mv(at),
            Shape::Callout { rect, tail, .. } => {
                rect.translate(dx, dy);
                mv(tail);
            }
        }
    }

    /// Whether outline and drop shadow apply: vector layers drawn with normal
    /// blending. Pixel effects, the spotlight, images and the multiply-blended
    /// highlighter do not take them.
    pub fn supports_style(&self) -> bool {
        !matches!(self, Shape::Blur { .. } | Shape::Pixelate { .. } | Shape::FillRemove { .. } | Shape::Spotlight { .. } | Shape::Image { .. } | Shape::Highlighter { .. })
    }

    /// Effects that rewrite source pixels (order-sensitive).
    pub fn is_pixel_effect(&self) -> bool {
        matches!(self, Shape::Blur { .. } | Shape::Pixelate { .. } | Shape::FillRemove { .. })
    }

    /// Top-left of the text a text or callout layer draws, and that text.
    /// The editor puts its caret relative to this.
    pub fn text_origin(&self) -> Option<([f32; 2], &str, &Font)> {
        match self {
            Shape::Text { at, text, font, .. } => Some((*at, text, font)),
            Shape::Callout { rect, text, font, .. } => {
                let (tw, th) = crate::text::measure(font, text);
                let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                Some(([(cx - tw / 2.0).round(), (cy - th / 2.0).round()], text, font))
            }
            _ => None,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Shape::Rect { .. } => "rect",
            Shape::Ellipse { .. } => "ellipse",
            Shape::Line { .. } => "line",
            Shape::Arrow { .. } => "arrow",
            Shape::Freehand { .. } => "freehand",
            Shape::Highlighter { .. } => "highlighter",
            Shape::Text { .. } => "text",
            Shape::Callout { .. } => "callout",
            Shape::Step { .. } => "step",
            Shape::Blur { .. } => "blur",
            Shape::Pixelate { .. } => "pixelate",
            Shape::FillRemove { .. } => "fill-remove",
            Shape::Image { .. } => "image",
            Shape::Spotlight { .. } => "spotlight",
            Shape::Magnify { .. } => "magnify",
        }
    }
}

pub fn png_dimensions(path: &Path) -> anyhow::Result<(u32, u32)> {
    let f = std::fs::File::open(path)?;
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let reader = dec.read_info()?;
    let info = reader.info();
    Ok((info.width, info.height))
}

pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    Ok(hex::encode(Sha256::digest(std::fs::read(path)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_unknown_layers_survive() {
        let json = r##"{
          "blitz": 1,
          "source": {"path": "a.png", "width": 100, "height": 50},
          "layers": [
            {"id": "l1", "kind": "arrow", "from": [1,2], "to": [3,4], "stroke": {"color": "#ff0000", "width": 4}},
            {"id": "l9", "kind": "hologram", "weird": true},
            {"id": "l2", "kind": "step", "at": [10,10], "n": 3}
          ]
        }"##;
        let d: Document = serde_json::from_str(json).unwrap();
        assert_eq!(d.known_layers().count(), 2);
        assert_eq!(d.layers.len(), 3);
        assert_eq!(d.next_step(), 4);
        assert_eq!(d.next_id(), "l10");
        let out = serde_json::to_value(&d).unwrap();
        assert_eq!(out["layers"][1]["kind"], "hologram");
        assert_eq!(out["layers"][0]["stroke"]["color"], "#ff0000");
    }
    #[test]
    fn style_is_optional_and_roundtrips() {
        let old = r##"{"id":"l1","kind":"arrow","from":[0,0],"to":[10,0]}"##;
        let l: Layer = serde_json::from_str(old).unwrap();
        assert!(l.outline.is_none() && l.shadow.is_none());
        assert!(matches!(l.shape, Shape::Arrow { head_size, .. } if head_size == 1.0));
        let out = serde_json::to_value(&l).unwrap();
        assert!(out.get("outline").is_none() && out.get("head_size").is_none(), "defaults stay out of the file: {out}");

        let mut styled = l.clone();
        styled.outline = Some(Outline { color: Color::WHITE, width: 4.0 });
        styled.shadow = Some(Shadow::default());
        let back: Layer = serde_json::from_value(serde_json::to_value(&styled).unwrap()).unwrap();
        assert_eq!(back, styled);
        assert_eq!(styled.bounds().x, l.bounds().x - 4.0, "outline widens the bounds");
    }
    #[test]
    fn callouts_default_to_speech_and_fit_their_text() {
        let l: Layer = serde_json::from_str(r##"{"id":"l1","kind":"callout","rect":{"x":0,"y":0,"w":10,"h":10},"tail":[0,0],"text":"hi"}"##).unwrap();
        assert!(matches!(l.shape, Shape::Callout { style: BubbleStyle::Speech, .. }));
        let font = Font { size: 20.0, ..Default::default() };
        let (sw, sh) = bubble_size(BubbleStyle::Speech, &font, "Hello");
        let (ow, oh) = bubble_size(BubbleStyle::Oval, &font, "Hello");
        let (lw, lh) = bubble_size(BubbleStyle::Label, &font, "Hello");
        // Rounder bodies need more room for the same words; a label hugs them.
        assert!(ow > sw && oh > sh && lw < sw && lh < sh, "{sw}x{sh} {ow}x{oh} {lw}x{lh}");
        assert_eq!(bubble_size(BubbleStyle::Speech, &font, ""), bubble_size(BubbleStyle::Speech, &font, BUBBLE_PLACEHOLDER));
    }
    #[test]
    fn magnify_defaults_and_roundtrips() {
        let l: Layer = serde_json::from_str(r##"{"id":"l1","kind":"magnify","rect":{"x":10,"y":20,"w":100,"h":80}}"##).unwrap();
        let Shape::Magnify { lens, zoom, border, .. } = &l.shape else { panic!("{:?}", l.shape) };
        assert_eq!((*lens, *zoom, border.width), (LensShape::Square, 2.0, 4.0));
        assert!(l.shape.supports_style(), "the drop shadow is the layer's own");
        assert_eq!(l.bounds(), RectF::new(8.0, 18.0, 104.0, 84.0), "border straddles the edge");
        let back: Layer = serde_json::from_value(serde_json::to_value(&l).unwrap()).unwrap();
        assert_eq!(back, l);
        let circle: Layer = serde_json::from_str(r##"{"id":"l2","kind":"magnify","rect":{"x":0,"y":0,"w":1,"h":1},"lens":"circle","zoom":3}"##).unwrap();
        assert!(matches!(circle.shape, Shape::Magnify { lens: LensShape::Circle, zoom, .. } if zoom == 3.0));
    }
    #[test]
    fn bounds_and_hit() {
        let mut d = Document::new("x.png", 100, 100);
        d.push(Shape::Rect { rect: RectF::new(10.0, 10.0, 20.0, 20.0), stroke: Stroke::new(Color::BLACK, 2.0), fill: None, radius: 0.0 });
        assert_eq!(d.hit_test(15.0, 15.0).map(|l| l.id.as_str()), Some("l1"));
        assert!(d.hit_test(50.0, 50.0).is_none());
        d.get_mut("l1").unwrap().translate(30.0, 0.0);
        assert!(d.hit_test(45.0, 15.0).is_some());
        assert_eq!(d.output_size(), (100, 100));
        d.canvas.crop = Some(RectF::new(0.0, 0.0, 50.0, 40.0));
        d.canvas.padding = 5.0;
        assert_eq!(d.output_size(), (60, 50));
    }
}
