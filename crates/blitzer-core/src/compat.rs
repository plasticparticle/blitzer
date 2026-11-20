//! Argument compatibility with Omarchy's own capture scripts.
//!
//! The reference scripts are vendored in `compat/omarchy-reference/`:
//!
//! * `omarchy-capture-screenshot [smart|region|windows|fullscreen] [slurp|copy|save] [--editor=<name>]`
//! * `omarchy-capture-screenrecording [--with-desktop-audio] [--with-microphone-audio]
//!   [--with-webcam] [--webcam-device=<dev>] [--resolution=<WxH>] [--stop-recording]`
//!
//! Older Omarchy releases used `omarchy-cmd-screenshot [smart|region|window|output|display]`
//! and `omarchy-cmd-screenrecord [region|output] [audio]`; both spellings are accepted.

use crate::capture::{CaptureMode, CaptureRequest};
use crate::config::{AudioMode, Config, PostAction};
use crate::error::Result;
use crate::record::{RecordMode, RecordRequest};

/// Omarchy's `slurp` processing: save, copy, notify (the notification offers
/// "edit"). `copy` → clipboard only; `save` → file only.
pub fn screenshot(cfg: &Config, args: &[String]) -> Result<CaptureRequest> {
    let mut positional = vec![];
    let mut editor: Option<String> = None;
    for a in args {
        if let Some(e) = a.strip_prefix("--editor=") {
            editor = Some(e.to_string());
        } else if !a.starts_with("--") {
            positional.push(a.as_str());
        }
    }
    let mode: CaptureMode = positional.first().copied().unwrap_or("smart").parse()?;
    let mut req = CaptureRequest::from_config(cfg, mode);
    req.actions = match positional.get(1).copied().unwrap_or("slurp") {
        "copy" => vec![PostAction::Copy],
        "save" => vec![PostAction::Save],
        _ => {
            let mut actions = vec![PostAction::Save, PostAction::Copy, PostAction::Notify];
            // Omarchy only offers the editor from the notification; a
            // config that lists `edit` opens it straight away.
            if cfg.capture.actions.contains(&PostAction::Edit) {
                actions.push(PostAction::Edit);
            }
            actions
        }
    };
    if let Some(e) = editor.or_else(|| std::env::var("OMARCHY_SCREENSHOT_EDITOR").ok()) {
        req.editor = match e.as_str() {
            "satty" => "satty".into(),
            "blitzer" | "blitzer-editor" => "internal".into(),
            other => format!("{other} {{file}}"),
        };
    }
    Ok(req)
}

pub struct RecordCompat {
    pub request: RecordRequest,
    /// `--stop-recording`: stop if running, otherwise exit 1 without starting.
    pub stop_only: bool,
    pub webcam_device: Option<String>,
    /// `--webcam-size=small|medium|large`, as `s`/`m`/`l` (`record.webcam_size`).
    pub webcam_size: Option<String>,
}

