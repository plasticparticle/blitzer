use crate::Ctx;
use blitzer_core::{tools, Error, Result};
use clap::Args as ClapArgs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// run | status | stop
    #[arg(default_value = "status")]
    pub action: String,
}

fn pid_file() -> PathBuf {
    blitzer_core::paths::runtime_dir().join("daemon.pid")
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    match a.action.as_str() {
        "status" => {
            let on_bus = crate::dbus_client::daemon_running();
            let pid = std::fs::read_to_string(pid_file()).ok().and_then(|s| s.trim().parse::<u32>().ok()).filter(|p| blitzer_core::record::pid_alive(*p));
            ctx.ok("daemon", serde_json::json!({"running": on_bus, "pid": pid, "bus_name": blitzer_core::DBUS_NAME}), |v| {
                if v["running"].as_bool() == Some(true) {
                    format!("running (pid {})", v["pid"])
                } else {
                    "not running".into()
                }
            });
            Ok(())
        }
        "run" | "start" => {
            let bin =
                std::env::var_os("BLITZER_DAEMON_BIN").map(PathBuf::from).or_else(|| tools::which("blitzer-daemon")).ok_or_else(|| Error::ToolMissing { tool: "blitzer-daemon".into(), hint: None })?;
            if ctx.dry_run {
                ctx.plan("daemon", serde_json::json!({"bin": bin}), &[format!("exec {}", bin.display())]);
                return Ok(());
            }
            if crate::dbus_client::daemon_running() {
                ctx.ok("daemon", serde_json::json!({"running": true, "started": false}), |_| "already running".into());
                return Ok(());
            }
            let child = Command::new(&bin).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit()).spawn().map_err(|e| Error::Other(anyhow::anyhow!("spawn daemon: {e}")))?;
            ctx.ok("daemon", serde_json::json!({"running": true, "started": true, "pid": child.id()}), |v| format!("started (pid {})", v["pid"]));
            Ok(())
        }
        "stop" => {
            let pid = std::fs::read_to_string(pid_file())
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .filter(|p| blitzer_core::record::pid_alive(*p))
                .ok_or_else(|| Error::Daemon("not running".into()))?;
            if ctx.dry_run {
                ctx.plan("daemon", serde_json::json!({"pid": pid}), &[format!("SIGTERM {pid}")]);
                return Ok(());
            }
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            ctx.ok("daemon", serde_json::json!({"stopped": true, "pid": pid}), |_| "stopped".into());
            Ok(())
        }
        o => Err(Error::Usage(format!("daemon: expected run|status|stop, got {o}"))),
    }
}
