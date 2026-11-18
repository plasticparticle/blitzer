//! Per-tool settings. Each drawing tool keeps a template layer: every style
//! field of the next shape it draws (colour, width, head, font, outline,
//! shadow, …). Drawing clones the template and fills in the geometry, so the
//! settings panel edits a template exactly the way it edits a placed layer.
//! Templates persist across sessions in `$XDG_DATA_HOME/blitzer/editor-tools.json`.

use crate::state::{contrast_text, fit_bubble, Tool};
use blitzer_annotate::{ArrowHead, BubbleStyle, Color, Font, Layer, LensShape, RectF, SampleMode, Shadow, Shape, Stroke, TextBox};
use std::collections::HashMap;
use std::path::PathBuf;

/// Where a new shape goes; the template supplies everything else.
pub enum Geometry {
    Rect(RectF),
    Line([f32; 2], [f32; 2]),
    Points(Vec<[f32; 2]>),
    At([f32; 2]),
}

/// Line pattern of a stroke, derived from its dash array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Solid,
    Dashed,
    Dotted,
}

impl LineStyle {
    pub const ALL: [LineStyle; 3] = [LineStyle::Solid, LineStyle::Dashed, LineStyle::Dotted];

    pub fn label(self) -> &'static str {
        match self {
            LineStyle::Solid => "Solid",
            LineStyle::Dashed => "Dashed",
            LineStyle::Dotted => "Dotted",
        }
    }

    pub fn of(stroke: &Stroke) -> LineStyle {
        match stroke.dash.first() {
            None => LineStyle::Solid,
            Some(on) if *on < stroke.width * 0.5 => LineStyle::Dotted,
            Some(_) => LineStyle::Dashed,
        }
    }

    /// Writes the dash array for this style at the stroke's current width;
    /// call again after the width changes so the pattern scales with it.
    pub fn apply(self, stroke: &mut Stroke) {
        let w = stroke.width.max(1.0);
        stroke.dash = match self {
            LineStyle::Solid => vec![],
            LineStyle::Dashed => vec![w * 3.0, w * 2.0],
            // Near-zero dashes with round caps render as dots.
            LineStyle::Dotted => vec![0.01, w * 2.0],
        };
    }
}

pub struct Templates {
    layers: HashMap<Tool, Layer>,
}

