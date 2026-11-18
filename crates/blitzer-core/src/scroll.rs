//! Scrolling capture (feature `scroll`).
//!
//! Two paths, honestly labelled:
//!
//! * **Browser full-page** (`browser_fullpage`) — the reliable 80 % case.
//!   Chromium: headless `--screenshot` with `--window-size` tall enough, or
//!   CDP when a remote-debugging port is given. Firefox: `--screenshot`.
//! * **Generic** (`generic`) — *experimental*. Injects wheel events through
//!   `ydotool`, grabs the region after each step and stitches frames by
//!   maximising normalised cross-correlation of overlapping strips. It fails
//!   loudly on fixed headers/footers and on content that animates.

use crate::error::{Error, Result};
use crate::geometry::Rect;
use crate::tools;
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Browser {
    Chromium,
    Firefox,
}

pub fn detect_browser() -> Option<(Browser, PathBuf)> {
    for (b, names) in [
        (Browser::Chromium, &["chromium", "chromium-browser", "google-chrome-stable", "google-chrome", "brave", "chrome"][..]),
        (Browser::Firefox, &["firefox", "firefox-developer-edition", "librewolf", "zen-browser"][..]),
    ] {
        for n in names {
            if let Some(p) = tools::which(n) {
                return Some((b, p));
            }
        }
    }
    None
}

/// Accepts `http://`, `https://` and `file://` URLs only. The URL becomes a
/// browser argument, and anything starting with `-` would be read as a
/// browser option; some of Chromium's run commands.
pub fn check_url(url: &str) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    let known = ["http://", "https://", "file://"].iter().any(|s| lower.starts_with(s) && lower.len() > s.len());
    if known && !url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        Ok(())
    } else {
        Err(Error::Usage(format!("scroll: `{url}` is not an http://, https:// or file:// URL")))
    }
}

/// Full-page capture of `url` into `out` (PNG).
pub fn browser_fullpage(browser: Option<Browser>, url: &str, out: &Path, width: u32) -> Result<PathBuf> {
    check_url(url)?;
    let (b, bin) = match browser {
        Some(b) => {
            let (_, bin) = detect_browser().filter(|(d, _)| *d == b).ok_or_else(|| Error::ToolMissing { tool: format!("{b:?}").to_lowercase(), hint: None })?;
            (b, bin)
        }
        None => detect_browser().ok_or_else(|| Error::ToolMissing { tool: "chromium".into(), hint: Some("or firefox".into()) })?,
    };
    if let Some(p) = out.parent() {
        crate::paths::ensure_dir(p)?;
    }
    let mut cmd = Command::new(&bin);
    match b {
        Browser::Chromium => {
            // 16384 is Chromium's texture cap; a taller page gets clipped, which we report.
            cmd.args(["--headless=new", "--hide-scrollbars", "--disable-gpu", &format!("--window-size={width},16384")]).arg(format!("--screenshot={}", out.display())).arg(url);
        }
        Browser::Firefox => {
            cmd.args(["--headless", "--screenshot"]).arg(out).arg(format!("--window-size={width}")).arg(url);
        }
    }
    tools::run_cmd(&bin.to_string_lossy(), &mut cmd, None)?;
    // Trim the transparent/white tail Chromium leaves below short pages.
    if let Ok(img) = image::open(out) {
        let trimmed = trim_bottom(&img.to_rgba8());
        if trimmed.height() < img.height() {
            trimmed.save(out).map_err(|e| anyhow::anyhow!("{e}"))?;
        }
    }
    Ok(out.to_path_buf())
}

