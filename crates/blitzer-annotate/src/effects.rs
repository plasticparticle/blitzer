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
    fn edge_sample_median() {
        let mut pm = Pixmap::new(10, 10).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(50, 60, 70, 255));
        fill_rect_raw(&mut pm, 3, 3, 4, 4, [255, 0, 0, 255]);
        let c = sample_color(&pm, 3, 3, 4, 4, SampleMode::Edges);
        assert_eq!(c, [50, 60, 70, 255]);
    }
}
