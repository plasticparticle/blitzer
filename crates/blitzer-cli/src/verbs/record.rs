use crate::Ctx;
use blitzer_core::config::{AudioMode, Codec, RecordBackend};
use blitzer_core::geometry::Rect;
use blitzer_core::history::NewEntry;
use blitzer_core::record::{self, RecordMode, RecordRequest};
use blitzer_core::{Error, Result};
use clap::Args as ClapArgs;
use std::path::PathBuf;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// [start|stop|pause|resume|toggle|status] [region|window|output] [audio]
    pub words: Vec<String>,
    /// none | mic | system | both
    #[arg(long)]
    pub audio: Option<String>,
    /// Show the webcam picture-in-picture overlay.
    #[arg(long)]
    pub webcam: bool,
    /// Convert to GIF when stopping.
    #[arg(long)]
    pub gif: bool,
    /// h264 | hevc | av1
    #[arg(long)]
    pub codec: Option<String>,
    #[arg(long)]
    pub fps: Option<u32>,
    #[arg(long, short, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// gsr | wf | auto
    #[arg(long)]
    pub backend: Option<String>,
    /// Record a known rectangle (`x,y wxh`).
    #[arg(long, short = 'g')]
    pub geometry: Option<String>,
    #[arg(long)]
    pub no_cursor: bool,
    #[arg(long)]
    pub no_notify: bool,
    /// Behave exactly like Omarchy's `omarchy-capture-screenrecording` (toggle semantics, its flags).
    #[arg(long)]
    pub compat: bool,
    /// Omarchy flag: include desktop audio.
    #[arg(long)]
    pub with_desktop_audio: bool,
    /// Omarchy flag: include microphone audio.
    #[arg(long)]
    pub with_microphone_audio: bool,
    /// Omarchy flag: show the webcam overlay.
    #[arg(long)]
    pub with_webcam: bool,
    /// Omarchy flag: webcam device, e.g. /dev/video0.
    #[arg(long, value_name = "DEV")]
    pub webcam_device: Option<String>,
    /// Omarchy flag / gpu-screen-recorder `-s`: output resolution WxH.
    #[arg(long, value_name = "WxH")]
    pub resolution: Option<String>,
    /// Omarchy flag: stop if recording, otherwise exit 1 without starting.
    #[arg(long)]
    pub stop_recording: bool,
    /// Omarchy flag: exit 0 if recording, 1 if not; starts and stops nothing.
    /// Omarchy 4's bar indicator asks this.
    #[arg(long)]
    pub status: bool,
    /// Omarchy 4 flag: record the whole output (same as `output`).
    #[arg(long)]
    pub fullscreen: bool,
    /// Omarchy 4 flag: webcam overlay size, small | medium | large.
    #[arg(long, value_name = "SIZE")]
    pub webcam_size: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Start,
    Stop,
    Pause,
    Resume,
    Toggle,
    Status,
}

