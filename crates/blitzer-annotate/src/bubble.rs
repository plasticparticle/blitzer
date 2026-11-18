//! Callout bodies: speech, oval, thought, shout, label box and bare label.
//!
//! The round styles are built from several overlapping parts (body, tail,
//! cloud bumps). Every part is stroked at twice the border width first and
//! filled afterwards, so the fills cover the strokes inside the union and
//! only its outer contour keeps a border, `stroke.width` wide.

use crate::model::{bubble_arrow_width, ArrowHead, BubbleStyle, Color, Font, RectF, Stroke};
use crate::render::{arrow_paths, paint_fill, rounded_rect, sk_stroke};
use crate::text;
use std::f32::consts::{PI, TAU};
use tiny_skia::{FillRule, Path, PathBuilder, Pixmap, Transform};

pub struct Bubble<'a> {
    pub rect: RectF,
    pub tail: [f32; 2],
    pub style: BubbleStyle,
    pub text: &'a str,
    pub font: &'a Font,
    pub color: Color,
    pub fill: Color,
    pub stroke: &'a Stroke,
}

pub fn draw(pm: &mut Pixmap, b: &Bubble) {
    let id = Transform::identity();
    let r = b.rect;
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let mut text_color = b.color;
    match b.style {
        BubbleStyle::Box | BubbleStyle::Label => {
            let label = b.style == BubbleStyle::Label;
            let gap = if label { 4.0 } else { 0.0 };
            if let Some(start) = edge_point(r, b.tail, gap) {
                let w = bubble_arrow_width(b.font);
                let (shaft, head) = arrow_paths(start, b.tail, w, ArrowHead::Filled, 1.0);
                let line = Stroke::new(b.fill, w);
                if let Some(p) = shaft {
                    pm.stroke_path(&p, &paint_fill(b.fill), &sk_stroke(&line), id, None);
                }
                if let Some(p) = head {
                    pm.fill_path(&p, &paint_fill(b.fill), FillRule::Winding, id, None);
                    let mut s = sk_stroke(&line);
                    s.width = (w * 0.5).max(0.5);
                    pm.stroke_path(&p, &paint_fill(b.fill), &s, id, None);
                }
            }
            if label {
                text_color = b.fill;
            } else if let Some(body) = rounded_rect(r, (r.h * 0.15).clamp(2.0, 6.0)) {
                pm.fill_path(&body, &paint_fill(b.fill), FillRule::Winding, id, None);
                if b.stroke.width > 0.0 {
                    pm.stroke_path(&body, &paint_fill(b.stroke.color), &sk_stroke(b.stroke), id, None);
                }
            }
        }
        _ => {
            let parts = match b.style {
                BubbleStyle::Oval => oval(r, b.tail),
                BubbleStyle::Thought => thought(r, b.tail),
                BubbleStyle::Shout => shout(r, b.tail),
                _ => speech(r, b.tail),
            };
            if b.stroke.width > 0.0 {
                let mut doubled = b.stroke.clone();
                doubled.width *= 2.0;
                doubled.dash.iter_mut().for_each(|d| *d *= 2.0);
                for p in &parts {
                    pm.stroke_path(p, &paint_fill(b.stroke.color), &sk_stroke(&doubled), id, None);
                }
            }
            for p in &parts {
                pm.fill_path(p, &paint_fill(b.fill), FillRule::Winding, id, None);
            }
        }
    }
    let (tw, th) = text::measure(b.font, b.text);
    text::draw(pm, b.font, b.text, (cx - tw / 2.0).round(), (cy - th / 2.0).round(), text_color);
}

/// Where the line from the centre of `r` to `p` leaves `r`, moved `gap`
/// further out; `None` when `p` is inside.
fn edge_point(r: RectF, p: [f32; 2], gap: f32) -> Option<[f32; 2]> {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let (dx, dy) = (p[0] - cx, p[1] - cy);
    let len = (dx * dx + dy * dy).sqrt();
    let t = (r.w / 2.0 / dx.abs().max(1e-3)).min(r.h / 2.0 / dy.abs().max(1e-3));
    if t >= 1.0 || len - t * len < gap + 2.0 {
        return None;
    }
    let t = t + gap / len.max(1e-3);
    Some([cx + dx * t, cy + dy * t])
}

fn triangle(a: [f32; 2], tip: [f32; 2], b: [f32; 2]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(a[0], a[1]);
    pb.line_to(tip[0], tip[1]);
    pb.line_to(b[0], b[1]);
    pb.close();
    pb.finish()
}

fn ellipse(cx: f32, cy: f32, a: f32, b: f32) -> Option<Path> {
    RectF::new(cx - a, cy - b, 2.0 * a, 2.0 * b).to_skia().and_then(PathBuilder::from_oval)
}

fn inside_ellipse(p: [f32; 2], cx: f32, cy: f32, a: f32, b: f32) -> bool {
    ((p[0] - cx) / a.max(1e-3)).powi(2) + ((p[1] - cy) / b.max(1e-3)).powi(2) <= 1.0
}

/// A wedge from the ellipse (`a`, `b`) about the centre to `tail`, its base
/// `spread` radians wide, sunk a little inside so the parts overlap.
fn wedge(cx: f32, cy: f32, a: f32, b: f32, tail: [f32; 2], spread: f32) -> Option<Path> {
    let theta = ((tail[1] - cy) / b.max(1e-3)).atan2((tail[0] - cx) / a.max(1e-3));
    let at = |t: f32| [cx + a * 0.85 * t.cos(), cy + b * 0.85 * t.sin()];
    triangle(at(theta - spread), tail, at(theta + spread))
}

