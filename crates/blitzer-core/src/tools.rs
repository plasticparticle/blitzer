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
    /// Integrations exercised for real, not merely located on PATH.
    pub checks: Vec<Check>,
    pub wayland: bool,
    pub hyprland: bool,
    pub theme_dir: Option<PathBuf>,
    pub ydotoold_socket: bool,
}

/// One integration, tried rather than assumed. Every Omarchy 4 breakage that
/// shipped unnoticed was a tool that existed and did not work, so presence on
/// PATH is not evidence of anything.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    /// What was observed: the working configuration, or why it failed.
    pub detail: String,
    /// Not applicable here (no compositor, nothing installed), so not a fault.
    pub skipped: bool,
}

impl Check {
    fn pass(name: &'static str, detail: impl Into<String>) -> Check {
        Check { name, ok: true, detail: detail.into(), skipped: false }
    }
    fn fail(name: &'static str, detail: impl Into<String>) -> Check {
        Check { name, ok: false, detail: detail.into(), skipped: false }
    }
    fn skip(name: &'static str, detail: impl Into<String>) -> Check {
        Check { name, ok: true, detail: detail.into(), skipped: true }
    }
}

/// Whether blitzer-install's block sits in the bindings file Hyprland loads.
/// Reading `hyprctl binds` cannot answer this: under the Lua provider the
/// dispatcher is an opaque handle, not the command.
fn bindings_check() -> Check {
    let hypr = crate::paths::config_dir().parent().map(|p| p.join("hypr")).unwrap_or_default();
    let candidates = [("bindings.lua", hypr.join("bindings.lua")), ("bindings.conf", hypr.join("bindings.conf"))];
    for (name, path) in &candidates {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        if text.contains("blitzer capture") {
            return Check::pass("hyprland bindings", format!("blitzer block present in {name}"));
        }
    }
    let lua = hypr.join("hyprland.lua").exists();
    let expected = if lua { "bindings.lua" } else { "bindings.conf" };
    if candidates.iter().any(|(_, p)| p.exists()) {
        Check::fail("hyprland bindings", format!("no blitzer block in {expected}; run blitzer-install"))
    } else {
        Check::skip("hyprland bindings", "no Hyprland bindings file; run blitzer-install")
    }
}

fn checks() -> Vec<Check> {
    let mut out = Vec::new();

    out.push(match crate::notify::self_test() {
        Ok(how) => Check::pass("notifications", how),
        Err(why) => Check::fail("notifications", why),
    });

    let palette = crate::theme::Palette::load();
    let theme_dir = crate::paths::omarchy_theme_dir();
    out.push(if !theme_dir.exists() {
        Check::skip("omarchy theme", "no active theme directory")
    } else if palette.source == "builtin" {
        Check::fail("omarchy theme", format!("{} has no palette blitzer can read; using builtin colours", theme_dir.display()))
    } else {
        Check::pass("omarchy theme", format!("{} from {}, accent {}", if palette.is_light { "light" } else { "dark" }, palette.source, palette.accent.to_hex()))
    });

    out.push(if !crate::hypr::available() {
        Check::skip("hyprland options", "not running under Hyprland")
    } else {
        match crate::hypr::self_test_set_option() {
            Ok(what) => Check::pass("hyprland options", what),
            Err(why) => Check::fail("hyprland options", format!("cursor exclusion will not work: {why}")),
        }
    });

    out.push(bindings_check());
    out.push(bar_check());
    out
}

/// Whether Omarchy 4's Quickshell bar takes the refresh call blitzer sends
/// when a recording starts or stops. Sent for real: it only makes the
/// indicator re-read the recording state.
fn bar_check() -> Check {
    const NAME: &str = "bar recording indicator";
    if which("omarchy-shell").is_none() {
        return Check::skip(NAME, "no omarchy-shell (before Omarchy 4): Waybar's RTMIN signal is used");
    }
    match std::process::Command::new("omarchy-shell").args(["omarchy.indicators", "refresh"]).stdin(std::process::Stdio::null()).output() {
        Ok(o) if o.status.success() => Check::pass(NAME, "Quickshell bar answers omarchy.indicators refresh"),
        Ok(o) => Check::fail(NAME, format!("omarchy-shell omarchy.indicators refresh failed: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Check::fail(NAME, format!("could not run omarchy-shell: {e}")),
    }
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
    let ydotoold_socket = std::env::var_os("YDOTOOL_SOCKET").map(PathBuf::from).or_else(|| Some(PathBuf::from("/tmp/.ydotool_socket"))).map(|p| p.exists()).unwrap_or(false);
    Doctor {
        tools,
        checks: checks(),
        wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        hyprland: std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
        theme_dir: if theme_dir.exists() { Some(theme_dir) } else { None },
        ydotoold_socket,
    }
}
