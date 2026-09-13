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
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::ToolMissing { tool: name.into(), hint: None }
        } else {
            Error::Other(anyhow::anyhow!("spawn {name}: {e}"))
        }
    })?;
    if let Some(data) = stdin {
        if let Some(mut si) = child.stdin.take() {
            let _ = si.write_all(data);
        }
    }
    let out = child.wait_with_output().map_err(|e| Error::Other(anyhow::anyhow!("wait {name}: {e}")))?;
    if !out.status.success() {
        return Err(Error::ToolFailed {
            tool: name.into(),
            status: out.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(out)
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
            let path = which(n);
            ToolStatus { name: n.to_string(), found: path.is_some(), path, role, required: *req }
        })
        .collect();
    let theme_dir = crate::paths::omarchy_theme_dir();
    let ydotoold_socket = std::env::var_os("YDOTOOL_SOCKET")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from("/tmp/.ydotool_socket")))
        .map(|p| p.exists())
        .unwrap_or(false);
    Doctor {
        tools,
        wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        hyprland: std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
        theme_dir: if theme_dir.exists() { Some(theme_dir) } else { None },
        ydotoold_socket,
    }
}
