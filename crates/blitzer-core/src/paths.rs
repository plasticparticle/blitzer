//! XDG paths, Omarchy directory conventions and filename generation.

use crate::error::{Error, Result};
use chrono::{DateTime, Local};
use std::path::{Path, PathBuf};

pub const SCREENSHOT_PREFIX: &str = "screenshot-";
pub const SCREENRECORD_PREFIX: &str = "screenrecording-";
pub const TIMESTAMP_FMT: &str = "%Y-%m-%d_%H-%M-%S";

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("blitzer")
}
pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}
pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| home().join(".local/share")).join("blitzer")
}
pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| home().join(".cache")).join("blitzer")
}
pub fn runtime_dir() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("blitzer")
}
pub fn history_db() -> PathBuf {
    data_dir().join("history.db")
}
pub fn thumbs_dir() -> PathBuf {
    cache_dir().join("thumbs")
}
/// Omarchy's active theme directory (a symlink maintained by omarchy-theme-set).
///
/// Omarchy 4 moved it from the config dir to the state dir. Prefer the new
/// location, accept the old one, and name the new one when neither exists so
/// the diagnostics point somewhere current.
pub fn omarchy_theme_dir() -> PathBuf {
    let state = dirs::state_dir().unwrap_or_else(|| home().join(".local/state")).join("omarchy/current/theme");
    if state.exists() {
        return state;
    }
    let legacy = dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("omarchy/current/theme");
    if legacy.exists() {
        return legacy;
    }
    state
}

/// Reads `user-dirs.dirs` for `XDG_PICTURES_DIR` / `XDG_VIDEOS_DIR`.
fn xdg_user_dir(key: &str) -> Option<PathBuf> {
    if let Some(v) = std::env::var_os(key) {
        return Some(PathBuf::from(v));
    }
    let f = dirs::config_dir()?.join("user-dirs.dirs");
    let text = std::fs::read_to_string(f).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(&format!("{key}=")) {
            let v = rest.trim_matches('"');
            let v = v.replace("$HOME", &home().to_string_lossy());
            return Some(PathBuf::from(v));
        }
    }
    None
}

/// Precedence: explicit config → `OMARCHY_SCREENSHOT_DIR` → `XDG_PICTURES_DIR` → `~/Pictures`.
pub fn screenshot_dir(configured: Option<&Path>) -> PathBuf {
    if let Some(p) = configured {
        return expand_tilde(p);
    }
    if let Some(v) = std::env::var_os("OMARCHY_SCREENSHOT_DIR") {
        return PathBuf::from(v);
    }
    xdg_user_dir("XDG_PICTURES_DIR").unwrap_or_else(|| home().join("Pictures"))
}

/// Precedence: explicit config → `OMARCHY_SCREENRECORD_DIR` → `XDG_VIDEOS_DIR` → `~/Videos`.
pub fn screenrecord_dir(configured: Option<&Path>) -> PathBuf {
    if let Some(p) = configured {
        return expand_tilde(p);
    }
    if let Some(v) = std::env::var_os("OMARCHY_SCREENRECORD_DIR") {
        return PathBuf::from(v);
    }
    xdg_user_dir("XDG_VIDEOS_DIR").unwrap_or_else(|| home().join("Videos"))
}

pub fn expand_tilde(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("~/") {
        home().join(rest)
    } else if s == "~" {
        home()
    } else {
        p.to_path_buf()
    }
}

/// `screenshot-YYYY-MM-DD_HH-MM-SS.png`, with `-2`, `-3` … on collision.
pub fn timestamped(dir: &Path, prefix: &str, ext: &str, now: DateTime<Local>) -> PathBuf {
    let stem = format!("{prefix}{}", now.format(TIMESTAMP_FMT));
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2.. {
        let p = dir.join(format!("{stem}-{n}.{ext}"));
        if !p.exists() {
            return p;
        }
    }
    unreachable!()
}

pub fn screenshot_path(dir: &Path) -> PathBuf {
    timestamped(dir, SCREENSHOT_PREFIX, "png", Local::now())
}
pub fn screenrecord_path(dir: &Path, ext: &str) -> PathBuf {
    timestamped(dir, SCREENRECORD_PREFIX, ext, Local::now())
}

pub fn ensure_dir(p: &Path) -> Result<()> {
    std::fs::create_dir_all(p).map_err(|e| Error::io(p, e))
}

/// The `.blitz` sidecar path for an image.
pub fn blitz_sidecar(image: &Path) -> PathBuf {
    image.with_extension("blitz")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    #[test]
    fn filename_convention_matches_omarchy() {
        let dir = tempfile::tempdir().unwrap();
        let now = Local.with_ymd_and_hms(2026, 9, 13, 12, 40, 5).unwrap();
        let p = timestamped(dir.path(), SCREENSHOT_PREFIX, "png", now);
        assert_eq!(p.file_name().unwrap(), "screenshot-2026-09-13_12-40-05.png");
        std::fs::write(&p, b"x").unwrap();
        let p2 = timestamped(dir.path(), SCREENSHOT_PREFIX, "png", now);
        assert_eq!(p2.file_name().unwrap(), "screenshot-2026-09-13_12-40-05-2.png");
    }
    #[test]
    fn env_precedence() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("OMARCHY_SCREENSHOT_DIR", dir.path());
        assert_eq!(screenshot_dir(None), dir.path());
        assert_eq!(screenshot_dir(Some(Path::new("/x"))), PathBuf::from("/x"));
        std::env::remove_var("OMARCHY_SCREENSHOT_DIR");
    }
}
