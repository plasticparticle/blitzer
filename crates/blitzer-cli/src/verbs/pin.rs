use crate::Ctx;
use blitzer_core::{tools, Error, Result};
use clap::Args as ClapArgs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// Image to pin. Defaults to the last capture.
    pub file: Option<PathBuf>,
    /// Position `X,Y` in layout pixels.
    #[arg(long)]
    pub at: Option<String>,
    #[arg(long)]
    pub scale: Option<f32>,
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let file = match a.file {
        Some(f) => f,
        None => blitzer_core::history::HistoryDb::open_default()?.last()?.map(|e| e.path).ok_or_else(|| Error::Usage("no file given and history is empty".into()))?,
    };
    let bin = std::env::var_os("BLITZER_PIN_BIN").map(PathBuf::from).or_else(|| tools::which("blitzer-pin")).ok_or_else(|| Error::ToolMissing { tool: "blitzer-pin".into(), hint: None })?;
    let mut argv: Vec<String> = vec![file.to_string_lossy().into_owned()];
    if let Some(at) = &a.at {
        argv.extend(["--at".into(), at.clone()]);
    }
    if let Some(s) = a.scale {
        argv.extend(["--scale".into(), s.to_string()]);
    }
    if ctx.dry_run {
        ctx.plan("pin", serde_json::json!({"bin": bin, "args": argv}), &[format!("{} {}", bin.display(), argv.join(" "))]);
        return Ok(());
    }
    let child = Command::new(&bin).args(&argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| Error::Other(anyhow::anyhow!("spawn blitzer-pin: {e}")))?;
    ctx.ok("pin", serde_json::json!({"file": file, "pid": child.id()}), |_| String::new());
    Ok(())
}
