//! External tool discovery and the `doctor` report.

use crate::error::{Error, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() && is_executable(&p) {
            return Some(p);
        }
    }
    None
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// Locates one of blitzer's own binaries.
///
/// Order: the `BLITZER_<NAME>_BIN` override, then **the directory of the
/// running executable**, then `PATH`. The middle step is what makes an
/// uninstalled build work: `target/debug/blitzer` finds
/// `target/debug/blitzer-overlay` beside it with no environment set up, and
/// an installed `/usr/bin/blitzer` finds `/usr/bin/blitzer-overlay` the same
/// way. It also means a dev build never silently drives the *installed*
/// overlay, which is a genuinely confusing bug to chase.
pub fn sibling_binary(name: &str) -> Option<PathBuf> {
    let var = format!("BLITZER_{}_BIN", name.trim_start_matches("blitzer-").replace('-', "_").to_uppercase());
    if let Some(p) = std::env::var_os(&var) {
        return Some(PathBuf::from(p));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let p = dir.join(name);
        if p.is_file() && is_executable(&p) {
            return Some(p);
        }
    }
    which(name)
}

/// Like [`sibling_binary`] but with a `tool_missing` error carrying a hint.
pub fn require_sibling(name: &str, hint: &str) -> Result<PathBuf> {
    sibling_binary(name).ok_or_else(|| Error::ToolMissing { tool: name.into(), hint: Some(hint.into()) })
}

pub fn require(name: &str, hint: &str) -> Result<PathBuf> {
    which(name).ok_or_else(|| Error::ToolMissing { tool: name.into(), hint: Some(hint.into()) })
}

/// Runs a command, capturing output; non-zero status becomes `ToolFailed`.
pub fn run(name: &str, args: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
    run_cmd(name, Command::new(name).args(args), stdin)
}

pub fn run_cmd(name: &str, cmd: &mut Command, stdin: Option<&[u8]>) -> Result<Output> {
    use std::io::Write;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child =
        cmd.spawn().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Error::ToolMissing { tool: name.into(), hint: None } } else { Error::Other(anyhow::anyhow!("spawn {name}: {e}")) })?;
    if let Some(data) = stdin {
        if let Some(mut si) = child.stdin.take() {
            let _ = si.write_all(data);
        }
    }
    let out = child.wait_with_output().map_err(|e| Error::Other(anyhow::anyhow!("wait {name}: {e}")))?;
    if !out.status.success() {
        return Err(Error::ToolFailed { tool: name.into(), status: out.status.code().unwrap_or(-1), stderr: String::from_utf8_lossy(&out.stderr).trim().to_string() });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_prefers_env_then_exe_dir() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("blitzer-overlay");
        std::fs::write(&fake, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        std::env::set_var("BLITZER_OVERLAY_BIN", &fake);
        assert_eq!(sibling_binary("blitzer-overlay").as_deref(), Some(fake.as_path()));
        std::env::remove_var("BLITZER_OVERLAY_BIN");

        // The env var name is derived from the binary name.
        std::env::set_var("BLITZER_CAM_BIN", "/x/cam");
        assert_eq!(sibling_binary("blitzer-cam"), Some(PathBuf::from("/x/cam")));
        std::env::remove_var("BLITZER_CAM_BIN");

        // The test binary's own directory is searched, which is how an
        // uninstalled build finds its siblings.
        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let beside = exe_dir.join("blitzer-sibling-probe");
        std::fs::write(&beside, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(sibling_binary("blitzer-sibling-probe").as_deref(), Some(beside.as_path()));
        std::fs::remove_file(&beside).unwrap();

        assert!(sibling_binary("blitzer-definitely-not-here").is_none());
    }
}

#[derive(Debug, Serialize)]
pub struct ToolStatus {
    pub name: String,
    pub found: bool,
    pub path: Option<PathBuf>,
    pub role: &'static str,
    pub required: bool,
}

#[derive(Debug, Serialize)]
pub struct Doctor {
    /// Directory the running executable lives in — the first place blitzer's
    /// own binaries are looked for. Handy when a dev build and an installed
    /// one disagree.
    pub exe_dir: Option<PathBuf>,
    pub tools: Vec<ToolStatus>,
    pub wayland: bool,
    pub hyprland: bool,
    pub theme_dir: Option<PathBuf>,
    pub ydotoold_socket: bool,
}

pub fn doctor() -> Doctor {
    let table: &[(&str, &str, bool)] = &[
        ("grim", "still capture backend", true),
        ("slurp", "fallback selection overlay", false),
        ("blitzer-overlay", "native selection overlay", false),
        ("blitzer-editor", "annotation editor", false),
        ("blitzer-pin", "pin-to-screen", false),
        ("blitzer-cam", "webcam picture-in-picture", false),
        ("blitzer-daemon", "D-Bus service org.omarchy.Blitzer", false),
        ("wl-copy", "clipboard", true),
        ("hyprctl", "window geometry / cursor toggle (socket used directly when available)", false),
        ("gpu-screen-recorder", "hardware-accelerated recording (default backend)", false),
        ("wf-recorder", "fallback recording backend", false),
        ("ffmpeg", "GIF conversion, trimming", false),
        ("omarchy-notification-send", "Omarchy notifications", false),
        ("notify-send", "fallback notifications", false),
        ("satty", "external editor option", false),
        ("tesseract", "OCR (feature `ocr`)", false),
        ("ydotool", "experimental scrolling capture", false),
        ("chromium", "full-page browser capture", false),
        ("firefox", "full-page browser capture", false),
        ("pkill", "Waybar signal", true),
    ];
    let tools = table
        .iter()
        .map(|(n, role, req)| {
            // Our own binaries resolve next to this executable too, so an
            // uninstalled build does not report them as missing.
            let path = if n.starts_with("blitzer-") { sibling_binary(n) } else { which(n) };
            ToolStatus { name: n.to_string(), found: path.is_some(), path, role, required: *req }
        })
        .collect();
    let theme_dir = crate::paths::omarchy_theme_dir();
    let ydotoold_socket = std::env::var_os("YDOTOOL_SOCKET").map(PathBuf::from).or_else(|| Some(PathBuf::from("/tmp/.ydotool_socket"))).map(|p| p.exists()).unwrap_or(false);
    Doctor {
        exe_dir: std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)),
        tools,
        wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        hyprland: std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
        theme_dir: if theme_dir.exists() { Some(theme_dir) } else { None },
        ydotoold_socket,
    }
}
