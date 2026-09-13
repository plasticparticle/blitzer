//! Minimal 5x7 bitmap font: digits and `x`, enough for a `WxH` size label.
//! Each glyph is 7 rows of 5 bits (MSB = leftmost column).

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

fn glyph(c: char) -> Option<&'static [u8; 7]> {
    match c {
        '0'..='9' => Some(&DIGITS[(c as u8 - b'0') as usize]),
        'x' | 'X' | '×' => Some(&LOWER_X),
        '-' => Some(&MINUS),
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

/// Draws `text` with its top-left corner at (`x`, `y`), each font pixel `px` device pixels.
pub fn draw_text(pm: &mut PixmapMut, text: &str, x: i32, y: i32, px: i32, paint: &Paint) {
    let mut cx = x;
    for c in text.chars() {
        if let Some(rows) = glyph(c) {
            for (ry, bits) in rows.iter().enumerate() {
                for col in 0..GLYPH_W {
                    if bits & (0b10000 >> col) != 0 {
                        let rx = (cx + col * px) as f32;
                        let ryy = (y + ry as i32 * px) as f32;
                        if let Some(r) = tiny_skia::Rect::from_xywh(rx, ryy, px as f32, px as f32) {
                            pm.fill_rect(r, paint, Transform::identity(), None);
                        }
                    }
                }
            }
        }
        cx += ADVANCE * px;
    }
}
