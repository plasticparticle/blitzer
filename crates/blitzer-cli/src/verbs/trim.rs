use crate::Ctx;
use blitzer_core::{trim, Error, Result};
use clap::Args as ClapArgs;
use std::path::PathBuf;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// Video file. Defaults to the last recording in history.
    pub file: Option<PathBuf>,
    /// Start time (seconds or HH:MM:SS[.ms])
    #[arg(long)]
    pub from: Option<String>,
    /// End time
    #[arg(long)]
    pub to: Option<String>,
    #[arg(long, short, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// Re-encode for frame-accurate cuts (slower, not lossless).
    #[arg(long)]
    pub precise: bool,
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let file = match a.file {
        Some(f) => f,
        None => blitzer_core::history::HistoryDb::open_default()?.list(50)?.into_iter().find(|e| e.kind == "video").map(|e| e.path).ok_or_else(|| Error::Usage("no video in history".into()))?,
    };
    if a.from.is_none() && a.to.is_none() {
        return Err(Error::Usage("trim needs --from and/or --to".into()));
    }
    let out = a.out.clone().unwrap_or_else(|| trim::default_output(&file));
    let argv = trim::argv(&file, &out, a.from.as_deref(), a.to.as_deref(), a.precise);
    if ctx.dry_run {
        ctx.plan("trim", serde_json::json!({"file": file, "out": out, "argv": argv}), &[argv.join(" ")]);
        return Ok(());
    }
    trim::trim(&file, &out, a.from.as_deref(), a.to.as_deref(), a.precise)?;
    ctx.ok("trim", serde_json::json!({"file": file, "out": out, "precise": a.precise}), |v| v["out"].as_str().unwrap_or("").to_string());
    Ok(())
}
