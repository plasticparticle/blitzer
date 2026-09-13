use crate::Ctx;
use blitzer_core::{Error, Result};
use clap::Args as ClapArgs;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// init | path | show
    #[arg(default_value = "show")]
    pub action: String,
    /// Overwrite an existing config with `init`.
    #[arg(long)]
    pub force: bool,
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let path = blitzer_core::paths::config_file();
    match a.action.as_str() {
        "path" => {
            ctx.ok("config", serde_json::json!({"path": path, "exists": path.exists()}), |v| v["path"].as_str().unwrap_or("").to_string());
        }
        "show" => {
            let text = toml::to_string_pretty(&ctx.cfg).map_err(|e| Error::Config(e.to_string()))?;
            ctx.ok("config", serde_json::to_value(&ctx.cfg)?, |_| text.clone());
        }
        "init" => {
            if path.exists() && !a.force {
                return Err(Error::Config(format!("{} exists (use --force)", path.display())));
            }
            if ctx.dry_run {
                ctx.plan("config", serde_json::json!({"path": path}), &[format!("write default config to {}", path.display())]);
                return Ok(());
            }
            blitzer_core::paths::ensure_dir(&blitzer_core::paths::config_dir())?;
            std::fs::write(&path, blitzer_core::config::DEFAULT_CONFIG_TOML).map_err(|e| Error::io(&path, e))?;
            ctx.ok("config", serde_json::json!({"path": path, "written": true}), |v| format!("wrote {}", v["path"].as_str().unwrap_or("")));
        }
        o => return Err(Error::Usage(format!("config: expected init|path|show, got {o}"))),
    }
    Ok(())
}
