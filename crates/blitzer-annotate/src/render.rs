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

fn paint_fill(c: Color) -> Paint<'static> {
    Paint { shader: Shader::SolidColor(c.to_skia()), anti_alias: true, ..Default::default() }
}

fn sk_stroke(s: &Stroke) -> SkStroke {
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

fn arrow_paths(from: [f32; 2], to: [f32; 2], width: f32, head: ArrowHead, head_size: f32) -> (Option<tiny_skia::Path>, Option<tiny_skia::Path>) {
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

/// Draws one layer onto the working pixmap (source coordinates), including
/// its outline and drop shadow.
pub fn draw_layer(pm: &mut Pixmap, layer: &Layer, opts: &RenderOptions) {
    let outline = layer.outline.as_ref().filter(|o| o.width > 0.0);
    if !layer.shape.supports_style() || (outline.is_none() && layer.shadow.is_none()) {
        draw_shape(pm, &layer.shape, opts);
        return;
    }
    draw_styled(pm, &layer.shape, outline, layer.shadow.as_ref(), opts);
}

/// Renders the shape on its own transparent pixmap, grows an outline around
/// that silhouette, casts the shadow of both, and composites shadow → outline
/// → shape. Working from the silhouette keeps the look identical for every
/// kind of layer, text included.
fn draw_styled(pm: &mut Pixmap, shape: &Shape, outline: Option<&Outline>, shadow: Option<&Shadow>, opts: &RenderOptions) {
    let outline_w = outline.map(|o| o.width).unwrap_or(0.0);
    let (blur, offset) = shadow.map(|s| (s.blur, s.offset)).unwrap_or((0, [0.0, 0.0]));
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
        draw_shape(pm, shape, opts);
        return;
    };
    let mut local = shape.clone();
    local.translate(-x0, -y0);
    draw_shape(&mut silhouette, &local, opts);

    let styled = match outline {
        Some(o) => {
            let mut out = effects::outline_of(&silhouette, o.width, o.color);
            out.draw_pixmap(0, 0, silhouette.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            out
        }
        None => silhouette,
    };
    if let Some(sh) = shadow {
        let cast = effects::shadow_of(&styled, sh.blur, sh.color);
        pm.draw_pixmap((x0 + sh.offset[0].round()) as i32, (y0 + sh.offset[1].round()) as i32, cast.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    pm.draw_pixmap(x0 as i32, y0 as i32, styled.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
}

/// Draws the bare shape, without layer style.
fn draw_shape(pm: &mut Pixmap, shape: &Shape, opts: &RenderOptions) {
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
        Shape::Callout { rect, tail, text: t, font, color, fill, stroke } => {
            // Body with a tail: rounded rect plus a triangle from the nearest edge midpoint.
            let cx = rect.x + rect.w / 2.0;
            let cy = rect.y + rect.h / 2.0;
            let base_w = (rect.w.min(rect.h) * 0.25).clamp(8.0, 40.0);
            let (dx, dy) = (tail[0] - cx, tail[1] - cy);
            let (b0, b1) = if dx.abs() * rect.h > dy.abs() * rect.w {
                let ex = if dx > 0.0 { rect.right() } else { rect.x };
                ([ex, cy - base_w / 2.0], [ex, cy + base_w / 2.0])
            } else {
                let ey = if dy > 0.0 { rect.bottom() } else { rect.y };
                ([cx - base_w / 2.0, ey], [cx + base_w / 2.0, ey])
            };
            if let Some(body) = rounded_rect(*rect, 8.0) {
                pm.fill_path(&body, &paint_fill(*fill), FillRule::Winding, id, None);
                if stroke.width > 0.0 {
                    pm.stroke_path(&body, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
                }
            }
            let mut pb = PathBuilder::new();
            pb.move_to(b0[0], b0[1]);
            pb.line_to(tail[0], tail[1]);
            pb.line_to(b1[0], b1[1]);
            pb.close();
            if let Some(tri) = pb.finish() {
                if stroke.width > 0.0 {
                    pm.stroke_path(&tri, &paint_fill(stroke.color), &sk_stroke(stroke), id, None);
                }
                pm.fill_path(&tri, &paint_fill(*fill), FillRule::Winding, id, None);
            }
            let (tw, th) = text::measure(font, t);
            text::draw(pm, font, t, (cx - tw / 2.0).round(), (cy - th / 2.0).round(), *color);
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
                effects::blur_rect(pm, x, y, w, h, *radius);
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
    let pad = canvas.padding.max(0.0).round();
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
        let shadow = effects::shadow_of(&mask, sh.blur, sh.color);
        out.draw_pixmap(sh.offset[0].round() as i32, sh.offset[1].round() as i32, shadow.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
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
