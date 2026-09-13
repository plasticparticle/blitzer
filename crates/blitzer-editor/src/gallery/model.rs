//! Pure helpers for the gallery: the kind filter, relative times and the two
//! tile labels.
//!
//! Nothing here touches a widget, so all of it is unit-tested. The one
//! concession is [`absolute_date`], which formats a unix timestamp in the
//! user's timezone through `glib::DateTime` — the editor has no `chrono`
//! dependency and hand-rolling a civil-date conversion would be worse than
//! calling the one that GLib already ships.

use blitzer_core::history::Entry;
use gtk::glib;
use gtk4 as gtk;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

/// The header bar's kind filter. The variant order is the dropdown's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Images,
    Videos,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Images, Filter::Videos];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Images => "Images",
            Filter::Videos => "Videos",
        }
    }

    pub fn labels() -> [&'static str; 3] {
        [Filter::All.label(), Filter::Images.label(), Filter::Videos.label()]
    }

    /// Maps the dropdown's selected index back to a filter; anything out of
    /// range (including `GTK_INVALID_LIST_POSITION`) means "All".
    pub fn from_index(i: u32) -> Filter {
        Self::ALL.get(i as usize).copied().unwrap_or(Filter::All)
    }

    /// Does a history row of this `kind` belong in the grid?
    pub fn accepts(self, kind: &str) -> bool {
        match self {
            Filter::All => true,
            Filter::Images => !is_video(kind),
            Filter::Videos => is_video(kind),
        }
    }
}

/// `blitzer record` writes `video`; every other kind is treated as an image.
pub fn is_video(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("video")
}

/// Seconds since the unix epoch, or 0 if the clock is before it.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// First tile line: the file name, or a placeholder for a pathological row.
pub fn tile_name(e: &Entry) -> String {
    e.path.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "(unnamed)".to_string())
}

/// `1920×1080` for an image, `m:ss` for a video.
pub fn size_label(e: &Entry) -> String {
    if is_video(&e.kind) && e.duration_ms > 0 {
        format_duration(e.duration_ms)
    } else if e.width > 0 && e.height > 0 {
        format!("{}×{}", e.width, e.height)
    } else {
        String::new()
    }
}

