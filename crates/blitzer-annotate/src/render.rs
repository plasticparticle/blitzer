//! Deterministic renderer: `Document` + source pixels → flattened pixmap.

use crate::effects;
use crate::model::*;
use crate::text;
use std::path::{Path, PathBuf};
use tiny_skia::{BlendMode, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Shader, Stroke as SkStroke, Transform};

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("cannot load source image {0}: {1}")]
    Source(PathBuf, String),
    #[error("cannot encode png: {0}")]
    Encode(String),
    #[error("empty output")]
    Empty,
}

#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    /// Base directory for relative `image` layer paths.
    pub base_dir: Option<PathBuf>,
    /// Skip crop/padding/shadow — the editor draws the full source and
    /// overlays the crop rectangle itself.
    pub no_canvas: bool,
    /// Render only layers up to and including this id (used for previews).
    pub up_to: Option<String>,
}

pub(crate) fn paint_fill(c: Color) -> Paint<'static> {
    Paint { shader: Shader::SolidColor(c.to_skia()), anti_alias: true, ..Default::default() }
}

pub(crate) fn sk_stroke(s: &Stroke) -> SkStroke {
    let mut st = SkStroke { width: s.width.max(0.5), line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    if !s.dash.is_empty() {
        st.dash = tiny_skia::StrokeDash::new(s.dash.clone(), 0.0);
    }
    st
}

/// Rounded rectangle path (cubic approximation of quarter circles).
pub fn rounded_rect(r: RectF, radius: f32) -> Option<tiny_skia::Path> {
    let rad = radius.max(0.0).min(r.w / 2.0).min(r.h / 2.0);
    let mut pb = PathBuilder::new();
    if rad <= 0.01 {
        pb.push_rect(r.to_skia()?);
        return pb.finish();
    }
    const K: f32 = 0.552_284_8;
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    let k = rad * K;
    pb.move_to(x0 + rad, y0);
    pb.line_to(x1 - rad, y0);
    pb.cubic_to(x1 - rad + k, y0, x1, y0 + rad - k, x1, y0 + rad);
    pb.line_to(x1, y1 - rad);
    pb.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
    pb.line_to(x0 + rad, y1);
    pb.cubic_to(x0 + rad - k, y1, x0, y1 - rad + k, x0, y1 - rad);
    pb.line_to(x0, y0 + rad);
    pb.cubic_to(x0, y0 + rad - k, x0 + rad - k, y0, x0 + rad, y0);
    pb.close();
    pb.finish()
}

fn polyline(points: &[[f32; 2]]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let first = points.first()?;
    pb.move_to(first[0], first[1]);
    if points.len() == 1 {
        pb.line_to(first[0] + 0.01, first[1]);
    }
    for p in &points[1..] {
        pb.line_to(p[0], p[1]);
    }
    pb.finish()
}

pub(crate) fn arrow_paths(from: [f32; 2], to: [f32; 2], width: f32, head: ArrowHead, head_size: f32) -> (Option<tiny_skia::Path>, Option<tiny_skia::Path>) {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let scale = head_size.clamp(0.25, 8.0);
    let head_len = (width * 3.5 * scale).clamp(8.0, len.max(8.0));
    let head_w = width * 2.2 * scale;
    // Shorten the shaft so the round cap does not poke through the tip.
    let shaft_end = if head == ArrowHead::None { to } else { [to[0] - ux * head_len * 0.8, to[1] - uy * head_len * 0.8] };
    let shaft = polyline(&[from, shaft_end]);
    let head_path = match head {
        ArrowHead::None => None,
        _ => {
            let bx = to[0] - ux * head_len;
            let by = to[1] - uy * head_len;
            let (px, py) = (-uy, ux);
            let mut pb = PathBuilder::new();
            pb.move_to(to[0], to[1]);
            pb.line_to(bx + px * head_w, by + py * head_w);
            if head == ArrowHead::Filled {
                pb.line_to(bx - px * head_w, by - py * head_w);
                pb.close();
            } else {
                pb.move_to(to[0], to[1]);
                pb.line_to(bx - px * head_w, by - py * head_w);
            }
            pb.finish()
        }
    };
    (shaft, head_path)
}

fn resolve_image(path: &Path, opts: &RenderOptions) -> Option<Pixmap> {
    let p = if path.is_absolute() { path.to_path_buf() } else { opts.base_dir.as_ref().map(|b| b.join(path)).unwrap_or_else(|| path.to_path_buf()) };
    Pixmap::load_png(&p).ok()
}

/// Pixels a shape reads from what is already drawn (the magnifier's view),
/// copied out before it draws. `origin` is where the patch's top-left pixel
/// sits in the shape's coordinates.
#[derive(Clone, Copy)]
struct Patch<'a> {
    pixels: &'a Pixmap,
    origin: [f32; 2],
}

