use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Integer pixel rectangle in global (layout) coordinates, the same space
/// `hyprctl`, `slurp` and `grim -g` use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
    pub fn area(&self) -> i64 {
        self.w as i64 * self.h as i64
    }
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r > x && b > y {
            Some(Rect::new(x, y, r - x, b - y))
        } else {
            None
        }
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect::new(x, y, r - x, b - y)
    }
    /// Normalise a rectangle given by two corners (any order).
    pub fn from_corners(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        let x = x0.min(x1);
        let y = y0.min(y1);
        Rect::new(x, y, (x0 - x1).abs(), (y0 - y1).abs())
    }
    /// `slurp`/`grim -g` format: `x,y wxh`.
    pub fn to_slurp(&self) -> String {
        format!("{},{} {}x{}", self.x, self.y, self.w, self.h)
    }
    /// Translate so `origin` becomes (0,0).
    pub fn relative_to(&self, origin: &Rect) -> Rect {
        Rect::new(self.x - origin.x, self.y - origin.y, self.w, self.h)
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_slurp())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("invalid geometry `{0}` (expected `x,y wxh`)")]
pub struct ParseRectError(String);

impl FromStr for Rect {
    type Err = ParseRectError;
    /// Parses `x,y wxh` (slurp) and also `x,y,w,h`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseRectError(s.to_string());
        let t = s.trim();
        let nums: Vec<i32> = if t.contains(' ') {
            let (pos, size) = t.split_once(' ').ok_or_else(err)?;
            let (x, y) = pos.split_once(',').ok_or_else(err)?;
            let (w, h) = size.split_once('x').ok_or_else(err)?;
            [x, y, w, h].iter().map(|p| p.trim().parse().map_err(|_| err())).collect::<Result<_, _>>()?
        } else {
            t.split(',').map(|p| p.trim().parse().map_err(|_| err())).collect::<Result<_, _>>()?
        };
        if nums.len() != 4 {
            return Err(err());
        }
        Ok(Rect::new(nums[0], nums[1], nums[2], nums[3]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_roundtrip() {
        let r: Rect = "10,20 300x400".parse().unwrap();
        assert_eq!(r, Rect::new(10, 20, 300, 400));
        assert_eq!(r.to_slurp(), "10,20 300x400");
        let r2: Rect = "1,2,3,4".parse().unwrap();
        assert_eq!(r2, Rect::new(1, 2, 3, 4));
        assert!("garbage".parse::<Rect>().is_err());
    }
    #[test]
    fn corners_and_intersect() {
        let r = Rect::from_corners(100, 100, 10, 20);
        assert_eq!(r, Rect::new(10, 20, 90, 80));
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Some(Rect::new(5, 5, 5, 5)));
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert!(a.intersect(&Rect::new(20, 20, 1, 1)).is_none());
    }
}