/// `m:ss`, or `h:mm:ss` once there is an hour to show.
pub fn format_duration(ms: u64) -> String {
    let secs = (ms + 500) / 1000;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Second, muted tile line: `2 minutes ago · 1920×1080`, plus a marker when
/// the file behind the row is gone.
pub fn meta_label(e: &Entry, now: i64) -> String {
    let mut s = humanise_at(e.created_at, now);
    let size = size_label(e);
    if !size.is_empty() {
        s.push_str(" · ");
        s.push_str(&size);
    }
    if !e.exists {
        s.push_str(" · missing");
    }
    s
}

/// Relative time against the current clock.
pub fn humanise(created_at: i64) -> String {
    humanise_at(created_at, now_unix())
}

/// Relative time against an explicit `now`, so it can be tested.
///
/// The day buckets are elapsed-time buckets, not calendar-day differences: a
/// capture 25 hours old reads "yesterday" even if that crosses two midnights.
/// Anything a week or more old gets an absolute date instead.
pub fn humanise_at(created_at: i64, now: i64) -> String {
    let d = now - created_at;
    match d {
        d if d < MINUTE => "just now".to_string(),
        d if d < 2 * MINUTE => "a minute ago".to_string(),
        d if d < HOUR => format!("{} minutes ago", d / MINUTE),
        d if d < 2 * HOUR => "an hour ago".to_string(),
        d if d < DAY => format!("{} hours ago", d / HOUR),
        d if d < 2 * DAY => "yesterday".to_string(),
        d if d < WEEK => format!("{} days ago", d / DAY),
        _ => absolute_date(created_at),
    }
}

/// `13 Sep 2026` in the user's timezone.
fn absolute_date(unix: i64) -> String {
    match glib::DateTime::from_unix_local(unix).and_then(|d| d.format("%e %b %Y")) {
        Ok(s) => s.trim().to_string(),
        Err(_) => "unknown date".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(kind: &str, created_at: i64) -> Entry {
        Entry {
            id: 1,
            path: PathBuf::from("/tmp/shot.png"),
            kind: kind.to_string(),
            created_at,
            width: 1920,
            height: 1080,
            duration_ms: 0,
            geometry: None,
            monitor: None,
            app_class: None,
            title: None,
            sha256: None,
            thumb_path: None,
            blitz_path: None,
            tags: vec![],
            ocr_text: None,
            exists: true,
        }
    }

    #[test]
    fn humanise_buckets() {
        let now = 1_700_000_000;
        assert_eq!(humanise_at(now, now), "just now");
        assert_eq!(humanise_at(now - 59, now), "just now");
        assert_eq!(humanise_at(now - 60, now), "a minute ago");
        assert_eq!(humanise_at(now - 119, now), "a minute ago");
        assert_eq!(humanise_at(now - 120, now), "2 minutes ago");
        assert_eq!(humanise_at(now - 59 * 60, now), "59 minutes ago");
        assert_eq!(humanise_at(now - 60 * 60, now), "an hour ago");
        assert_eq!(humanise_at(now - 3 * 3600, now), "3 hours ago");
        assert_eq!(humanise_at(now - 23 * 3600, now), "23 hours ago");
        assert_eq!(humanise_at(now - 25 * 3600, now), "yesterday");
        assert_eq!(humanise_at(now - 47 * 3600, now), "yesterday");
        assert_eq!(humanise_at(now - 2 * 86400, now), "2 days ago");
        assert_eq!(humanise_at(now - 6 * 86400, now), "6 days ago");
    }

    #[test]
    fn humanise_clock_skew_is_not_negative() {
        let now = 1_700_000_000;
        assert_eq!(humanise_at(now + 5_000, now), "just now");
    }

    #[test]
    fn humanise_falls_back_to_a_date_after_a_week() {
        let s = humanise_at(1_700_000_000, 1_700_000_000 + 8 * 86400);
        assert!(!s.contains("ago"), "{s}");
        assert!(!s.is_empty() && s != "unknown date", "{s}");
        // Whatever the test machine's timezone, the year is in this century.
        assert!(s.contains("20"), "{s}");
    }

    #[test]
    fn durations_are_m_ss() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(1_499), "0:01");
        assert_eq!(format_duration(1_500), "0:02");
        assert_eq!(format_duration(65_000), "1:05");
        assert_eq!(format_duration(599_000), "9:59");
        assert_eq!(format_duration(3_600_000), "1:00:00");
        assert_eq!(format_duration(3_725_000), "1:02:05");
    }

    #[test]
    fn size_label_switches_on_kind() {
        let mut img = entry("image", 0);
        assert_eq!(size_label(&img), "1920×1080");
        img.width = 0;
        assert_eq!(size_label(&img), "");
        let mut vid = entry("video", 0);
        vid.duration_ms = 95_000;
        assert_eq!(size_label(&vid), "1:35");
        vid.duration_ms = 0;
        // A recording with no duration still has pixels to report.
        assert_eq!(size_label(&vid), "1920×1080");
    }

    #[test]
    fn meta_label_joins_time_size_and_missing() {
        let now = 1_700_000_000;
        let mut e = entry("image", now - 120);
        assert_eq!(meta_label(&e, now), "2 minutes ago · 1920×1080");
        e.exists = false;
        assert_eq!(meta_label(&e, now), "2 minutes ago · 1920×1080 · missing");
    }

    #[test]
    fn tile_name_falls_back() {
        let mut e = entry("image", 0);
        assert_eq!(tile_name(&e), "shot.png");
        e.path = PathBuf::from("/");
        assert_eq!(tile_name(&e), "(unnamed)");
    }

    #[test]
    fn filter_predicate() {
        assert!(Filter::All.accepts("image"));
        assert!(Filter::All.accepts("video"));
        assert!(Filter::Images.accepts("image"));
        assert!(!Filter::Images.accepts("video"));
        assert!(Filter::Videos.accepts("video"));
        assert!(Filter::Videos.accepts("VIDEO"));
        assert!(!Filter::Videos.accepts("image"));
        // An unknown kind counts as an image, never as a video.
        assert!(Filter::Images.accepts("scroll"));
        assert!(!Filter::Videos.accepts("scroll"));
    }

    #[test]
    fn filter_indices_match_the_dropdown() {
        assert_eq!(Filter::from_index(0), Filter::All);
        assert_eq!(Filter::from_index(1), Filter::Images);
        assert_eq!(Filter::from_index(2), Filter::Videos);
        assert_eq!(Filter::from_index(u32::MAX), Filter::All);
        assert_eq!(Filter::labels(), ["All", "Images", "Videos"]);
    }
}
