use crate::Ctx;
use blitzer_core::capture::{self, CaptureMode, CaptureRequest};
use blitzer_core::config::{CursorMode, OverlayKind, PostAction};
use blitzer_core::geometry::Rect;
use blitzer_core::history::NewEntry;
use blitzer_core::{Error, Result};
use clap::Args as ClapArgs;
use std::path::PathBuf;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// smart | region | pick | window | output | screen  (default: smart).
    /// `pick` restricts the overlay to window rectangles; `window` takes the
    /// focused one without asking; `output` is this monitor, `screen` is all.
    pub mode: Option<String>,
    /// Extra positional args in --compat mode (ignored otherwise).
    #[arg(hide = true)]
    pub rest: Vec<String>,
    /// Delay before the overlay/capture, in milliseconds.
    #[arg(long, value_name = "MS")]
    pub delay: Option<u64>,
    /// auto | include | exclude
    #[arg(long)]
    pub cursor: Option<String>,
    /// Write to this file instead of the timestamped default.
    #[arg(long, short, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// Capture a known rectangle (`x,y wxh`) without an overlay.
    #[arg(long, short = 'g', value_name = "GEOM")]
    pub geometry: Option<String>,
    /// auto | native | slurp
    #[arg(long)]
    pub overlay: Option<String>,
    /// Do not show a frozen frame in the native overlay.
    #[arg(long)]
    pub no_freeze: bool,
    /// Do not snap to window rectangles.
    #[arg(long)]
    pub no_snap: bool,
    /// Copy to clipboard (adds to configured actions).
    #[arg(long)]
    pub copy: bool,
    /// Do not copy even if configured.
    #[arg(long, conflicts_with = "copy")]
    pub no_copy: bool,
    /// Open the editor afterwards.
    #[arg(long)]
    pub edit: bool,
    /// Pin the result to the screen.
    #[arg(long)]
    pub pin: bool,
    /// Run the configured share command.
    #[arg(long)]
    pub share: bool,
    /// Do not save a file (copy-only). Implies --copy.
    #[arg(long)]
    pub no_save: bool,
    /// Do not send a notification.
    #[arg(long)]
    pub no_notify: bool,
    /// Editor to use: internal | satty | command with {file}
    #[arg(long)]
    pub editor: Option<String>,
    /// Behave exactly like `omarchy-cmd-screenshot [MODE]` (save + edit).
    #[arg(long)]
    pub compat: bool,
}

pub fn build_request(ctx: &Ctx, a: &Args) -> Result<CaptureRequest> {
    let mut req = if a.compat {
        let mut args: Vec<String> = a.mode.iter().cloned().collect();
        args.extend(a.rest.iter().cloned());
        blitzer_core::compat::screenshot(&ctx.cfg, &args)?
    } else {
        let mode: CaptureMode = a.mode.as_deref().unwrap_or("smart").parse()?;
        CaptureRequest::from_config(&ctx.cfg, mode)
    };
    if let Some(d) = a.delay {
        req.delay_ms = d;
    }
    if let Some(c) = &a.cursor {
        req.cursor = match c.as_str() {
            "auto" => CursorMode::Auto,
            "include" | "yes" | "on" => CursorMode::Include,
            "exclude" | "no" | "off" => CursorMode::Exclude,
            o => return Err(Error::Usage(format!("--cursor {o}: expected auto|include|exclude"))),
        };
    }
    if let Some(o) = &a.overlay {
        req.overlay = match o.as_str() {
            "auto" => OverlayKind::Auto,
            "native" => OverlayKind::Native,
            "slurp" => OverlayKind::Slurp,
            o => return Err(Error::Usage(format!("--overlay {o}: expected auto|native|slurp"))),
        };
    }
    if a.no_freeze {
        req.freeze = false;
    }
    if a.no_snap {
        req.snap_windows = false;
    }
    if let Some(g) = &a.geometry {
        req.geometry = Some(g.parse::<Rect>().map_err(|e| Error::Usage(e.to_string()))?);
    }
    req.out = a.out.clone();
    if let Some(e) = &a.editor {
        req.editor = e.clone();
    }
    if a.no_notify {
        req.notify = false;
    }
    if a.no_save {
        req.actions.retain(|x| *x != PostAction::Save);
        if !req.actions.contains(&PostAction::Copy) {
            req.actions.insert(0, PostAction::Copy);
        }
    }
    if a.copy && !req.actions.contains(&PostAction::Copy) {
        req.actions.push(PostAction::Copy);
    }
    if a.no_copy {
        req.actions.retain(|x| *x != PostAction::Copy);
    }
    for (flag, action) in [(a.edit, PostAction::Edit), (a.pin, PostAction::Pin), (a.share, PostAction::Share)] {
        if flag && !req.actions.contains(&action) {
            req.actions.push(action);
        }
    }
    if ctx.quiet {
        req.notify = false;
    }
    Ok(req)
}

/// Hands a region the overlay selected over to the recorder.
fn start_recording_of(ctx: &Ctx, geometry: Rect) -> Result<()> {
    use blitzer_core::record::{self, RecordMode, RecordRequest};
    if let Some(st) = record::load_state() {
        return Err(Error::AlreadyRecording(st.final_path));
    }
    let mut req = RecordRequest::from_config(&ctx.cfg, RecordMode::Region);
    req.geometry = Some(geometry);
    let plan = record::plan(&ctx.cfg, req)?;
    let st = record::start(&ctx.cfg, &plan)?;
    crate::dbus_client::announce_record("recording", &st.final_path.to_string_lossy());
    let mut v = serde_json::to_value(&st)?;
    v["switched_to_video"] = true.into();
    ctx.ok("capture", v, |v| format!("recording → {}", v["final_path"].as_str().unwrap_or("")));
    Ok(())
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let req = build_request(ctx, &a)?;
    let plan = capture::plan(&ctx.cfg, req)?;
    if ctx.dry_run {
        let steps = plan.steps.clone();
        ctx.plan("capture", serde_json::to_value(&plan)?, &steps);
        return Ok(());
    }
    let result = capture::execute(&ctx.cfg, &plan)?;
    if result.switch_to_video {
        // The user pressed `V` in the overlay: same gesture, different medium.
        return start_recording_of(ctx, result.geometry);
    }
    let history_id = if plan.persistent {
        crate::verbs::record_history(
            ctx,
            NewEntry {
                path: result.path.clone(),
                kind: "image".into(),
                width: result.width,
                height: result.height,
                duration_ms: result.duration_ms,
                geometry: Some(result.geometry),
                monitor: result.monitor.clone(),
                app_class: result.app_class.clone(),
                title: result.title.clone(),
                tags: vec![],
            },
        )
    } else {
        None
    };
    let mut v = serde_json::to_value(&result)?;
    v["history_id"] = serde_json::json!(history_id);
    crate::dbus_client::announce_capture(&result.path.to_string_lossy(), &v.to_string());
    ctx.ok("capture", v, |v| {
        let mut s = v["path"].as_str().unwrap_or("").to_string();
        if v["copied"].as_bool() == Some(true) {
            s.push_str("  (copied)");
        }
        for w in v["warnings"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            s.push_str(&format!("\nwarning: {}", w.as_str().unwrap_or("")));
        }
        s
    });
    Ok(())
}
