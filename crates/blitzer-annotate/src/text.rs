//! Text layout and rasterisation with fontdb (discovery) + fontdue (glyphs).
//!
//! Deterministic given the same font file, which is what the golden tests
//! rely on: they pin a font via `BLITZER_FONT_FILE`.

use crate::model::Font;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub struct LoadedFont {
    pub font: fontdue::Font,
    pub name: String,
}

struct Cache {
    db: fontdb::Database,
    fonts: HashMap<String, Option<Arc<LoadedFont>>>,
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| {
        let mut db = fontdb::Database::new();
        if let Some(f) = std::env::var_os("BLITZER_FONT_FILE") {
            let _ = db.load_font_file(f);
        } else {
            db.load_system_fonts();
        }
        db.set_sans_serif_family("DejaVu Sans");
        Mutex::new(Cache { db, fonts: HashMap::new() })
    })
}

fn key(font: &Font) -> String {
    format!("{}|{}|{}", font.family, font.weight, font.italic)
}

/// Resolves a family/weight/style to a loaded fontdue font (cached).
pub fn load(font: &Font) -> Option<Arc<LoadedFont>> {
    let mut c = cache().lock().ok()?;
    let k = key(font);
    if let Some(f) = c.fonts.get(&k) {
        return f.clone();
    }
    let fam = match font.family.as_str() {
        "sans-serif" | "sans" | "" => fontdb::Family::SansSerif,
        "serif" => fontdb::Family::Serif,
        "monospace" | "mono" => fontdb::Family::Monospace,
        other => fontdb::Family::Name(other),
    };
    let families = [fam, fontdb::Family::SansSerif, fontdb::Family::Serif, fontdb::Family::Monospace];
    let query =
        fontdb::Query { families: &families, weight: fontdb::Weight(font.weight), stretch: fontdb::Stretch::Normal, style: if font.italic { fontdb::Style::Italic } else { fontdb::Style::Normal } };
    let id = c.db.query(&query).or_else(|| c.db.faces().next().map(|f| f.id));
    let loaded = id.and_then(|id| {
        let name = c.db.face(id).map(|f| f.post_script_name.clone()).unwrap_or_default();
        c.db.with_face_data(id, |data, index| fontdue::Font::from_bytes(data, fontdue::FontSettings { collection_index: index, scale: 40.0, load_substitutions: true }).ok())
            .flatten()
            .map(|font| Arc::new(LoadedFont { font, name }))
    });
    c.fonts.insert(k, loaded.clone());
    loaded
}

pub struct Glyph {
    pub x: f32,
    pub y: f32,
    pub w: usize,
    pub h: usize,
    pub coverage: Vec<u8>,
}

pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub line_height: f32,
    pub glyphs: Vec<Glyph>,
}

/// Lays out multi-line text at origin (0,0), top-left anchored.
pub fn layout(font: &Font, text: &str) -> Option<Layout> {
    let lf = load(font)?;
    let f = &lf.font;
    let size = font.size.clamp(1.0, crate::model::limits::FONT_SIZE);
    let metrics = f.horizontal_line_metrics(size)?;
    let line_height = (metrics.ascent - metrics.descent + metrics.line_gap).ceil();
    let mut glyphs = vec![];
    let mut width: f32 = 0.0;
    let mut y = 0.0f32;
    for line in text.split('\n') {
        let mut x = 0.0f32;
        let mut prev: Option<char> = None;
        for ch in line.chars() {
            if let Some(p) = prev {
                if let Some(k) = f.horizontal_kern(p, ch, size) {
                    x += k;
                }
            }
            let (m, bitmap) = f.rasterize(ch, size);
            glyphs.push(Glyph { x: x + m.xmin as f32, y: y + metrics.ascent - m.ymin as f32 - m.height as f32, w: m.width, h: m.height, coverage: bitmap });
            x += m.advance_width;
            prev = Some(ch);
        }
        width = width.max(x);
        y += line_height;
    }
    Some(Layout { width: width.ceil(), height: y.ceil(), line_height, glyphs })
}

/// Where a caret sits before each character of `text` and after the last
/// one (`chars().count() + 1` positions, relative to the text's top-left),
/// plus the line height. Advances and kerning match [`layout`].
pub fn carets(font: &Font, text: &str) -> (Vec<[f32; 2]>, f32) {
    let size = font.size.clamp(1.0, crate::model::limits::FONT_SIZE);
    let lf = load(font);
    let metrics = lf.as_ref().and_then(|l| l.font.horizontal_line_metrics(size));
    let line_height = metrics.map(|m| (m.ascent - m.descent + m.line_gap).ceil()).unwrap_or(size * 1.2);
    let mut out = Vec::with_capacity(text.len() + 1);
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        out.push([x, y]);
        if ch == '\n' {
            x = 0.0;
            y += line_height;
            prev = None;
            continue;
        }
        match &lf {
            Some(l) => {
                if let Some(k) = prev.and_then(|p| l.font.horizontal_kern(p, ch, size)) {
                    x += k;
                }
                x += l.font.metrics(ch, size).advance_width;
            }
            None => x += size * 0.6,
        }
        prev = Some(ch);
    }
    out.push([x, y]);
    (out, line_height)
}

/// Text extent (width, height) without rasterising bitmaps for callers that
/// only need bounds.
pub fn measure(font: &Font, text: &str) -> (f32, f32) {
    layout(font, text).map(|l| (l.width, l.height)).unwrap_or((font.size * 0.6 * text.chars().count() as f32, font.size * 1.2))
}

/// Draws text into a pixmap at (x, y) top-left with the given colour.
pub fn draw(pixmap: &mut tiny_skia::Pixmap, font: &Font, text: &str, x: f32, y: f32, color: crate::model::Color) {
    let Some(lay) = layout(font, text) else { return };
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    let data = pixmap.data_mut();
    for g in &lay.glyphs {
        let gx = (x + g.x).round() as i32;
        let gy = (y + g.y).round() as i32;
        for row in 0..g.h {
            let py = gy + row as i32;
            if py < 0 || py >= h {
                continue;
            }
            for col in 0..g.w {
                let px = gx + col as i32;
                if px < 0 || px >= w {
                    continue;
                }
                let cov = g.coverage[row * g.w + col] as u32;
                if cov == 0 {
                    continue;
                }
                let a = (cov * color.a as u32 + 127) / 255;
                let idx = ((py * w + px) * 4) as usize;
                blend_premul(&mut data[idx..idx + 4], color, a as u8);
            }
        }
    }
}

/// Source-over of a straight-alpha colour with coverage alpha `a` onto a
/// premultiplied RGBA8 pixel.
#[inline]
pub fn blend_premul(dst: &mut [u8], c: crate::model::Color, a: u8) {
    let a = a as u32;
    let inv = 255 - a;
    let sr = (c.r as u32 * a + 127) / 255;
    let sg = (c.g as u32 * a + 127) / 255;
    let sb = (c.b as u32 * a + 127) / 255;
    dst[0] = (sr + (dst[0] as u32 * inv + 127) / 255).min(255) as u8;
    dst[1] = (sg + (dst[1] as u32 * inv + 127) / 255).min(255) as u8;
    dst[2] = (sb + (dst[2] as u32 * inv + 127) / 255).min(255) as u8;
    dst[3] = (a + (dst[3] as u32 * inv + 127) / 255).min(255) as u8;
}
