//! The window's opening size: hug the screenshot, never exceed the screen.
//!
//! A screenshot is in physical pixels, the window in logical ones, so the
//! image is divided by the monitor's scale first. That opens it at the size
//! it had on screen; `canvas::fit` then zooms it to whatever space is left,
//! never above 100 %.

/// `adw::HeaderBar` at the default text size.
const HEADER_H: i32 = 47;
/// The settings sidebar, shown on open (`max_sidebar_width`).
const SIDEBAR_W: i32 = 340;
/// The narrowest the sidebar gets (`min_sidebar_width`); the panel is
/// tallest there, because its rows wrap.
pub const SIDEBAR_MIN_W: i32 = 280;
/// Free space around the image, so it does not touch the window edge.
const PAD: i32 = 24;
/// Smallest opening size. GTK widens it further if the header needs it.
const MIN: (i32, i32) = (640, 420);
/// Left free on each side of the usable area for Hyprland's gaps and border.
const EDGE: i32 = 16;
/// Used when no monitor can be found at all.
const FALLBACK: (i32, i32) = (1200, 800);

/// `image` is in pixels; `screen` is the usable logical area and its scale.
pub fn initial_size(image: (u32, u32), screen: Option<((i32, i32), f64)>) -> (i32, i32) {
    let Some(((sw, sh), scale)) = screen.filter(|((w, h), s)| *w > 0 && *h > 0 && *s > 0.0) else {
        return FALLBACK;
    };
    let iw = (image.0 as f64 / scale).ceil() as i32;
    let ih = (image.1 as f64 / scale).ceil() as i32;
    let want = (iw + SIDEBAR_W + PAD, ih + HEADER_H + PAD);
    let max = ((sw - 2 * EDGE).max(MIN.0), (sh - 2 * EDGE).max(MIN.1));
    (want.0.clamp(MIN.0, max.0), want.1.clamp(MIN.1, max.1))
}

/// Grows the opening height `h` so a panel `panel_h` tall fits under the
/// header without scrolling, but never beyond the usable screen height.
pub fn fit_panel(h: i32, panel_h: i32, screen: Option<((i32, i32), f64)>) -> i32 {
    let max = match screen.filter(|((w, h), s)| *w > 0 && *h > 0 && *s > 0.0) {
        Some(((_, sh), _)) => (sh - 2 * EDGE).max(MIN.1),
        None => FALLBACK.1,
    };
    h.max((panel_h + HEADER_H).min(max))
}

/// The usable area and scale of the monitor the window will open on.
/// Hyprland opens new windows on the focused monitor and knows how much of
/// it the bar takes; GDK cannot say either before the window is mapped, so
/// it is only the fallback.
pub fn current_screen() -> Option<((i32, i32), f64)> {
    if let Ok(monitors) = blitzer_core::hypr::monitors() {
        if let Some(m) = monitors.iter().find(|m| m.focused).or(monitors.first()) {
            let r = m.usable();
            return Some(((r.w, r.h), m.scale));
        }
    }
    use gtk4::{gdk, prelude::*};
    let display = gdk::Display::default()?;
    let monitor = display.monitors().item(0)?.downcast::<gdk::Monitor>().ok()?;
    let g = monitor.geometry();
    Some(((g.width(), g.height()), monitor.scale_factor() as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    const QHD: Option<((i32, i32), f64)> = Some(((2560, 1414), 1.0));

    #[test]
    fn a_small_shot_gets_a_window_around_it() {
        assert_eq!(initial_size((800, 500), QHD), (800 + SIDEBAR_W + PAD, 500 + HEADER_H + PAD));
    }

    #[test]
    fn a_full_screen_shot_is_capped_at_the_usable_area() {
        assert_eq!(initial_size((2560, 1440), QHD), (2560 - 2 * EDGE, 1414 - 2 * EDGE));
        assert_eq!(initial_size((10_000, 300), QHD).0, 2560 - 2 * EDGE);
    }

    #[test]
    fn a_tiny_shot_still_fits_the_tools() {
        assert_eq!(initial_size((20, 20), QHD), MIN);
    }

    #[test]
    fn hidpi_shots_open_at_their_on_screen_size() {
        // A 2x monitor: a 1600×1000 px shot covered 800×500 logical px.
        assert_eq!(initial_size((1600, 1000), Some(((1920, 1080), 2.0))), initial_size((800, 500), QHD));
    }

    #[test]
    fn a_small_shot_opens_tall_enough_for_the_settings() {
        let (_, h) = initial_size((300, 120), QHD);
        assert_eq!(fit_panel(h, 900, QHD), 900 + HEADER_H);
        // A tall shot already leaves room: unchanged.
        assert_eq!(fit_panel(1200, 900, QHD), 1200);
        // Never taller than the screen; the panel scrolls then.
        assert_eq!(fit_panel(h, 5000, QHD), 1414 - 2 * EDGE);
        assert_eq!(fit_panel(h, 5000, None), FALLBACK.1);
    }

    #[test]
    fn no_monitor_falls_back() {
        assert_eq!(initial_size((800, 500), None), FALLBACK);
        assert_eq!(initial_size((800, 500), Some(((0, 0), 1.0))), FALLBACK);
    }
}
