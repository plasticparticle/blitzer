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
/// Where state shared between blitzer's processes lives: recorder state,
/// pid files, the frozen frame for selection.
///
/// Without `XDG_RUNTIME_DIR` this is a per-user name in the shared temp
/// directory. Anyone can create that name first, so [`ensure_dir`] makes it
/// private and refuses one that belongs to someone else, and
/// [`read_runtime`] will not read from one others could have written.
pub fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(base) => PathBuf::from(base).join("blitzer"),
        None => std::env::temp_dir().join(format!("blitzer-{}", unsafe { libc::geteuid() })),
    }
}

/// Whether `dir` is a real directory of ours that nobody else can write to.
fn trusted_dir(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(dir) {
        Ok(m) => m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o022 == 0,
        Err(_) => false,
    }
}

/// Creates `dir` readable by its owner only, tightens one of ours that is
/// more open, and fails if it is a symlink or someone else's.
fn secure_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let refuse = |why: &str| Error::io(dir, std::io::Error::new(std::io::ErrorKind::PermissionDenied, why.to_string()));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| Error::io(dir, e))?;
    let m = std::fs::symlink_metadata(dir).map_err(|e| Error::io(dir, e))?;
    if !m.is_dir() {
        return Err(refuse("not a directory (a symlink?); refusing to use it for runtime state"));
    }
    if m.uid() != unsafe { libc::geteuid() } {
        return Err(refuse("owned by another user; refusing to use it for runtime state"));
    }
    if m.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| Error::io(dir, e))?;
    }
    Ok(())
}

/// Reads `name` from the runtime directory, or `None` when it is missing or
/// the directory is not one only we can write to. What is read there names
/// processes to signal, so a planted file must not be believed.
pub fn read_runtime(name: &str) -> Option<String> {
    let dir = runtime_dir();
    if !trusted_dir(&dir) {
        return None;
    }
    std::fs::read_to_string(dir.join(name)).ok()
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

/// The inverse of [`expand_tilde`], for paths written to the config file.
pub fn collapse_tilde(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.to_string_lossy()),
        Err(_) => p.to_string_lossy().into_owned(),
    }
}

/// `p`, or `<stem>-2.<ext>`, `-3` … when that name is taken.
pub fn unused(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let part = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = (part(p.file_stem()), part(p.extension()));
    (2..).map(|n| p.with_file_name(format!("{stem}-{n}.{ext}"))).find(|c| !c.exists()).unwrap_or_else(|| p.to_path_buf())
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

/// Creates `p` and its parents. The runtime directory, and anything under
/// it, is created private (see [`runtime_dir`]).
pub fn ensure_dir(p: &Path) -> Result<()> {
    let runtime = runtime_dir();
    if p.starts_with(&runtime) {
        secure_dir(&runtime)?;
    }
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
    fn runtime_state_only_lives_in_a_directory_that_is_ours_alone() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("rt");
        secure_dir(&dir).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700, "created private");
        assert!(trusted_dir(&dir));
        // One that others can write to is not believed, and is tightened on use.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!trusted_dir(&dir));
        secure_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // A symlink planted under the expected name is refused outright.
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!trusted_dir(&link));
        assert!(secure_dir(&link).is_err());
        assert!(!trusted_dir(&root.path().join("missing")));
    }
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