impl Templates {
    /// Built-in defaults: `color` and `stroke_width` from the config, text
    /// font from `editor.font_family` / `editor.font_size`.
    pub fn defaults(color: Color, stroke_width: f32, font_family: &str, font_size: f32) -> Templates {
        let stroke = Stroke::new(color, stroke_width);
        let origin = RectF::default();
        let mut layers = HashMap::new();
        let mut put = |tool: Tool, shape: Shape| {
            layers.insert(tool, Layer::new(shape));
        };
        put(Tool::Arrow, Shape::Arrow { from: [0.0; 2], to: [0.0; 2], stroke: stroke.clone(), head: ArrowHead::Filled, head_size: 1.0 });
        put(Tool::Line, Shape::Line { from: [0.0; 2], to: [0.0; 2], stroke: stroke.clone() });
        put(Tool::Rect, Shape::Rect { rect: origin, stroke: stroke.clone(), fill: None, radius: 0.0 });
        put(Tool::Ellipse, Shape::Ellipse { rect: origin, stroke: stroke.clone(), fill: None });
        put(Tool::Freehand, Shape::Freehand { points: vec![], stroke });
        put(Tool::Highlighter, Shape::Highlighter { points: vec![], color: color.with_alpha(0x90), width: (stroke_width * 4.0).clamp(12.0, 48.0) });
        let font = Font { family: font_family.to_string(), size: font_size.max(4.0), weight: 700, italic: false };
        let bubble_font = Font { size: (font_size * 0.8).max(4.0), ..font.clone() };
        put(Tool::Text, Shape::Text { at: [0.0; 2], text: String::new(), font, color, text_box: Some(TextBox::default()) });
        put(Tool::Step, Shape::Step { at: [0.0; 2], n: 1, size: (stroke_width * 7.0).clamp(24.0, 64.0), fill: color, text: contrast_text(color) });
        put(Tool::Blur, Shape::Blur { rect: origin, radius: 12 });
        put(Tool::Pixelate, Shape::Pixelate { rect: origin, block: 12 });
        put(Tool::FillRemove, Shape::FillRemove { rect: origin, sample: SampleMode::Edges, color: None });
        put(Tool::Spotlight, Shape::Spotlight { rect: origin, dim: Color::rgba(0, 0, 0, 0x99), radius: 0.0 });
        // A lens lifts off the page: drop shadow on from the start.
        let mut lens = Layer::new(Shape::Magnify { rect: origin, lens: LensShape::Square, zoom: 2.0, border: Stroke::new(Color::WHITE, 4.0) });
        lens.shadow = Some(Shadow { blur: 12, offset: [0.0, 6.0], color: Color::rgba(0, 0, 0, 0x99) });
        layers.insert(Tool::Magnify, lens);
        let mut bubble = Layer::new(Shape::Callout {
            rect: origin,
            tail: [0.0; 2],
            text: String::new(),
            font: bubble_font,
            color: contrast_text(color),
            fill: color,
            stroke: Stroke::new(Color::WHITE, 0.0),
            style: BubbleStyle::Speech,
        });
        bubble.shadow = Some(Shadow { blur: 8, offset: [0.0, 3.0], color: Color::rgba(0, 0, 0, 0x66) });
        layers.insert(Tool::Bubble, bubble);
        Templates { layers }
    }

    pub fn get(&self, tool: Tool) -> Option<&Layer> {
        self.layers.get(&tool)
    }

    pub fn get_mut(&mut self, tool: Tool) -> Option<&mut Layer> {
        self.layers.get_mut(&tool)
    }

    /// A new layer from the tool's template placed at `geometry`. `None` for
    /// tools without a template (Select, Crop) or a geometry that does not
    /// fit the tool's shape.
    pub fn build(&self, tool: Tool, geometry: Geometry) -> Option<Layer> {
        let mut layer = self.layers.get(&tool)?.clone();
        match (&mut layer.shape, geometry) {
            (
                Shape::Rect { rect, .. }
                | Shape::Ellipse { rect, .. }
                | Shape::Blur { rect, .. }
                | Shape::Pixelate { rect, .. }
                | Shape::FillRemove { rect, .. }
                | Shape::Spotlight { rect, .. }
                | Shape::Magnify { rect, .. },
                Geometry::Rect(r),
            ) => *rect = r,
            (Shape::Line { from, to, .. } | Shape::Arrow { from, to, .. }, Geometry::Line(a, b)) => {
                *from = a;
                *to = b;
            }
            (Shape::Freehand { points, .. } | Shape::Highlighter { points, .. }, Geometry::Points(p)) => *points = p,
            (Shape::Text { at, .. } | Shape::Step { at, .. }, Geometry::At(p)) => *at = p,
            // Dragged from the spot it points at to where the body goes.
            (Shape::Callout { rect, tail, .. }, Geometry::Line(point, body)) => {
                *rect = RectF::new(body[0], body[1], 0.0, 0.0);
                *tail = point;
                fit_bubble(&mut layer.shape, false);
            }
            // Clicked: the body goes there, pointing down and to the left.
            (Shape::Callout { rect, .. }, Geometry::At(p)) => {
                *rect = RectF::new(p[0], p[1], 0.0, 0.0);
                fit_bubble(&mut layer.shape, false);
                if let Shape::Callout { rect, tail, font, .. } = &mut layer.shape {
                    *tail = [(rect.x + rect.w * 0.25).round(), (rect.bottom() + font.size * 1.6).round()];
                }
            }
            _ => return None,
        }
        Some(layer)
    }

