//! Wayland clipboard via wl-copy.

use crate::error::Result;
use crate::tools;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn copy_file(path: &Path, mime: &str) -> Result<()> {
    tools::require("wl-copy", "pacman -S wl-clipboard")?;
    let data = std::fs::read(path).map_err(|e| crate::Error::io(path, e))?;
    copy_bytes(&data, mime)
}

pub fn copy_bytes(data: &[u8], mime: &str) -> Result<()> {
    use std::io::Write;
    tools::require("wl-copy", "pacman -S wl-clipboard")?;
    // wl-copy forks into the background to serve the selection; do not wait
    // for the child beyond writing stdin.
    let mut child = Command::new("wl-copy")
        .args(["-t", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| anyhow::anyhow!("wl-copy: {e}"))?;
    if let Some(mut si) = child.stdin.take() {
        si.write_all(data).map_err(|e| anyhow::anyhow!("wl-copy stdin: {e}"))?;
    }
    let _ = child.wait();
    Ok(())
}

pub fn copy_text(text: &str) -> Result<()> {
    copy_bytes(text.as_bytes(), "text/plain;charset=utf-8")
}

pub fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}
