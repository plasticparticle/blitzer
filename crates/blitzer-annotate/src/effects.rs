//! Pixel effects on premultiplied RGBA8 buffers: box blur (×3 ≈ Gaussian),
//! pixelate, edge-sampled fill, drop shadow mask.

use crate::model::{Color, SampleMode};
use tiny_skia::Pixmap;

/// Three-pass box blur of `radius` restricted to the rectangle.
pub fn blur_rect(pm: &mut Pixmap, x: u32, y: u32, w: u32, h: u32, radius: u32) {
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let pw = pm.width() as usize;
    let data = pm.data_mut();
    let mut region = extract(data, pw, x, y, w, h);
    let mut tmp = vec![0u8; region.len()];
    // Three box passes approximate a Gaussian of sigma ≈ radius/1.5.
    let r = (radius as f32 / 1.7).ceil().max(1.0) as usize;
    for _ in 0..3 {
        box_h(&region, &mut tmp, w as usize, h as usize, r);
        box_v(&tmp, &mut region, w as usize, h as usize, r);
    }
    insert(data, pw, x, y, w, h, &region);
}

fn extract(data: &[u8], pw: usize, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h as usize {
        let start = ((y as usize + row) * pw + x as usize) * 4;
        out.extend_from_slice(&data[start..start + w as usize * 4]);
    }
    out
}

fn insert(data: &mut [u8], pw: usize, x: u32, y: u32, w: u32, h: u32, region: &[u8]) {
    for row in 0..h as usize {
        let start = ((y as usize + row) * pw + x as usize) * 4;
        data[start..start + w as usize * 4].copy_from_slice(&region[row * w as usize * 4..(row + 1) * w as usize * 4]);
    }
}

fn box_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    for y in 0..h {
        let row = &src[y * w * 4..(y + 1) * w * 4];
        let mut acc = [0u32; 4];
        let mut count = 0u32;
        // Initial window [0, r]
        for x in 0..=r.min(w - 1) {
            for c in 0..4 {
                acc[c] += row[x * 4 + c] as u32;
            }
            count += 1;
        }
        for x in 0..w {
            for c in 0..4 {
                dst[(y * w + x) * 4 + c] = (acc[c] / count.max(1)) as u8;
            }
            // slide: add x+r+1, remove x-r
            if x + r + 1 < w {
                for c in 0..4 {
                    acc[c] += row[(x + r + 1) * 4 + c] as u32;
                }
                count += 1;
            }
            if x >= r {
                for c in 0..4 {
                    acc[c] -= row[(x - r) * 4 + c] as u32;
                }
                count -= 1;
            }
        }
    }
}

fn box_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    for x in 0..w {
        let mut acc = [0u32; 4];
        let mut count = 0u32;
        for y in 0..=r.min(h - 1) {
            for c in 0..4 {
                acc[c] += src[(y * w + x) * 4 + c] as u32;
            }
            count += 1;
        }
        for y in 0..h {
            for c in 0..4 {
                dst[(y * w + x) * 4 + c] = (acc[c] / count.max(1)) as u8;
            }
            if y + r + 1 < h {
                for c in 0..4 {
                    acc[c] += src[((y + r + 1) * w + x) * 4 + c] as u32;
                }
                count += 1;
            }
            if y >= r {
                for c in 0..4 {
                    acc[c] -= src[((y - r) * w + x) * 4 + c] as u32;
                }
                count -= 1;
            }
        }
    }
}

/// Replaces each `block × block` cell with its average colour.
pub fn pixelate_rect(pm: &mut Pixmap, x: u32, y: u32, w: u32, h: u32, block: u32) {
    let block = block.max(2) as usize;
    let pw = pm.width() as usize;
    let data = pm.data_mut();
    let mut by = 0usize;
    while by < h as usize {
        let bh = block.min(h as usize - by);
        let mut bx = 0usize;
        while bx < w as usize {
            let bw = block.min(w as usize - bx);
            let mut acc = [0u64; 4];
            for yy in 0..bh {
                for xx in 0..bw {
                    let i = ((y as usize + by + yy) * pw + x as usize + bx + xx) * 4;
                    for c in 0..4 {
                        acc[c] += data[i + c] as u64;
                    }
                }
            }
            let n = (bw * bh) as u64;
            let avg = [(acc[0] / n) as u8, (acc[1] / n) as u8, (acc[2] / n) as u8, (acc[3] / n) as u8];
            for yy in 0..bh {
                for xx in 0..bw {
                    let i = ((y as usize + by + yy) * pw + x as usize + bx + xx) * 4;
                    data[i..i + 4].copy_from_slice(&avg);
                }
            }
            bx += block;
        }
        by += block;
    }
}