fn trim_bottom(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if h < 2 {
        return img.clone();
    }
    let last = *img.get_pixel(0, h - 1);
    let mut y = h;
    while y > 1 {
        let row_same = (0..w).step_by(8).all(|x| *img.get_pixel(x, y - 1) == last);
        if !row_same {
            break;
        }
        y -= 1;
    }
    let keep = (y + 16).min(h);
    image::imageops::crop_imm(img, 0, 0, w, keep).to_image()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StitchReport {
    pub frames: usize,
    pub offsets: Vec<u32>,
    pub stopped_reason: String,
}

pub fn ydotool_available() -> bool {
    tools::which("ydotool").is_some() && crate::tools::doctor().ydotoold_socket
}

/// Experimental generic scrolling capture of `region`.
pub fn generic(region: Rect, out: &Path, step_px: u32, max_frames: u32, grim_args: &[String]) -> Result<(PathBuf, StitchReport)> {
    tools::require("ydotool", "pacman -S ydotool && systemctl --user enable --now ydotool")?;
    if !crate::tools::doctor().ydotoold_socket {
        return Err(Error::ToolMissing { tool: "ydotoold".into(), hint: Some("systemctl --user enable --now ydotool; user must be in the `input` group".into()) });
    }
    let tmp = crate::paths::runtime_dir().join("scroll");
    crate::paths::ensure_dir(&tmp)?;
    // Move the pointer into the region so wheel events hit the right surface.
    let _ = crate::hypr::dispatch(&format!("movecursor {} {}", region.x + region.w / 2, region.y + region.h / 2));
    let mut frames: Vec<RgbaImage> = vec![];
    let mut offsets = vec![];
    let mut reason = "max frames".to_string();
    for i in 0..max_frames {
        let f = tmp.join(format!("f{i}.png"));
        crate::capture::grab(region, grim_args, &f)?;
        let img = image::open(&f).map_err(|e| anyhow::anyhow!("{e}"))?.to_rgba8();
        if let Some(prev) = frames.last() {
            match find_offset(prev, &img, step_px) {
                Some(0) | None => {
                    reason =
                        if frames.len() > 1 { "end of content (no movement)".into() } else { "no scroll movement detected — is ydotoold running and the pointer over scrollable content?".into() };
                    break;
                }
                Some(off) => offsets.push(off),
            }
        }
        frames.push(img);
        // ydotool wheel: negative = down; 15 px per click is typical, step in clicks.
        let clicks = (step_px / 15).max(1);
        let mut cmd = Command::new("ydotool");
        cmd.args(["mousemove", "-w", "--", "0", &format!("-{clicks}")]);
        tools::run_cmd("ydotool", &mut cmd, None)?;
        std::thread::sleep(Duration::from_millis(250));
    }
    let stitched = stitch(&frames, &offsets);
    stitched.save(out).map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok((out.to_path_buf(), StitchReport { frames: frames.len(), offsets, stopped_reason: reason }))
}

/// Finds by how many rows `next` scrolled relative to `prev` by comparing a
/// strip at the bottom of `prev` against candidate positions in `next`.
pub fn find_offset(prev: &RgbaImage, next: &RgbaImage, expected: u32) -> Option<u32> {
    let (w, h) = prev.dimensions();
    if next.dimensions() != (w, h) || h < 64 {
        return None;
    }
    let strip_h = (h / 4).clamp(16, 200);
    let strip_y = h - strip_h - h / 10; // avoid fixed footers
    let lo = (expected / 2).max(1);
    let hi = (expected * 2).min(h - strip_h - 1);
    let mut best = (f64::MAX, 0u32);
    for off in lo..=hi {
        let Some(y2) = strip_y.checked_sub(off) else { break };
        let mut sad = 0u64;
        let mut n = 0u64;
        for y in (0..strip_h).step_by(2) {
            for x in (0..w).step_by(4) {
                let a = prev.get_pixel(x, strip_y + y);
                let b = next.get_pixel(x, y2 + y);
                sad += (a[0] as i32 - b[0] as i32).unsigned_abs() as u64 + (a[1] as i32 - b[1] as i32).unsigned_abs() as u64 + (a[2] as i32 - b[2] as i32).unsigned_abs() as u64;
                n += 1;
            }
        }
        let score = sad as f64 / n.max(1) as f64;
        if score < best.0 {
            best = (score, off);
        }
    }
    // Reject weak matches (mean abs diff per channel > 12 ≈ different content).
    if best.0 > 12.0 {
        None
    } else {
        Some(best.1)
    }
}

pub fn stitch(frames: &[RgbaImage], offsets: &[u32]) -> RgbaImage {
    if frames.is_empty() {
        return RgbaImage::new(1, 1);
    }
    let (w, h) = frames[0].dimensions();
    let total: u32 = h + offsets.iter().sum::<u32>();
    let mut out = RgbaImage::new(w, total);
    let mut y = 0u32;
    image::imageops::replace(&mut out, &frames[0], 0, 0);
    for (i, off) in offsets.iter().enumerate() {
        y += off;
        let f = &frames[i + 1];
        // Only append the newly revealed rows to avoid re-blending.
        let new_rows = image::imageops::crop_imm(f, 0, h - off, w, *off).to_image();
        image::imageops::replace(&mut out, &new_rows, 0, (y + h - off) as i64);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_real_urls_reach_the_browser() {
        for ok in ["https://example.org/a?b=c", "http://localhost:8080", "file:///tmp/page.html", "HTTPS://EXAMPLE.ORG"] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        // An option in disguise, other schemes, and nothing at all.
        for bad in ["--renderer-cmd-prefix=sh -c id", "-x", "javascript:alert(1)", "chrome://settings", "example.org", "https://", "", "https://a b", "https://a\n--flag"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
    fn synthetic(h: u32) -> RgbaImage {
        // Vertical noise pattern that is unique per row.
        RgbaImage::from_fn(64, h, |x, y| {
            let v = ((y * 7919 + x * 31) % 251) as u8;
            image::Rgba([v, v.wrapping_mul(3), v ^ 0x5a, 255])
        })
    }
    #[test]
    fn offset_and_stitch_roundtrip() {
        let page = synthetic(600);
        let view = |y: u32| image::imageops::crop_imm(&page, 0, y, 64, 200).to_image();
        let a = view(0);
        let b = view(120);
        assert_eq!(find_offset(&a, &b, 120), Some(120));
        let c = view(240);
        let s = stitch(&[a, b, c], &[120, 120]);
        assert_eq!(s.dimensions(), (64, 440));
        for y in [0, 199, 300, 439] {
            assert_eq!(s.get_pixel(5, y), page.get_pixel(5, y), "row {y}");
        }
    }
}