/// The area a magnifier enlarges: the middle `1 / zoom` of its rect, plus a
/// pixel of context for filtering, clamped to the image.
fn magnify_patch(pm: &Pixmap, shape: &Shape) -> Option<(Pixmap, [f32; 2])> {
    let Shape::Magnify { rect, zoom, .. } = shape else { return None };
    let z = zoom.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
    let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let view = RectF::new(cx - rect.w / (2.0 * z), cy - rect.h / (2.0 * z), rect.w / z, rect.h / z).inflate(2.0);
    let (x, y, w, h) = view.clamp_to(pm.width(), pm.height())?;
    let mut patch = Pixmap::new(w, h)?;
    patch.draw_pixmap(-(x as i32), -(y as i32), pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    Some((patch, [x as f32, y as f32]))
}

/// Draws one layer onto the working pixmap (source coordinates), including
/// its outline and drop shadow.
pub fn draw_layer(pm: &mut Pixmap, layer: &Layer, opts: &RenderOptions) {
    let patch = magnify_patch(pm, &layer.shape);
    let patch = patch.as_ref().map(|(pixels, origin)| Patch { pixels, origin: *origin });
    let outline = layer.outline.as_ref().filter(|o| o.width > 0.0);
    if !layer.shape.supports_style() || (outline.is_none() && layer.shadow.is_none()) {
        draw_shape(pm, &layer.shape, opts, patch);
        return;
    }
    draw_styled(pm, &layer.shape, outline, layer.shadow.as_ref(), opts, patch);
}

/// Renders the shape on its own transparent pixmap, grows an outline around
/// that silhouette, casts the shadow of both, and composites shadow → outline
/// → shape. Working from the silhouette keeps the look identical for every
/// kind of layer, text included.
fn draw_styled(pm: &mut Pixmap, shape: &Shape, outline: Option<&Outline>, shadow: Option<&Shadow>, opts: &RenderOptions, patch: Option<Patch>) {
    let outline_w = outline.map(|o| o.width).unwrap_or(0.0).clamp(0.0, limits::OUTLINE);
    let clamp_offset = |v: f32| if v.is_finite() { v.clamp(-limits::OFFSET, limits::OFFSET) } else { 0.0 };
    let (blur, offset) = shadow.map(|s| (s.blur.min(limits::BLUR), [clamp_offset(s.offset[0]), clamp_offset(s.offset[1])])).unwrap_or((0, [0.0, 0.0]));
    // Three box passes of radius ceil(blur / 1.7) spread about three radii.
    let spread = 3.0 * (blur as f32 / 1.7).ceil();
    let margin = outline_w.ceil() + spread + 2.0;
    let reach = margin + offset[0].abs().max(offset[1].abs());
    let b = shape.bounds();
    let x0 = (b.x - margin).floor().max(-reach.ceil());
    let y0 = (b.y - margin).floor().max(-reach.ceil());
    let x1 = (b.right() + margin).ceil().min(pm.width() as f32 + reach.ceil());
    let y1 = (b.bottom() + margin).ceil().min(pm.height() as f32 + reach.ceil());
    let Some(mut silhouette) = (x1 > x0 && y1 > y0).then(|| Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32)).flatten() else {
        draw_shape(pm, shape, opts, patch);
        return;
    };
    let mut local = shape.clone();
    local.translate(-x0, -y0);
    let local_patch = patch.map(|p| Patch { origin: [p.origin[0] - x0, p.origin[1] - y0], ..p });
    draw_shape(&mut silhouette, &local, opts, local_patch);

    let styled = match outline {
        Some(o) => {
            let mut out = effects::outline_of(&silhouette, outline_w, o.color);
            out.draw_pixmap(0, 0, silhouette.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            out
        }
        None => silhouette,
    };
    if let Some(sh) = shadow {
        let cast = effects::shadow_of(&styled, blur, sh.color);
        pm.draw_pixmap((x0 + offset[0].round()) as i32, (y0 + offset[1].round()) as i32, cast.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    pm.draw_pixmap(x0 as i32, y0 as i32, styled.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
}

/// Draws the bare shape, without layer style.
fn draw_shape(pm: &mut Pixmap, shape: &Shape, opts: &RenderOptions, patch: Option<Patch>) {
    let id = Transform::identity();
    match shape {
        Shape::Rect { rect, stroke, fill, radius } => {
            if let Some(path) = rounded_rect(*rect, *radius) {
                if let Some(f) = fill {
                    pm.fill_path(&path, &paint_fill(*f), FillRule::Winding, id, None);
                }
                if stroke.width > 0.0 {
                    pm.stroke_path(&path, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
                }
            }
        }
        Shape::Ellipse { rect, stroke, fill } => {
            if let Some(path) = rect.to_skia().and_then(PathBuilder::from_oval) {
                if let Some(f) = fill {
                    pm.fill_path(&path, &paint_fill(*f), FillRule::Winding, id, None);
                }
                if stroke.width > 0.0 {
                    pm.stroke_path(&path, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
                }
            }
        }
        Shape::Line { from, to, stroke } => {
            if let Some(path) = polyline(&[*from, *to]) {
                pm.stroke_path(&path, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
            }
        }
        Shape::Arrow { from, to, stroke, head, head_size } => {
            let (shaft, head_path) = arrow_paths(*from, *to, stroke.width, *head, *head_size);
            if let Some(p) = shaft {
                pm.stroke_path(&p, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
            }
            if let Some(p) = head_path {
                match head {
                    ArrowHead::Filled => {
                        pm.fill_path(&p, &paint_fill(stroke.color), FillRule::Winding, id, None);
                        let mut s = sk_stroke(stroke);
                        s.width = (stroke.width * 0.5).max(0.5);
                        pm.stroke_path(&p, &paint_fill(stroke.color), &s, id, None);
                    }
                    _ => pm.stroke_path(&p, &paint_fill(stroke.color), &sk_stroke(stroke), id, None),
                }
            }
        }
        Shape::Freehand { points, stroke } => {
            if let Some(path) = polyline(points) {
                pm.stroke_path(&path, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
            }
        }
        Shape::Highlighter { points, color, width } => {
            if let Some(path) = polyline(points) {
                let mut paint = paint_fill(*color);
                paint.blend_mode = BlendMode::Multiply;
                let st = SkStroke { width: width.max(1.0), line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
                pm.stroke_path(&path, &paint, &st, id, None);
            }
        }
        Shape::Text { at, text: t, font, color, text_box } => {
            if let Some(b) = text_box {
                let (w, h) = text::measure(font, t);
                if let Some(path) = rounded_rect(RectF::new(at[0] - b.padding, at[1] - b.padding, w + 2.0 * b.padding, h + 2.0 * b.padding), b.radius) {
                    pm.fill_path(&path, &paint_fill(b.fill), FillRule::Winding, id, None);
                }
            }
            text::draw(pm, font, t, at[0], at[1], *color);
        }
        Shape::Callout { rect, tail, text: t, font, color, fill, stroke, style } => {
            crate::bubble::draw(pm, &crate::bubble::Bubble { rect: *rect, tail: *tail, style: *style, text: t, font, color: *color, fill: *fill, stroke });
        }
        Shape::Step { at, n, size, fill, text: tc } => {
            if let Some(circle) = PathBuilder::from_circle(at[0], at[1], size / 2.0) {
                pm.fill_path(&circle, &paint_fill(*fill), FillRule::Winding, id, None);
            }
            let font = Font { size: size * 0.58, weight: 700, ..Default::default() };
            let label = n.to_string();
            let (tw, th) = text::measure(&font, &label);
            text::draw(pm, &font, &label, (at[0] - tw / 2.0).round(), (at[1] - th / 2.0).round(), *tc);
        }
        Shape::Blur { rect, radius } => {
            if let Some((x, y, w, h)) = rect.clamp_to(pm.width(), pm.height()) {
                effects::blur_rect(pm, x, y, w, h, (*radius).min(limits::BLUR));
            }
        }
        Shape::Pixelate { rect, block } => {
            if let Some((x, y, w, h)) = rect.clamp_to(pm.width(), pm.height()) {
                effects::pixelate_rect(pm, x, y, w, h, *block);
            }
        }
        Shape::FillRemove { rect, sample, color } => {
            if let Some((x, y, w, h)) = rect.clamp_to(pm.width(), pm.height()) {
                let c = match (sample, color) {
                    (SampleMode::Color, Some(c)) => effects::premultiply(*c),
                    (m, _) => effects::sample_color(pm, x, y, w, h, *m),
                };
                effects::fill_rect_raw(pm, x, y, w, h, c);
            }
        }
        Shape::Image { rect, path, opacity } => {
            if let Some(img) = resolve_image(path, opts) {
                let sx = rect.w / img.width() as f32;
                let sy = rect.h / img.height() as f32;
                let t = Transform::from_row(sx, 0.0, 0.0, sy, rect.x, rect.y);
                let paint = PixmapPaint { opacity: opacity.clamp(0.0, 1.0), quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
                pm.draw_pixmap(0, 0, img.as_ref(), &paint, t, None);
            }
        }
        Shape::Spotlight { rect, dim, radius } => {
            let full = RectF::new(0.0, 0.0, pm.width() as f32, pm.height() as f32);
            let mut pb = PathBuilder::new();
            if let Some(r) = full.to_skia() {
                pb.push_rect(r);
            }
            if let Some(inner) = rounded_rect(*rect, *radius) {
                pb.push_path(&inner);
            }
            if let Some(path) = pb.finish() {
                pm.fill_path(&path, &paint_fill(*dim), FillRule::EvenOdd, id, None);
            }
        }
        Shape::Magnify { rect, lens, zoom, border } => {
            let path = match lens {
                LensShape::Square => rect.to_skia().map(PathBuilder::from_rect),
                LensShape::Circle => rect.to_skia().and_then(PathBuilder::from_oval),
            };
            let Some(path) = path else { return };
            if let Some(p) = patch {
                // Shape point q shows source point c + (q - c) / z, so the
                // patch maps onto the lens scaled by z about the centre c.
                let z = zoom.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
                let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                let t = Transform::from_row(z, 0.0, 0.0, z, cx + (p.origin[0] - cx) * z, cy + (p.origin[1] - cy) * z);
                let paint =
                    Paint { anti_alias: true, shader: tiny_skia::Pattern::new(p.pixels.as_ref(), tiny_skia::SpreadMode::Pad, tiny_skia::FilterQuality::Bilinear, 1.0, t), ..Default::default() };
                pm.fill_path(&path, &paint, FillRule::Winding, id, None);
            }
            if border.width > 0.0 {
                pm.stroke_path(&path, &paint_fill(border.color), &sk_stroke(border), id, None);
            }
        }
    }
}

/// Renders the document over `source`. Returns the flattened output
/// (cropped, padded, decorated unless `opts.no_canvas`).
pub fn render(doc: &Document, source: &Pixmap, opts: &RenderOptions) -> Result<Pixmap, RenderError> {
    let mut work = source.clone();
    for layer in doc.known_layers() {
        if layer.visible {
            draw_layer(&mut work, layer, opts);
        }
        if opts.up_to.as_deref() == Some(layer.id.as_str()) {
            break;
        }
    }
    if opts.no_canvas {
        return Ok(work);
    }
    compose_canvas(&doc.canvas, &work)
}

/// Applies crop, padding, background, rounded corners, shadow and border.
pub fn compose_canvas(canvas: &Canvas, work: &Pixmap) -> Result<Pixmap, RenderError> {
    let crop = canvas.crop.unwrap_or(RectF::new(0.0, 0.0, work.width() as f32, work.height() as f32));
    let (cx, cy, cw, ch) = crop.clamp_to(work.width(), work.height()).ok_or(RenderError::Empty)?;
    let cropped = {
        let mut c = Pixmap::new(cw, ch).ok_or(RenderError::Empty)?;
        c.draw_pixmap(-(cx as i32), -(cy as i32), work.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        c
    };
    let pad = if canvas.padding.is_finite() { canvas.padding.clamp(0.0, limits::PADDING).round() } else { 0.0 };
    let plain = pad == 0.0 && canvas.radius <= 0.0 && canvas.shadow.is_none() && canvas.border.width <= 0.0 && canvas.background.is_none();
    if plain {
        return Ok(cropped);
    }
    let ow = cw + 2 * pad as u32;
    let oh = ch + 2 * pad as u32;
    let mut out = Pixmap::new(ow, oh).ok_or(RenderError::Empty)?;
    if let Some(bg) = canvas.background {
        out.fill(bg.to_skia());
    }
    let img_rect = RectF::new(pad, pad, cw as f32, ch as f32);
    let clip = rounded_rect(img_rect, canvas.radius).ok_or(RenderError::Empty)?;
    if let Some(sh) = &canvas.shadow {
        let mut mask = Pixmap::new(ow, oh).ok_or(RenderError::Empty)?;
        mask.fill_path(&clip, &paint_fill(Color::BLACK), FillRule::Winding, Transform::identity(), None);
        let shadow = effects::shadow_of(&mask, sh.blur.min(limits::BLUR), sh.color);
        let at = |v: f32| if v.is_finite() { v.clamp(-limits::OFFSET, limits::OFFSET).round() as i32 } else { 0 };
        out.draw_pixmap(at(sh.offset[0]), at(sh.offset[1]), shadow.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    let paint = Paint {
        anti_alias: true,
        shader: tiny_skia::Pattern::new(cropped.as_ref(), tiny_skia::SpreadMode::Pad, tiny_skia::FilterQuality::Nearest, 1.0, Transform::from_translate(pad, pad)),
        ..Default::default()
    };
    out.fill_path(&clip, &paint, FillRule::Winding, Transform::identity(), None);
    if canvas.border.width > 0.0 {
        let st = SkStroke { width: canvas.border.width, ..Default::default() };
        out.stroke_path(&clip, &paint_fill(canvas.border.color), &st, Transform::identity(), None);
    }
    Ok(out)
}

/// Loads the source referenced by `doc` (relative to `blitz_path`), renders
/// and writes a PNG to `out`.
pub fn render_to_png(doc: &Document, blitz_path: &Path, out: &Path) -> Result<(), RenderError> {
    let src_path = doc.source_path(blitz_path);
    let source = Pixmap::load_png(&src_path).map_err(|e| RenderError::Source(src_path.clone(), e.to_string()))?;
    let opts = RenderOptions { base_dir: blitz_path.parent().map(Path::to_path_buf), ..Default::default() };
    let pm = render(doc, &source, &opts)?;
    pm.save_png(out).map_err(|e| RenderError::Encode(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Red channel = 2 × x, so a pixel's colour says where it was sampled.
    fn gradient(w: u32, h: u32) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        for (i, px) in pm.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i as u32 % w) as u8;
            px.copy_from_slice(&[x * 2, 0, 0, 255]);
        }
        pm
    }

    fn red_at(pm: &Pixmap, x: u32, y: u32) -> u8 {
        pm.pixel(x, y).unwrap().red()
    }

    /// A `.blitz` file is input from outside. Values no editor would write
    /// must cost a bounded amount of memory, not gigabytes.
    #[test]
    fn hostile_values_from_a_project_file_are_bounded() {
        let json = r##"{"blitz":1,"source":{"path":"s.png","width":16,"height":16},
            "canvas":{"padding":1e30},
            "layers":[
              {"id":"a","kind":"rect","rect":{"x":2,"y":2,"w":8,"h":8},
               "outline":{"width":1e30,"color":"#ffffff"},
               "shadow":{"blur":4294967295,"offset":[1e30,-1e30],"color":"#000000"}},
              {"id":"b","kind":"blur","rect":{"x":0,"y":0,"w":16,"h":16},"radius":4294967295},
              {"id":"c","kind":"text","at":[1,1],"text":"x","font":{"size":1e30}}
            ]}"##;
        let doc: Document = serde_json::from_str(json).unwrap();
        let side = 16 + 2 * limits::PADDING as u32;
        assert_eq!(doc.output_size(), (side, side));
        let source = Pixmap::new(16, 16).unwrap();
        let work = render(&doc, &source, &RenderOptions { no_canvas: true, ..Default::default() }).unwrap();
        assert_eq!((work.width(), work.height()), (16, 16));
    }

    #[test]
    fn magnify_enlarges_the_middle_in_place() {
        let mut doc = Document::new("g.png", 100, 100);
        let lens = Shape::Magnify { rect: RectF::new(20.0, 20.0, 60.0, 60.0), lens: LensShape::Square, zoom: 2.0, border: Stroke::new(Color::WHITE, 0.0) };
        doc.push(lens);
        let out = render(&doc, &gradient(100, 100), &RenderOptions::default()).unwrap();
        // The centre stays put; 20 px left of it shows what was 10 px left.
        assert!((red_at(&out, 50, 50) as i32 - 100).abs() <= 2, "{}", red_at(&out, 50, 50));
        assert!((red_at(&out, 30, 50) as i32 - 80).abs() <= 2, "{}", red_at(&out, 30, 50));
        assert!((red_at(&out, 70, 50) as i32 - 120).abs() <= 2, "{}", red_at(&out, 70, 50));
        // Outside the lens nothing changed.
        assert_eq!(red_at(&out, 10, 50), 20);
        assert_eq!(red_at(&out, 90, 50), 180);
    }

    #[test]
    fn a_circle_leaves_the_corners_and_the_shadow_sees_the_lens() {
        let mut doc = Document::new("g.png", 100, 100);
        let mut layer = Layer::new(Shape::Magnify { rect: RectF::new(20.0, 20.0, 60.0, 60.0), lens: LensShape::Circle, zoom: 3.0, border: Stroke::new(Color::rgb(0, 255, 0), 2.0) });
        layer.shadow = Some(Shadow { blur: 0, offset: [0.0, 10.0], color: Color::rgb(0, 0, 255) });
        doc.push_layer(layer);
        let out = render(&doc, &gradient(100, 100), &RenderOptions::default()).unwrap();
        assert_eq!(red_at(&out, 22, 22), 44, "corner of the rect is outside the circle");
        assert!((red_at(&out, 65, 50) as i32 - 110).abs() <= 2, "zoomed: {}", red_at(&out, 65, 50));
        assert_eq!(out.pixel(50, 85).unwrap().blue(), 255, "shadow below the lens");
        assert_eq!(out.pixel(50, 20).unwrap().green(), 255, "border on the rim");
    }
}