/// Splits the free-form words into an action, a mode, an `audio` flag, and
/// the remainder that Omarchy's compat parser should see (modes and
/// `--flags` only — it does not know the action verbs).
fn parse_words(words: &[String]) -> Result<(Action, Option<RecordMode>, bool, Vec<String>)> {
    let mut action = Action::Toggle;
    let mut mode = None;
    let mut audio = false;
    let mut rest = vec![];
    for w in words {
        match w.as_str() {
            "start" => action = Action::Start,
            "stop" => action = Action::Stop,
            "pause" => action = Action::Pause,
            "resume" => action = Action::Resume,
            "toggle" => action = Action::Toggle,
            "status" => action = Action::Status,
            "audio" => {
                audio = true;
                rest.push(w.clone());
            }
            other => {
                mode = Some(other.parse::<RecordMode>()?);
                rest.push(w.clone());
            }
        }
    }
    Ok((action, mode, audio, rest))
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let (action, mode, audio_word, compat_words) = parse_words(&a.words)?;
    if a.status {
        return match record::load_state() {
            Some(_) => {
                let s = record::status();
                ctx.ok("record", serde_json::to_value(&s)?, |v| v["state"].as_str().unwrap_or("").to_string());
                Ok(())
            }
            None => Err(Error::NotRecording),
        };
    }
    if a.stop_recording && record::load_state().is_none() {
        return Err(Error::NotRecording);
    }
    let action = match action {
        _ if a.stop_recording => Action::Stop,
        Action::Toggle if record::load_state().is_some() => Action::Stop,
        Action::Toggle => Action::Start,
        other => other,
    };

    match action {
        Action::Status => {
            let s = record::status();
            ctx.ok("record", serde_json::to_value(&s)?, |v| format!("{} {}", v["state"].as_str().unwrap_or(""), v["path"].as_str().unwrap_or("")));
            Ok(())
        }
        Action::Stop => {
            if ctx.dry_run {
                ctx.plan("record", serde_json::json!({"action": "stop", "state": record::status()}), &["SIGINT recorder, wait, convert gif if requested, notify, waybar signal".into()]);
                return Ok(());
            }
            let st = record::stop(&ctx.cfg)?;
            let (w, h) = st.geometry.map(|g| (g.w as u32, g.h as u32)).unwrap_or((0, 0));
            let elapsed = record::elapsed(&st);
            let history_id = crate::verbs::record_history(
                ctx,
                NewEntry {
                    path: st.final_path.clone(),
                    kind: "video".into(),
                    width: w,
                    height: h,
                    duration_ms: elapsed * 1000,
                    geometry: st.geometry,
                    monitor: st.monitor.clone(),
                    ..Default::default()
                },
            );
            crate::dbus_client::announce_record("idle", &st.final_path.to_string_lossy());
            ctx.ok("record", serde_json::json!({"action": "stop", "path": st.final_path, "elapsed": elapsed, "history_id": history_id}), |v| v["path"].as_str().unwrap_or("").to_string());
            Ok(())
        }
        Action::Pause | Action::Resume => {
            if ctx.dry_run {
                ctx.plan("record", serde_json::json!({"action": format!("{action:?}").to_lowercase()}), &["SIGUSR2 to gpu-screen-recorder".into()]);
                return Ok(());
            }
            let st = if action == Action::Pause { record::pause()? } else { record::resume()? };
            crate::dbus_client::announce_record(if st.paused { "paused" } else { "recording" }, &st.final_path.to_string_lossy());
            ctx.ok("record", serde_json::json!({"action": format!("{action:?}").to_lowercase(), "paused": st.paused, "path": st.final_path}), |v| {
                if v["paused"].as_bool() == Some(true) {
                    "paused".into()
                } else {
                    "recording".into()
                }
            });
            Ok(())
        }
        Action::Start | Action::Toggle => {
            let mut compat_args: Vec<String> = compat_words;
            for (flag, name) in [(a.with_desktop_audio, "--with-desktop-audio"), (a.with_microphone_audio, "--with-microphone-audio"), (a.with_webcam, "--with-webcam"), (a.fullscreen, "--fullscreen")]
            {
                if flag {
                    compat_args.push(name.into());
                }
            }
            if let Some(d) = &a.webcam_device {
                compat_args.push(format!("--webcam-device={d}"));
            }
            if let Some(r) = &a.resolution {
                compat_args.push(format!("--resolution={r}"));
            }
            if let Some(z) = &a.webcam_size {
                compat_args.push(format!("--webcam-size={z}"));
            }
            let compat = blitzer_core::compat::screenrecord(&ctx.cfg, &compat_args)?;
            let mut req = if a.compat {
                compat.request
            } else {
                let mut r = RecordRequest::from_config(&ctx.cfg, mode.unwrap_or_default());
                if audio_word || a.with_desktop_audio || a.with_microphone_audio {
                    r.audio = compat.request.audio;
                }
                r.webcam = compat.request.webcam;
                r.resolution = compat.request.resolution;
                r
            };
            if let Some(d) = compat.webcam_device {
                std::env::set_var("BLITZER_WEBCAM_DEVICE", d);
            }
            if let Some(z) = compat.webcam_size {
                std::env::set_var("BLITZER_WEBCAM_SIZE", z);
            }
            if let Some(m) = mode {
                req.mode = m;
            } else if a.fullscreen {
                req.mode = RecordMode::Output;
            }
            if let Some(au) = &a.audio {
                req.audio = match au.as_str() {
                    "none" => AudioMode::None,
                    "mic" => AudioMode::Mic,
                    "system" => AudioMode::System,
                    "both" => AudioMode::Both,
                    o => return Err(Error::Usage(format!("--audio {o}: expected none|mic|system|both"))),
                };
            }
            if let Some(c) = &a.codec {
                req.codec = match c.as_str() {
                    "h264" => Codec::H264,
                    "hevc" | "h265" => Codec::Hevc,
                    "av1" => Codec::Av1,
                    o => return Err(Error::Usage(format!("--codec {o}: expected h264|hevc|av1"))),
                };
            }
            if let Some(b) = &a.backend {
                req.backend = match b.as_str() {
                    "auto" => RecordBackend::Auto,
                    "gsr" | "gpu-screen-recorder" => RecordBackend::Gsr,
                    "wf" | "wf-recorder" => RecordBackend::Wf,
                    o => return Err(Error::Usage(format!("--backend {o}: expected auto|gsr|wf"))),
                };
            }
            if let Some(g) = &a.geometry {
                req.geometry = Some(g.parse::<Rect>().map_err(|e| Error::Usage(e.to_string()))?);
            }
            if let Some(f) = a.fps {
                req.fps = f;
            }
            req.gif |= a.gif;
            req.webcam |= a.webcam;
            req.cursor = !a.no_cursor;
            if a.no_notify || ctx.quiet {
                req.notify = false;
            }
            if let Some(o) = &a.out {
                req.out = Some(o.clone());
                if o.extension().map(|e| e == "gif").unwrap_or(false) {
                    req.gif = true;
                }
            }
            let plan = record::plan(&ctx.cfg, req)?;
            if ctx.dry_run {
                let steps = plan.steps.clone();
                ctx.plan("record", serde_json::to_value(&plan)?, &steps);
                return Ok(());
            }
            let st = record::start(&ctx.cfg, &plan)?;
            crate::dbus_client::announce_record("recording", &st.final_path.to_string_lossy());
            let mut v = serde_json::to_value(&st)?;
            v["action"] = "start".into();
            v["warnings"] = serde_json::json!(plan.warnings);
            ctx.ok("record", v, |v| format!("recording → {}", v["final_path"].as_str().unwrap_or("")));
            Ok(())
        }
    }
}
