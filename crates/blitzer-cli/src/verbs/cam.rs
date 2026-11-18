use crate::Ctx;
use blitzer_core::{tools, Error, Result};
use clap::Args as ClapArgs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// start | stop | toggle
    #[arg(default_value = "toggle")]
    pub action: String,
    /// Camera device (e.g. /dev/video0)
    #[arg(long)]
    pub device: Option<String>,
    /// s | m | l
    #[arg(long)]
    pub size: Option<String>,
    /// tl | tr | bl | br
    #[arg(long)]
    pub corner: Option<String>,
}

const PID_FILE: &str = "cam.pid";

fn pid_file() -> PathBuf {
    blitzer_core::paths::runtime_dir().join(PID_FILE)
}

fn running() -> Option<u32> {
    let pid: u32 = blitzer_core::paths::read_runtime(PID_FILE)?.trim().parse().ok()?;
    if blitzer_core::record::pid_alive(pid) {
        Some(pid)
    } else {
        None
    }
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let action = match a.action.as_str() {
        "toggle" => {
            if running().is_some() {
                "stop"
            } else {
                "start"
            }
        }
        "start" | "stop" => a.action.as_str(),
        o => return Err(Error::Usage(format!("cam: expected start|stop|toggle, got {o}"))),
    };
    if action == "stop" {
        let pid = running().ok_or_else(|| Error::Usage("webcam overlay not running".into()))?;
        if ctx.dry_run {
            ctx.plan("cam", serde_json::json!({"action": "stop", "pid": pid}), &[format!("SIGTERM {pid}")]);
            return Ok(());
        }
        blitzer_core::record::signal(pid, libc::SIGTERM);
        let _ = std::fs::remove_file(pid_file());
        ctx.ok("cam", serde_json::json!({"action": "stop", "pid": pid}), |_| String::new());
        return Ok(());
    }
    let bin = tools::which("blitzer-cam").ok_or_else(|| Error::ToolMissing { tool: "blitzer-cam".into(), hint: Some("webcam PiP is not part of this build; see ARCHITECTURE.md R3".into()) })?;
    let mut argv: Vec<String> = vec![];
    if let Some(d) = &a.device {
        argv.extend(["--device".into(), d.clone()]);
    }
    argv.extend(["--size".into(), a.size.clone().unwrap_or_else(|| ctx.cfg.record.webcam_size.clone())]);
    argv.extend(["--corner".into(), a.corner.clone().unwrap_or_else(|| ctx.cfg.record.webcam_corner.clone())]);
    if ctx.dry_run {
        ctx.plan("cam", serde_json::json!({"action": "start", "bin": bin, "args": argv}), &[format!("{} {}", bin.display(), argv.join(" "))]);
        return Ok(());
    }
    let child = Command::new(&bin).args(&argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| Error::Other(anyhow::anyhow!("spawn blitzer-cam: {e}")))?;
    blitzer_core::paths::ensure_dir(&blitzer_core::paths::runtime_dir())?;
    std::fs::write(pid_file(), child.id().to_string()).map_err(|e| Error::io(pid_file(), e))?;
    ctx.ok("cam", serde_json::json!({"action": "start", "pid": child.id()}), |_| String::new());
    Ok(())
}
