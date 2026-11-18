use crate::Ctx;
use blitzer_core::Result;
use clap::Args as ClapArgs;
use std::path::PathBuf;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// Full-page capture of this URL via the browser (recommended path).
    #[arg(long)]
    pub url: Option<String>,
    /// chromium | firefox (default: auto-detect)
    #[arg(long)]
    pub browser: Option<String>,
    /// Viewport width for browser capture.
    #[arg(long, default_value_t = 1280)]
    pub width: u32,
    /// Generic scrolling capture of a selected region (experimental, needs ydotoold).
    #[arg(long)]
    pub generic: bool,
    /// Known region (`x,y wxh`) for --generic.
    #[arg(long, short = 'g')]
    pub geometry: Option<String>,
    #[arg(long, short, value_name = "FILE")]
    pub out: Option<PathBuf>,
}

#[cfg(not(feature = "scroll"))]
pub fn run(_ctx: &Ctx, _a: Args) -> Result<()> {
    Err(blitzer_core::Error::Unsupported("this build of blitzer has no `scroll` feature".into()))
}

#[cfg(feature = "scroll")]
pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    use blitzer_core::scroll::{self, Browser};
    use blitzer_core::Error;
    let out = a.out.clone().unwrap_or_else(|| blitzer_core::paths::screenshot_path(&blitzer_core::paths::screenshot_dir(ctx.cfg.paths.screenshots.as_deref())));
    if a.generic {
        if !ctx.cfg.experimental.scroll_capture && !ctx.dry_run {
            return Err(Error::Unsupported("generic scrolling capture is experimental; set [experimental] scroll_capture = true".into()));
        }
        let region = match &a.geometry {
            Some(g) => g.parse().map_err(|e: blitzer_core::geometry::ParseRectError| Error::Usage(e.to_string()))?,
            None => {
                let mut req = blitzer_core::capture::CaptureRequest::from_config(&ctx.cfg, blitzer_core::capture::CaptureMode::Region);
                req.freeze = false;
                let plan = blitzer_core::capture::plan(&ctx.cfg, req)?;
                if ctx.dry_run {
                    ctx.plan("scroll", serde_json::json!({"mode": "generic", "out": out}), &["select region".into(), "ydotool wheel + grim per step".into(), "stitch".into()]);
                    return Ok(());
                }
                let palette = blitzer_core::theme::Palette::load();
                let monitors = blitzer_core::hypr::monitors().unwrap_or_default();
                let clients = blitzer_core::hypr::clients().unwrap_or_default();
                blitzer_core::capture::select(&plan, &palette, &monitors, &clients, None)?
            }
        };
        if ctx.dry_run {
            ctx.plan("scroll", serde_json::json!({"mode": "generic", "region": region, "out": out}), &["ydotool wheel + grim per step".into(), "stitch".into()]);
            return Ok(());
        }
        let step = ctx.cfg.experimental.scroll_step_px.max(50);
        let max = ctx.cfg.experimental.scroll_max_frames.max(2);
        let (path, report) = scroll::generic(region, &out, step, max, &ctx.cfg.capture.grim_args)?;
        ctx.ok("scroll", serde_json::json!({"mode": "generic", "path": path, "report": report, "experimental": true}), |v| {
            format!("{}  ({} frames, stopped: {})", v["path"].as_str().unwrap_or(""), v["report"]["frames"], v["report"]["stopped_reason"].as_str().unwrap_or(""))
        });
        return Ok(());
    }
    let url = a.url.clone().ok_or_else(|| Error::Usage("scroll needs --url URL (browser full-page) or --generic".into()))?;
    scroll::check_url(&url)?;
    let browser = match a.browser.as_deref() {
        None | Some("auto") => None,
        Some("chromium") | Some("chrome") => Some(Browser::Chromium),
        Some("firefox") => Some(Browser::Firefox),
        Some(o) => return Err(Error::Usage(format!("--browser {o}: expected chromium|firefox"))),
    };
    if ctx.dry_run {
        ctx.plan(
            "scroll",
            serde_json::json!({"mode": "browser", "url": url, "browser": scroll::detect_browser().map(|(b, p)| format!("{b:?} {}", p.display())), "out": out}),
            &[format!("headless browser --screenshot {url}")],
        );
        return Ok(());
    }
    let path = scroll::browser_fullpage(browser, &url, &out, a.width)?;
    ctx.ok("scroll", serde_json::json!({"mode": "browser", "url": url, "path": path}), |v| v["path"].as_str().unwrap_or("").to_string());
    Ok(())
}
