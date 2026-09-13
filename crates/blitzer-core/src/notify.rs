//! Desktop notifications in Omarchy's style.
//!
//! Omarchy's own capture scripts call `notify-send` with a Nerd Font glyph
//! followed by four spaces in the summary. `omarchy-notification-send` wraps
//! the same convention as `<glyph> <headline> [description] [options]`.

use std::path::Path;
use std::process::{Command, Stdio};

/// Camera glyph (nf-md-camera). Falls back gracefully on fonts without it.
pub const GLYPH_CAMERA: &str = "\u{f0100}";
/// Record glyph (nf-md-record-rec).
pub const GLYPH_RECORD: &str = "\u{f0efc}";
/// Text glyph (nf-md-text-recognition).
pub const GLYPH_TEXT: &str = "\u{f0d11}";

/// Fire-and-forget notification.
pub fn notify(summary: &str, body: Option<&str>, image: Option<&Path>) {
    notify_glyph(GLYPH_CAMERA, summary, body, image)
}

pub fn notify_glyph(glyph: &str, headline: &str, body: Option<&str>, image: Option<&Path>) {
    let mut opts: Vec<String> = vec!["-a".into(), "blitzer".into(), "-t".into(), "5000".into()];
    if let Some(img) = image {
        opts.push("-i".into());
        opts.push(img.to_string_lossy().into_owned());
    }
    let (bin, args): (&str, Vec<String>) = if crate::tools::which("omarchy-notification-send").is_some() {
        let mut a = vec![glyph.to_string(), headline.to_string(), body.unwrap_or("").to_string()];
        a.extend(opts);
        ("omarchy-notification-send", a)
    } else if crate::tools::which("notify-send").is_some() {
        let mut a = opts;
        a.push(format!("{glyph}    {headline}"));
        if let Some(b) = body {
            a.push(b.to_string());
        }
        ("notify-send", a)
    } else {
        return;
    };
    let _ = Command::new(bin).args(&args).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}