fn speech(r: RectF, tail: [f32; 2]) -> Vec<Path> {
    let radius = (r.w.min(r.h) * 0.3).clamp(4.0, 16.0);
    let mut parts: Vec<Path> = rounded_rect(r, radius).into_iter().collect();
    if r.contains(tail[0], tail[1]) {
        return parts;
    }
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let (dx, dy) = (tail[0] - cx, tail[1] - cy);
    let base = (r.w.min(r.h) * 0.45).clamp(12.0, 48.0);
    // The base sits on the edge facing the tail, slid towards it but clear
    // of the rounded corners; it starts a pixel inside so the parts meet.
    let tri = if dx.abs() * r.h > dy.abs() * r.w {
        let x = if dx > 0.0 { r.right() - 1.0 } else { r.x + 1.0 };
        let lo = r.y + radius + base / 2.0;
        let hi = (r.bottom() - radius - base / 2.0).max(lo);
        let y = tail[1].clamp(lo, hi);
        triangle([x, y - base / 2.0], tail, [x, y + base / 2.0])
    } else {
        let y = if dy > 0.0 { r.bottom() - 1.0 } else { r.y + 1.0 };
        let lo = r.x + radius + base / 2.0;
        let hi = (r.right() - radius - base / 2.0).max(lo);
        let x = (cx + (tail[0] - cx) * 0.5).clamp(lo, hi);
        triangle([x - base / 2.0, y], tail, [x + base / 2.0, y])
    };
    parts.extend(tri);
    parts
}

fn oval(r: RectF, tail: [f32; 2]) -> Vec<Path> {
    let (cx, cy, a, b) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0, r.h / 2.0);
    let mut parts: Vec<Path> = ellipse(cx, cy, a, b).into_iter().collect();
    if !inside_ellipse(tail, cx, cy, a, b) {
        parts.extend(wedge(cx, cy, a, b, tail, 0.22));
    }
    parts
}

/// Bumps around an ellipse make the cloud; three shrinking puffs lead off
/// towards the tail.
fn thought(r: RectF, tail: [f32; 2]) -> Vec<Path> {
    let bump = (r.w.min(r.h) * 0.16).clamp(6.0, 36.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let (a, b) = ((r.w / 2.0 - bump).max(1.0), (r.h / 2.0 - bump).max(1.0));
    let mut parts: Vec<Path> = ellipse(cx, cy, a, b).into_iter().collect();
    let perimeter = PI * (3.0 * (a + b) - ((3.0 * a + b) * (a + 3.0 * b)).sqrt());
    let n = ((perimeter / (bump * 1.3)).round() as usize).max(6);
    for i in 0..n {
        let t = TAU * i as f32 / n as f32;
        let rad = if i % 2 == 0 { bump } else { bump * 0.82 };
        parts.extend(PathBuilder::from_circle(cx + a * t.cos(), cy + b * t.sin(), rad));
    }
    let (oa, ob) = (a + bump, b + bump);
    if !inside_ellipse(tail, cx, cy, oa, ob) {
        let (dx, dy) = (tail[0] - cx, tail[1] - cy);
        let t = 1.0 / ((dx / oa).powi(2) + (dy / ob).powi(2)).sqrt();
        let start = [cx + dx * t, cy + dy * t];
        for (f, k) in [(0.22, 0.5), (0.58, 0.34), (0.9, 0.22)] {
            let p = [start[0] + (tail[0] - start[0]) * f, start[1] + (tail[1] - start[1]) * f];
            parts.extend(PathBuilder::from_circle(p[0], p[1], (bump * k).max(2.5)));
        }
    }
    parts
}

/// A starburst with uneven spikes, plus a spike that reaches the tail.
fn shout(r: RectF, tail: [f32; 2]) -> Vec<Path> {
    let (cx, cy, a, b) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0, r.h / 2.0);
    const SPIKES: usize = 14;
    const OUTER: [f32; 4] = [1.0, 0.88, 0.96, 0.84];
    let mut pb = PathBuilder::new();
    for k in 0..SPIKES * 2 {
        let t = TAU * k as f32 / (SPIKES * 2) as f32 - PI / 2.0;
        let f = if k % 2 == 0 { OUTER[(k / 2) % OUTER.len()] } else { 0.72 };
        let (x, y) = (cx + a * f * t.cos(), cy + b * f * t.sin());
        if k == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.close();
    let mut parts: Vec<Path> = pb.finish().into_iter().collect();
    if !inside_ellipse(tail, cx, cy, a, b) {
        parts.extend(wedge(cx, cy, a * 0.8, b * 0.8, tail, 0.16));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_point_leaves_the_box_towards_the_target() {
        let r = RectF::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(edge_point(r, [200.0, 25.0], 0.0), Some([100.0, 25.0]));
        assert_eq!(edge_point(r, [50.0, 125.0], 0.0), Some([50.0, 50.0]));
        assert_eq!(edge_point(r, [60.0, 30.0], 0.0), None);
    }

    #[test]
    fn every_style_has_a_body_and_reaches_its_tail() {
        let r = RectF::new(50.0, 50.0, 120.0, 70.0);
        let tail = [20.0, 200.0];
        for parts in [speech(r, tail), oval(r, tail), thought(r, tail), shout(r, tail)] {
            assert!(parts.len() >= 2);
            let reach = parts.iter().map(|p| p.bounds().bottom()).fold(0.0f32, f32::max);
            assert!(reach > 190.0, "tail stops at {reach}");
        }
        // A tail inside the body draws no tail at all.
        assert_eq!(speech(r, [100.0, 80.0]).len(), 1);
    }
}
