use crate::Ctx;
use blitzer_core::Result;
use clap::Args as ClapArgs;
use std::path::PathBuf;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// Image file, or a capture mode (region | window | output | screen).
    pub target: Option<String>,
    /// Tesseract language string, e.g. deu+eng
    #[arg(long)]
    pub lang: Option<String>,
    /// Copy the recognised text to the clipboard.
    #[arg(long)]
    pub copy: bool,
    /// Store the text in the history index for this file.
    #[arg(long)]
    pub index: bool,
    /// Also report PII findings (emails, tokens, …) with rectangles.
    #[arg(long)]
    pub redact: bool,
    /// Write proposed pixelate layers into the file's .blitz sidecar.
    #[arg(long)]
    pub apply_redactions: bool,
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
}

#[cfg(not(feature = "ocr"))]
pub fn run(_ctx: &Ctx, _a: Args) -> Result<()> {
    Err(blitzer_core::Error::Unsupported("this build of blitzer has no `ocr` feature".into()))
}

#[cfg(feature = "ocr")]
pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    use blitzer_core::capture::{self, CaptureMode, CaptureRequest};
    use blitzer_core::config::PostAction;
    use blitzer_core::ocr;
    let lang = ocr::resolve_lang(a.lang.as_deref(), &ctx.cfg.ocr.lang);
    let engine = ctx.cfg.ocr.engine.clone();
    let target = a.target.clone().unwrap_or_else(|| "region".into());
    let path = PathBuf::from(&target);
    let (file, temporary) = if path.exists() {
        (path, false)
    } else {
        let mode: CaptureMode = target.parse()?;
        let mut req = CaptureRequest::from_config(&ctx.cfg, mode);
        req.actions = vec![];
        req.notify = false;
        req.out = a.out.clone().or_else(|| Some(blitzer_core::paths::runtime_dir().join(format!("ocr-{}.png", std::process::id()))));
        let plan = capture::plan(&ctx.cfg, req)?;
        if ctx.dry_run {
            let mut steps = plan.steps.clone();
            steps.push(format!("{engine} <file> stdout -l {lang} tsv"));
            ctx.plan("ocr", serde_json::to_value(&plan)?, &steps);
            return Ok(());
        }
        let r = capture::execute(&ctx.cfg, &plan)?;
        (r.path, a.out.is_none())
    };
    if ctx.dry_run {
        ctx.plan("ocr", serde_json::json!({"file": file, "lang": lang}), &[format!("{engine} {} stdout -l {lang} tsv", file.display())]);
        return Ok(());
    }
    let res = ocr::recognize(&engine, &file, &lang);
    if temporary {
        let _ = std::fs::remove_file(&file);
    }
    let res = res?;
    let copied = if a.copy {
        let ok = blitzer_core::clipboard::copy_text(&res.text).is_ok();
        if ok && !ctx.quiet {
            blitzer_core::notify::notify_glyph(blitzer_core::notify::GLYPH_TEXT, "Copied text from selection to clipboard", None, None);
        }
        ok
    } else {
        false
    };
    if a.index && !temporary {
        if let Ok(db) = blitzer_core::history::HistoryDb::open_default() {
            if let Ok(Some(e)) = db.find_by_path(&file) {
                let _ = db.set_ocr(e.id, &res.lang, &res.text);
            }
        }
    }
    let mut v = serde_json::json!({"file": file, "lang": res.lang, "text": res.text, "words": res.words, "copied": copied});
    #[cfg(feature = "redact")]
    {
        if a.redact || a.apply_redactions {
            let findings = blitzer_core::redact::scan(&res.words);
            if a.apply_redactions && !temporary {
                let sidecar = blitzer_core::paths::blitz_sidecar(&file);
                let mut doc = if sidecar.exists() {
                    blitzer_annotate::Document::load(&sidecar).map_err(blitzer_core::Error::Other)?
                } else {
                    blitzer_annotate::Document::for_image(&file).map_err(blitzer_core::Error::Other)?
                };
                for f in &findings {
                    doc.push(blitzer_annotate::Shape::Pixelate { rect: blitzer_annotate::RectF::new(f.rect.x as f32, f.rect.y as f32, f.rect.w as f32, f.rect.h as f32), block: 12 });
                }
                doc.save(&sidecar).map_err(blitzer_core::Error::Other)?;
                v["blitz"] = serde_json::json!(sidecar);
            }
            v["findings"] = serde_json::to_value(&findings)?;
        }
    }
    #[cfg(not(feature = "redact"))]
    {
        if a.redact || a.apply_redactions {
            return Err(blitzer_core::Error::Unsupported("this build has no `redact` feature".into()));
        }
    }
    let _ = PostAction::Copy;
    ctx.ok("ocr", v, |v| v["text"].as_str().unwrap_or("").to_string());
    Ok(())
}