pub fn screenrecord(cfg: &Config, args: &[String]) -> Result<RecordCompat> {
    let mut mode = RecordMode::Region;
    let mut desktop = false;
    let mut mic = false;
    let mut webcam = false;
    let mut webcam_device = None;
    let mut resolution = None;
    let mut stop_only = false;
    let mut webcam_size = None;
    for a in args {
        match a.as_str() {
            "--with-desktop-audio" => desktop = true,
            "--with-microphone-audio" => mic = true,
            "--with-webcam" => webcam = true,
            "--stop-recording" => stop_only = true,
            // Omarchy 4 spells the whole-output recording as a flag.
            "--fullscreen" => mode = RecordMode::Output,
            "audio" => {
                desktop = true;
                mic = true;
            }
            s if s.starts_with("--webcam-device=") => webcam_device = Some(s["--webcam-device=".len()..].to_string()),
            s if s.starts_with("--webcam-size=") => {
                webcam_size = match &s["--webcam-size=".len()..] {
                    "small" | "s" => Some("s".to_string()),
                    "medium" | "m" => Some("m".to_string()),
                    "large" | "l" => Some("l".to_string()),
                    // Omarchy falls back to its default size; so does blitzer.
                    _ => None,
                }
            }
            s if s.starts_with("--resolution=") => resolution = Some(s["--resolution=".len()..].to_string()),
            s if !s.starts_with("--") => mode = s.parse()?,
            _ => {}
        }
    }
    let mut req = RecordRequest::from_config(cfg, mode);
    req.audio = match (desktop, mic) {
        (true, true) => AudioMode::Both,
        (true, false) => AudioMode::System,
        (false, true) => AudioMode::Mic,
        (false, false) => AudioMode::None,
    };
    req.webcam = webcam;
    req.resolution = resolution;
    Ok(RecordCompat { request: req, stop_only, webcam_device, webcam_size })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_current_omarchy_screenshot_args() {
        let cfg = Config::default();
        let r = screenshot(&cfg, &["windows".into(), "copy".into(), "--editor=satty".into()]).unwrap();
        assert_eq!(r.mode, CaptureMode::Pick);
        assert_eq!(r.actions, vec![PostAction::Copy]);
        assert_eq!(r.editor, "satty");
        let r = screenshot(&cfg, &["fullscreen".into()]).unwrap();
        assert_eq!(r.mode, CaptureMode::Output);
        assert_eq!(r.actions, vec![PostAction::Save, PostAction::Copy, PostAction::Notify]);
        let r = screenshot(&cfg, &[]).unwrap();
        assert_eq!(r.mode, CaptureMode::Smart);
    }
    #[test]
    fn edit_in_the_config_opens_the_editor_after_a_slurp_shot() {
        let mut cfg = Config::default();
        cfg.capture.actions.push(PostAction::Edit);
        let r = screenshot(&cfg, &["region".into()]).unwrap();
        assert_eq!(r.actions, vec![PostAction::Save, PostAction::Copy, PostAction::Notify, PostAction::Edit]);
        // copy/save stay exactly what Omarchy does.
        assert_eq!(screenshot(&cfg, &["region".into(), "copy".into()]).unwrap().actions, vec![PostAction::Copy]);
    }
    #[test]
    fn maps_legacy_screenshot_args() {
        let cfg = Config::default();
        assert_eq!(screenshot(&cfg, &["display".into()]).unwrap().mode, CaptureMode::Output);
        assert_eq!(screenshot(&cfg, &["window".into()]).unwrap().mode, CaptureMode::Window);
    }
    #[test]
    fn maps_screenrecord_flags() {
        let cfg = Config::default();
        let r = screenrecord(&cfg, &["--with-desktop-audio".into(), "--with-microphone-audio".into(), "--with-webcam".into(), "--webcam-device=/dev/video2".into(), "--resolution=1920x1080".into()])
            .unwrap();
        assert_eq!(r.request.audio, AudioMode::Both);
        assert!(r.request.webcam);
        assert_eq!(r.webcam_device.as_deref(), Some("/dev/video2"));
        assert_eq!(r.request.resolution.as_deref(), Some("1920x1080"));
        assert!(!r.stop_only);
        let r = screenrecord(&cfg, &["--stop-recording".into()]).unwrap();
        assert!(r.stop_only);
        let r = screenrecord(&cfg, &["output".into(), "audio".into()]).unwrap();
        assert_eq!(r.request.mode, RecordMode::Output);
        assert_eq!(r.request.audio, AudioMode::Both);
        assert_eq!(screenrecord(&cfg, &["--with-desktop-audio".into()]).unwrap().request.audio, AudioMode::System);
    }

    #[test]
    fn omarchy_4_flags() {
        let cfg = Config::default();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = screenrecord(&cfg, &args(&["--fullscreen", "--with-webcam", "--webcam-size=large"])).unwrap();
        assert_eq!(r.request.mode, RecordMode::Output);
        assert!(r.request.webcam);
        assert_eq!(r.webcam_size.as_deref(), Some("l"));
        assert_eq!(screenrecord(&cfg, &args(&["--webcam-size=huge"])).unwrap().webcam_size, None);
        assert_eq!(screenrecord(&cfg, &args(&[])).unwrap().request.mode, RecordMode::Region);
    }
}