    /// Replaces built-in defaults with saved templates. Entries for unknown
    /// tools, or whose shape no longer matches the tool, are ignored.
    pub fn merge_saved(&mut self, json: &str) {
        let Ok(saved) = serde_json::from_str::<HashMap<String, serde_json::Value>>(json) else { return };
        for tool in Tool::ALL {
            let (Some(value), Some(current)) = (saved.get(tool.label()), self.layers.get(&tool)) else { continue };
            if let Ok(layer) = serde_json::from_value::<Layer>(value.clone()) {
                if layer.shape.kind_name() == current.shape.kind_name() {
                    self.layers.insert(tool, layer);
                }
            }
        }
    }

    pub fn to_json(&self) -> String {
        let map: HashMap<&str, &Layer> = self.layers.iter().map(|(t, l)| (t.label(), l)).collect();
        serde_json::to_string_pretty(&map).unwrap_or_default()
    }

    pub fn path() -> PathBuf {
        blitzer_core::paths::data_dir().join("editor-tools.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn templates() -> Templates {
        Templates::defaults(Color::rgb(255, 0, 0), 6.0, "sans-serif", 28.0)
    }

    #[test]
    fn build_places_geometry_and_keeps_style() {
        let mut t = templates();
        t.get_mut(Tool::Arrow).unwrap().outline = Some(Default::default());
        let layer = t.build(Tool::Arrow, Geometry::Line([1.0, 2.0], [3.0, 4.0])).unwrap();
        assert!(layer.outline.is_some());
        assert!(matches!(layer.shape, Shape::Arrow { from: [1.0, 2.0], to: [3.0, 4.0], .. }));
        assert!(t.build(Tool::Arrow, Geometry::At([0.0, 0.0])).is_none(), "geometry must match the shape");
        assert!(t.build(Tool::Select, Geometry::At([0.0, 0.0])).is_none());
    }

    #[test]
    fn the_magnifier_draws_a_shadowed_lens() {
        let layer = templates().build(Tool::Magnify, Geometry::Rect(RectF::new(1.0, 2.0, 30.0, 40.0))).unwrap();
        assert!(layer.shadow.is_some(), "drop shadow on by default");
        assert!(matches!(layer.shape, Shape::Magnify { rect, zoom, .. } if rect == RectF::new(1.0, 2.0, 30.0, 40.0) && zoom == 2.0));
    }

    #[test]
    fn saved_templates_merge_by_kind() {
        let mut saved = templates();
        if let Some(Shape::Blur { radius, .. }) = saved.get_mut(Tool::Blur).map(|l| &mut l.shape) {
            *radius = 40;
        }
        let mut json: serde_json::Value = serde_json::from_str(&saved.to_json()).unwrap();
        // A template whose kind does not match its tool is dropped.
        json["Pixelate"] = json["Blur"].clone();
        let mut t = templates();
        t.merge_saved(&json.to_string());
        assert!(matches!(t.get(Tool::Blur).unwrap().shape, Shape::Blur { radius: 40, .. }));
        assert!(matches!(t.get(Tool::Pixelate).unwrap().shape, Shape::Pixelate { .. }));
        t.merge_saved("not json");
    }

    #[test]
    fn line_style_follows_width() {
        let mut s = Stroke::new(Color::BLACK, 4.0);
        assert_eq!(LineStyle::of(&s), LineStyle::Solid);
        LineStyle::Dashed.apply(&mut s);
        assert_eq!((LineStyle::of(&s), s.dash.clone()), (LineStyle::Dashed, vec![12.0, 8.0]));
        s.width = 10.0;
        LineStyle::of(&s).apply(&mut s);
        assert_eq!(s.dash, vec![30.0, 20.0]);
        LineStyle::Dotted.apply(&mut s);
        assert_eq!(LineStyle::of(&s), LineStyle::Dotted);
    }
}