/// Median colour of the pixels sampled along the rectangle's edge (or inside).
pub fn sample_color(pm: &Pixmap, x: u32, y: u32, w: u32, h: u32, mode: SampleMode) -> [u8; 4] {
    let pw = pm.width() as usize;
    let data = pm.data();
    let mut samples: Vec<[u8; 4]> = vec![];
    let px = |xx: u32, yy: u32| -> [u8; 4] {
        let i = (yy as usize * pw + xx as usize) * 4;
        [data[i], data[i + 1], data[i + 2], data[i + 3]]
    };
    match mode {
        SampleMode::Inside | SampleMode::Color => {
            for yy in (y..y + h).step_by(2) {
                for xx in (x..x + w).step_by(2) {
                    samples.push(px(xx, yy));
                }
            }
        }
        SampleMode::Edges => {
            // One pixel ring just outside the rect when possible, else the border itself.
            let x0 = x.saturating_sub(1);
            let y0 = y.saturating_sub(1);
            let x1 = (x + w).min(pm.width() - 1);
            let y1 = (y + h).min(pm.height() - 1);
            for xx in x0..=x1 {
                samples.push(px(xx, y0));
                samples.push(px(xx, y1));
            }
            for yy in y0..=y1 {
                samples.push(px(x0, yy));
                samples.push(px(x1, yy));
            }
        }
    }
    if samples.is_empty() {
        return [0, 0, 0, 0];
    }
    let mut out = [0u8; 4];
    for c in 0..4 {
        let mut v: Vec<u8> = samples.iter().map(|s| s[c]).collect();
        v.sort_unstable();
        out[c] = v[v.len() / 2];
    }
    out
}

pub fn fill_rect_raw(pm: &mut Pixmap, x: u32, y: u32, w: u32, h: u32, rgba_premul: [u8; 4]) {
    let pw = pm.width() as usize;
    let data = pm.data_mut();
    for yy in y..y + h {
        for xx in x..x + w {
            let i = (yy as usize * pw + xx as usize) * 4;
            data[i..i + 4].copy_from_slice(&rgba_premul);
        }
    }
}

pub fn premultiply(c: Color) -> [u8; 4] {
    let a = c.a as u32;
    [((c.r as u32 * a + 127) / 255) as u8, ((c.g as u32 * a + 127) / 255) as u8, ((c.b as u32 * a + 127) / 255) as u8, c.a]
}

/// A contour `width` px wide around the opaque pixels of `src`, filled with
/// `color` (premultiplied). Distances come from an exact Euclidean distance
/// transform, and coverage falls off over the outermost pixel, so the outer
/// edge is anti-aliased and corners are round at any width.
pub fn outline_of(src: &Pixmap, width: f32, color: Color) -> Pixmap {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let mut out = Pixmap::new(src.width(), src.height()).expect("pixmap");
    if w == 0 || h == 0 || width <= 0.0 {
        return out;
    }
    // Faint anti-aliasing fringe does not count as inside; it would thicken
    // the contour by up to a pixel.
    let mut dist: Vec<f64> = src.data().iter().skip(3).step_by(4).map(|&a| if a > 48 { 0.0 } else { INF }).collect();
    let n = w.max(h);
    let (mut f, mut d, mut v, mut z) = (vec![0.0; n], vec![0.0; n], vec![0usize; n], vec![0.0; n + 1]);
    for x in 0..w {
        for y in 0..h {
            f[y] = dist[y * w + x];
        }
        distance_1d(&f[..h], &mut d[..h], &mut v, &mut z);
        for y in 0..h {
            dist[y * w + x] = d[y];
        }
    }
    for y in 0..h {
        f[..w].copy_from_slice(&dist[y * w..y * w + w]);
        distance_1d(&f[..w], &mut d[..w], &mut v, &mut z);
        dist[y * w..y * w + w].copy_from_slice(&d[..w]);
    }
    let pc = premultiply(color);
    let data = out.data_mut();
    for (i, d2) in dist.iter().enumerate() {
        let px = &mut data[i * 4..i * 4 + 4];
        // Distances run between pixel centres; the silhouette's edge lies half a
        // pixel out from its own centre, and coverage is measured to the far
        // side of the pixel: width - (d - 0.5) + 0.5.
        let coverage = (width as f64 + 1.0 - d2.sqrt()).clamp(0.0, 1.0);
        if coverage > 0.0 {
            for c in 0..4 {
                px[c] = (pc[c] as f64 * coverage).round() as u8;
            }
        }
    }
    out
}

