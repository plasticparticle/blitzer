use crate::Ctx;
use blitzer_core::{Error, Result};
use clap::Args as ClapArgs;
use std::path::{Path, PathBuf};

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// PNG or .blitz project. Defaults to the most recent capture in history.
    pub file: Option<PathBuf>,
    /// Render headless to this PNG instead of opening the editor.
    #[arg(long, value_name = "FILE")]
    pub export: Option<PathBuf>,
    /// Editor: internal | satty | command with {file}
    #[arg(long)]
    pub editor: Option<String>,
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let file = match a.file {
        Some(f) => f,
        None => {
            let db = blitzer_core::history::HistoryDb::open_default()?;
            db.last()?.map(|e| e.path).ok_or_else(|| Error::Usage("no file given and history is empty".into()))?
        }
    };
    if !file.exists() {
        return Err(Error::io(&file, std::io::Error::new(std::io::ErrorKind::NotFound, "no such file")));
    }
    if let Some(out) = a.export {
        return export(ctx, &file, &out);
    }
    let editor = a.editor.clone().unwrap_or_else(|| ctx.cfg.capture.editor.clone());
    if ctx.dry_run {
        ctx.plan("edit", serde_json::json!({"file": file, "editor": editor}), &[format!("open {} with {editor}", file.display())]);
        return Ok(());
    }
    blitzer_core::capture::open_editor(&editor, &file)?;
    ctx.ok("edit", serde_json::json!({"file": file, "editor": editor}), |_| String::new());
    Ok(())
}

fn export(ctx: &Ctx, file: &Path, out: &Path) -> Result<()> {
    let (doc, blitz_path) = if file.extension().map(|e| e == "blitz").unwrap_or(false) {
        (blitzer_annotate::Document::load(file).map_err(Error::Other)?, file.to_path_buf())
    } else {
        let sidecar = blitzer_core::paths::blitz_sidecar(file);
        if sidecar.exists() {
            (blitzer_annotate::Document::load(&sidecar).map_err(Error::Other)?, sidecar)
        } else {
            (blitzer_annotate::Document::for_image(file).map_err(Error::Other)?, sidecar)
        }
    };
    if ctx.dry_run {
        ctx.plan("edit", serde_json::json!({"file": file, "export": out, "layers": doc.layers.len()}), &[format!("render {} layers → {}", doc.layers.len(), out.display())]);
        return Ok(());
    }
    blitzer_annotate::render_to_png(&doc, &blitz_path, out).map_err(|e| Error::Other(anyhow::anyhow!("{e}")))?;
    ctx.ok("edit", serde_json::json!({"file": file, "export": out, "layers": doc.layers.len()}), |v| v["export"].as_str().unwrap_or("").to_string());
    Ok(())
}
