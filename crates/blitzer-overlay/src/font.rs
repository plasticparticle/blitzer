//! Minimal 5x7 bitmap font: digits, `x`, and the handful of letters the
//! `▸ V: record` mode hint needs. Each glyph is 7 rows of 5 bits
//! (MSB = leftmost column).

use tiny_skia::{Paint, PixmapMut, Transform};

pub const GLYPH_W: i32 = 5;
pub const GLYPH_H: i32 = 7;
/// Horizontal advance including one column of spacing.
pub const ADVANCE: i32 = GLYPH_W + 1;

const DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111], // 2
    [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];
const LOWER_X: [u8; 7] = [0b00000, 0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001];
const MINUS: [u8; 7] = [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000];
// Letters used by the `▸ V: record` hint (one case each: the label is the
// only text this font renders, so `V` and `v` share a glyph and so on).
const UPPER_V: [u8; 7] = [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100];
const LOWER_R: [u8; 7] = [0b00000, 0b00000, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000];
const LOWER_E: [u8; 7] = [0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110];
const LOWER_C: [u8; 7] = [0b00000, 0b00000, 0b01110, 0b10001, 0b10000, 0b10001, 0b01110];
const LOWER_O: [u8; 7] = [0b00000, 0b00000, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110];
const LOWER_D: [u8; 7] = [0b00001, 0b00001, 0b01101, 0b10011, 0b10001, 0b10001, 0b01111];
const COLON: [u8; 7] = [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000];
/// Right-pointing marker used as the `▸` of the hint.
const TRIANGLE: [u8; 7] = [0b00000, 0b01000, 0b01100, 0b01110, 0b01100, 0b01000, 0b00000];

fn glyph(c: char) -> Option<&'static [u8; 7]> {
    match c {
        '0'..='9' => Some(&DIGITS[(c as u8 - b'0') as usize]),
        'x' | 'X' | '×' => Some(&LOWER_X),
        '-' => Some(&MINUS),
        'v' | 'V' => Some(&UPPER_V),
        'r' | 'R' => Some(&LOWER_R),
        'e' | 'E' => Some(&LOWER_E),
        'c' | 'C' => Some(&LOWER_C),
        'o' | 'O' => Some(&LOWER_O),
        'd' | 'D' => Some(&LOWER_D),
        ':' => Some(&COLON),
        '▸' | '>' => Some(&TRIANGLE),
        _ => None,
    }
}

/// Width in pixels of `text` at pixel size `px` (unknown glyphs render as a space).
pub fn text_width(text: &str, px: i32) -> i32 {
    let n = text.chars().count() as i32;
    if n == 0 {
        0
    } else {
        (n * ADVANCE - 1) * px
    }
}

/// Draws `text` with its top-left corner at (`x`, `y`), each font pixel `px`
/// units square. Coordinates are in the space `t` maps to device pixels: the
/// overlay passes its logical→device scale transform, so (`x`, `y`, `px`) are
/// logical units.
pub fn draw_text(pm: &mut PixmapMut, text: &str, x: i32, y: i32, px: i32, paint: &Paint, t: Transform) {
    let mut cx = x;
    for c in text.chars() {
        if let Some(rows) = glyph(c) {
            for (ry, bits) in rows.iter().enumerate() {
                for col in 0..GLYPH_W {
                    if bits & (0b10000 >> col) != 0 {
                        let rx = (cx + col * px) as f32;
                        let ryy = (y + ry as i32 * px) as f32;
                        if let Some(r) = tiny_skia::Rect::from_xywh(rx, ryy, px as f32, px as f32) {
                            pm.fill_rect(r, paint, t, None);
                        }
                    }
                }
            }
        }
        cx += ADVANCE * px;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_width_counts_advances() {
        assert_eq!(text_width("", 2), 0);
        assert_eq!(text_width("0", 1), GLYPH_W);
        // n glyphs = n advances minus the trailing spacing column, times px.
        assert_eq!(text_width("1280x720", 2), (8 * ADVANCE - 1) * 2);
    }

    #[test]
    fn every_label_glyph_is_covered() {
        for c in "0123456789x-▸V: record".chars() {
            assert!(glyph(c).is_some() || c == ' ', "missing glyph for {c:?}");
        }
    }

    #[test]
    fn glyph_rows_fit_five_columns() {
        for c in "0123456789x-▸V:record".chars() {
            let rows = glyph(c).unwrap();
            assert!(rows.iter().all(|r| *r < 0b100000), "{c:?} uses more than {GLYPH_W} columns");
        }
    }
}