const INF: f64 = 1e20;

/// Felzenszwalb–Huttenlocher 1-D squared distance transform of `f` into `d`.
fn distance_1d(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let parabola = |q: usize, p: usize| ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2 * q - 2 * p) as f64;
    let mut k = 0usize;
    v[0] = 0;
    z[0] = -INF;
    z[1] = INF;
    for q in 1..n {
        let mut s = parabola(q, v[k]);
        while s <= z[k] {
            k -= 1;
            s = parabola(q, v[k]);
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = INF;
    }
    k = 0;
    for (q, dq) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let dx = q as f64 - v[k] as f64;
        *dq = dx * dx + f[v[k]];
    }
}

/// Builds a blurred, coloured silhouette of `mask` (alpha only) for drop shadows.
pub fn shadow_of(mask: &Pixmap, blur: u32, color: Color) -> Pixmap {
    let mut pm = Pixmap::new(mask.width(), mask.height()).expect("pixmap");
    let src = mask.data();
    let dst = pm.data_mut();
    let pc = premultiply(color);
    for i in 0..(src.len() / 4) {
        let a = src[i * 4 + 3] as u32;
        for c in 0..4 {
            dst[i * 4 + c] = ((pc[c] as u32 * a + 127) / 255) as u8;
        }
    }
    let (w, h) = (pm.width(), pm.height());
    blur_rect(&mut pm, 0, 0, w, h, blur);
    pm
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pixelate_averages_blocks() {
        let mut pm = Pixmap::new(4, 4).unwrap();
        let d = pm.data_mut();
        for i in 0..16 {
            d[i * 4] = if i % 2 == 0 { 0 } else { 200 };
            d[i * 4 + 3] = 255;
        }
        pixelate_rect(&mut pm, 0, 0, 4, 4, 2);
        assert!(pm.data().chunks(4).all(|p| p[0] == 100 && p[3] == 255));
    }
    #[test]
    fn blur_preserves_flat_regions() {
        let mut pm = Pixmap::new(16, 16).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        blur_rect(&mut pm, 2, 2, 10, 10, 5);
        assert!(pm.data().chunks(4).all(|p| p == [10, 20, 30, 255]));
    }
    #[test]
    fn outline_rings_the_silhouette() {
        let mut pm = Pixmap::new(21, 21).unwrap();
        fill_rect_raw(&mut pm, 10, 10, 1, 1, [255, 255, 255, 255]);
        let out = outline_of(&pm, 3.0, Color::rgb(255, 0, 0));
        let alpha = |x: usize, y: usize| out.data()[(y * 21 + x) * 4 + 3];
        assert_eq!(alpha(10, 10), 255, "covers the shape itself");
        assert_eq!(alpha(13, 10), 255, "full at the stated width");
        assert_eq!(alpha(12, 12), 255, "round, not square: distance 2.83");
        assert_eq!(alpha(13, 13), 0, "distance 4.24 is outside a 3px contour");
        assert!(alpha(14, 10) == 0 && alpha(10, 14) == 0);
        assert_eq!(out.data()[(10 * 21 + 13) * 4], 255, "premultiplied red");
    }
    #[test]
    fn edge_sample_median() {
        let mut pm = Pixmap::new(10, 10).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(50, 60, 70, 255));
        fill_rect_raw(&mut pm, 3, 3, 4, 4, [255, 0, 0, 255]);
        let c = sample_color(&pm, 3, 3, 4, 4, SampleMode::Edges);
        assert_eq!(c, [50, 60, 70, 255]);
    }
}
