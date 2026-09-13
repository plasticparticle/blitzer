//! Argument compatibility with Omarchy's own scripts.
//!
//! `omarchy-cmd-screenshot [smart|region|window|output|display]` and
//! `omarchy-cmd-screenrecord [region|output] [audio]` are the entry points
//! Omarchy binds in `~/.config/hypr/bindings.conf` (see
//! `compat/omarchy-reference/`). These functions turn those positional
//! arguments into blitzer requests so the bindings can be redirected 1:1.

use crate::capture::{CaptureMode, CaptureRequest};
use crate::config::{AudioMode, Config, PostAction};
use crate::error::Result;
use crate::record::{RecordMode, RecordRequest};

/// Omarchy's screenshot flow is: capture → open in satty → satty saves and
/// copies. We mirror that: save + edit (the editor copies on save).
pub fn screenshot(cfg: &Config, args: &[String]) -> Result<CaptureRequest> {
    let mode: CaptureMode = args.first().map(String::as_str).unwrap_or("smart").parse()?;
    let mut req = CaptureRequest::from_config(cfg, mode);
    req.actions = vec![PostAction::Save, PostAction::Edit];
    Ok(req)
}

/// Omarchy's screenrecord flow: first invocation starts, second stops;
/// `output` records the focused monitor, `audio` as second arg adds sound.
pub fn screenrecord(cfg: &Config, args: &[String]) -> Result<RecordRequest> {
    let mode: RecordMode = args.first().map(String::as_str).unwrap_or("region").parse()?;
    let mut req = RecordRequest::from_config(cfg, mode);
    if args.iter().any(|a| a == "audio") {
        req.audio = AudioMode::Both;
    }
    Ok(req)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_omarchy_args() {
        let cfg = Config::default();
        let r = screenshot(&cfg, &["display".into()]).unwrap();
        assert_eq!(r.mode, CaptureMode::Output);
        assert_eq!(r.actions, vec![PostAction::Save, PostAction::Edit]);
        let r = screenshot(&cfg, &[]).unwrap();
        assert_eq!(r.mode, CaptureMode::Smart);
        let r = screenrecord(&cfg, &["output".into(), "audio".into()]).unwrap();
        assert_eq!(r.mode, RecordMode::Output);
        assert_eq!(r.audio, AudioMode::Both);
        let r = screenrecord(&cfg, &[]).unwrap();
        assert_eq!(r.mode, RecordMode::Region);
        assert_eq!(r.audio, AudioMode::None);
    }
}
