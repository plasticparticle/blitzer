//! Desktop notifications through Omarchy's wrapper when available.

use std::path::Path;
use std::process::{Command, Stdio};

/// Fire-and-forget notification. Uses `omarchy-notification-send` when present
/// (it applies Omarchy's icon/urgency conventions), `notify-send` otherwise.
pub fn notify(summary: &str, body: Option<&str>, image: Option<&Path>) {
    let (bin, mut args): (&str, Vec<String>) = if crate::tools::which("omarchy-notification-send").is_some() {
        ("omarchy-notification-send", vec![])
    } else if crate::tools::which("notify-send").is_some() {
        ("notify-send", vec!["-a".into(), "blitzer".into()])
    } else {
        return;
    };
    if let Some(img) = image {
        args.push("-i".into());
        args.push(img.to_string_lossy().into_owned());
    }
    args.push(summary.to_string());
    if let Some(b) = body {
        args.push(b.to_string());
    }
    let _ = Command::new(bin).args(&args).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}
