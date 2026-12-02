//! Still capture: selection → grab → post actions.
//!
//! Everything here is a plan first (`CapturePlan`, serialisable, printed by
//! `--dry-run`) and an execution second, so the CLI and the daemon share one
//! code path.

use crate::config::{Config, CursorMode, OverlayKind, PostAction};
use crate::error::{Error, Result};
use crate::geometry::Rect;
use crate::hypr;
use crate::paths;
use crate::theme::Palette;
use crate::tools;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CaptureMode {
    /// Region overlay; a click without drag picks the window under the cursor.
    #[default]
    Smart,
    Region,
    /// The active window, no interaction.
    Window,
    /// Interactive window pick (Omarchy's `windows` mode: slurp restricted to window rects).
    Pick,
    /// The focused monitor.
    Output,
    /// All monitors.
    Screen,
}

impl std::str::FromStr for CaptureMode {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "smart" | "" => CaptureMode::Smart,
            "region" | "area" => CaptureMode::Region,
            "window" | "win" | "active" => CaptureMode::Window,
            "pick" | "windows" => CaptureMode::Pick,
            // Omarchy's `fullscreen` means the focused monitor.
            "output" | "display" | "monitor" | "fullscreen" => CaptureMode::Output,
            "screen" | "full" | "all" => CaptureMode::Screen,
            other => return Err(Error::Usage(format!("unknown capture mode `{other}`"))),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureRequest {
    pub mode: CaptureMode,
    pub delay_ms: u64,
    pub cursor: CursorMode,
    pub overlay: OverlayKind,
    pub freeze: bool,
    pub snap_windows: bool,
    pub actions: Vec<PostAction>,
    pub editor: String,
    /// Explicit output path; `None` → timestamped in the screenshot dir.
    pub out: Option<PathBuf>,
    /// Pre-selected geometry (skips the overlay).
    pub geometry: Option<Rect>,
    pub notify: bool,
}

impl CaptureRequest {
    pub fn from_config(cfg: &Config, mode: CaptureMode) -> Self {
        let c = &cfg.capture;
        CaptureRequest {
            mode,
            delay_ms: c.delay_ms,
            cursor: c.cursor,
            overlay: c.overlay,
            freeze: c.freeze,
            snap_windows: c.snap_windows,
            actions: c.actions.clone(),
            editor: c.editor.clone(),
            out: None,
            geometry: None,
            notify: c.notify,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Selector {
    /// Geometry already known.
    Fixed,
    Native,
    Slurp,
    ActiveWindow,
    FocusedOutput,
    AllOutputs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturePlan {
    pub request: CaptureRequest,
    pub selector: Selector,
    pub geometry: Option<Rect>,
    pub path: PathBuf,
    pub persistent: bool,
    /// Not saved, but opened in the editor: `path` is a temporary file the
    /// editor deletes when it closes, and this is where saving would put it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_target: Option<PathBuf>,
    pub hide_cursor: bool,
    pub grim_args: Vec<String>,
    pub tools: Vec<String>,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CaptureResult {
    pub path: PathBuf,
    pub geometry: Rect,
    pub width: u32,
    pub height: u32,
    /// The image was kept as a file at `path`.
    pub saved: bool,
    pub copied: bool,
    pub edited: bool,
    pub pinned: bool,
    pub share_url: Option<String>,
    pub duration_ms: u64,
    pub app_class: Option<String>,
    pub title: Option<String>,
    pub monitor: Option<String>,
    pub warnings: Vec<String>,
}

pub fn native_overlay_available() -> bool {
    tools::which("blitzer-overlay").is_some() || std::env::var_os("BLITZER_OVERLAY_BIN").is_some()
}

fn overlay_bin() -> PathBuf {
    std::env::var_os("BLITZER_OVERLAY_BIN").map(PathBuf::from).or_else(|| tools::which("blitzer-overlay")).unwrap_or_else(|| PathBuf::from("blitzer-overlay"))
}

pub fn plan(cfg: &Config, req: CaptureRequest) -> Result<CapturePlan> {
    let selector = if req.geometry.is_some() {
        Selector::Fixed
    } else {
        match req.mode {
            CaptureMode::Smart | CaptureMode::Region | CaptureMode::Pick => match req.overlay {
                OverlayKind::Native => Selector::Native,
                OverlayKind::Slurp => Selector::Slurp,
                OverlayKind::Auto => {
                    if native_overlay_available() {
                        Selector::Native
                    } else {
                        Selector::Slurp
                    }
                }
            },
            CaptureMode::Window => Selector::ActiveWindow,
            CaptureMode::Output => Selector::FocusedOutput,
            CaptureMode::Screen => Selector::AllOutputs,
        }
    };
    let edit = req.actions.contains(&PostAction::Edit);
    // Only blitzer's own editor knows how to keep a capture unsaved; any
    // other one is given a real file.
    let persistent = req.actions.contains(&PostAction::Save) || req.out.is_some() || (edit && !is_internal(&req.editor));
    let target = || paths::screenshot_path(&paths::screenshot_dir(cfg.paths.screenshots.as_deref()));
    let draft_target = (edit && !persistent).then(target);
    let path = match &req.out {
        Some(p) => p.clone(),
        None if persistent => target(),
        // Several drafts can be open at once, so each has its own name.
        None if edit => paths::unused(&paths::runtime_dir().join(format!("draft-{}-{}.png", std::process::id(), chrono::Local::now().timestamp_millis()))),
        None => paths::runtime_dir().join(format!("capture-{}.png", std::process::id())),
    };
    let hide_cursor = req.cursor == CursorMode::Exclude;
    let mut grim_args: Vec<String> = cfg.capture.grim_args.clone();
    if req.cursor == CursorMode::Include {
        grim_args.push("-c".into());
    }
    let mut tools_needed = vec!["grim".to_string()];
    match selector {
        Selector::Native => tools_needed.push("blitzer-overlay".into()),
        Selector::Slurp => tools_needed.push("slurp".into()),
        _ => {}
    }
    if req.actions.contains(&PostAction::Copy) {
        tools_needed.push("wl-copy".into());
    }
    let mut steps = vec![];
    if req.delay_ms > 0 {
        steps.push(format!("wait {} ms", req.delay_ms));
    }
    if hide_cursor && hypr::available() {
        steps.push("hyprctl keyword cursor:no_hardware_cursors false (restored afterwards)".into());
    }
    if selector == Selector::Slurp && req.freeze && tools::which("hyprpicker").is_some() {
        steps.push("hyprpicker -r -z (frozen frame, killed after grim)".into());
    }
    steps.push(match selector {
        Selector::Fixed => format!("use geometry {}", req.geometry.unwrap()),
        Selector::Native => format!("blitzer-overlay{} with window rects from hyprctl", if req.freeze { " --freeze <grim frame>" } else { "" }),
        Selector::Slurp => match req.mode {
            CaptureMode::Region => "slurp".into(),
            CaptureMode::Pick => "slurp -r < hyprctl monitor+window rects".into(),
            _ => "slurp < hyprctl monitor+window rects (click snaps to the containing rect)".into(),
        },
        Selector::ActiveWindow => "hyprctl activewindow → rect".into(),
        Selector::FocusedOutput => "hyprctl monitors → focused monitor rect".into(),
        Selector::AllOutputs => "grim (all outputs)".into(),
    });
    steps.push(format!("grim {} -g <geometry> {}", grim_args.join(" "), path.display()));
    for a in &req.actions {
        steps.push(format!("post: {a:?}"));
    }
    if let Some(t) = &draft_target {
        steps.push(format!("not saved; saving in the editor writes {}", t.display()));
    }
    Ok(CapturePlan { geometry: req.geometry, request: req, selector, path, persistent, draft_target, hide_cursor, grim_args, tools: tools_needed, steps })
}

/// A full-screen frame grabbed before the overlay is shown.
pub struct FrozenFrame {
    pub path: PathBuf,
    pub layout: Rect,
    pub width: u32,
    pub height: u32,
}

impl FrozenFrame {
    pub fn scale(&self) -> f64 {
        if self.layout.w > 0 {
            self.width as f64 / self.layout.w as f64
        } else {
            1.0
        }
    }
}

impl Drop for FrozenFrame {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn layout_rect(monitors: &[hypr::Monitor]) -> Rect {
    monitors.iter().map(hypr::Monitor::rect).reduce(|a, b| a.union(&b)).unwrap_or_default()
}

/// Grabs all outputs as PPM (fast to write and parse) into the runtime dir.
pub fn grab_frozen(monitors: &[hypr::Monitor], grim_args: &[String]) -> Result<FrozenFrame> {
    paths::ensure_dir(&paths::runtime_dir())?;
    let path = paths::runtime_dir().join(format!("frozen-{}.ppm", std::process::id()));
    tools::require("grim", "pacman -S grim")?;
    let mut cmd = Command::new("grim");
    cmd.args(grim_args).args(["-t", "ppm"]).arg(&path);
    tools::run_cmd("grim", &mut cmd, None)?;
    let (width, height) = ppm_dims(&path)?;
    Ok(FrozenFrame { path, layout: layout_rect(monitors), width, height })
}

fn ppm_dims(path: &Path) -> Result<(u32, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| Error::io(path, e))?;
    let mut head = [0u8; 64];
    let n = f.read(&mut head).map_err(|e| Error::io(path, e))?;
    let s = String::from_utf8_lossy(&head[..n]);
    let mut it = s.split_whitespace();
    if it.next() != Some("P6") {
        return Err(Error::Other(anyhow::anyhow!("grim did not produce a P6 ppm")));
    }
    let w = it.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("bad ppm header"))?;
    let h = it.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("bad ppm header"))?;
    Ok((w, h))
}

/// Crops `geometry` (layout coordinates) out of a frozen frame into `out` as PNG.
pub fn crop_frozen(frame: &FrozenFrame, geometry: Rect, out: &Path) -> Result<(u32, u32)> {
    let img = image::open(&frame.path).map_err(|e| anyhow::anyhow!("decode frozen frame: {e}"))?;
    let s = frame.scale();
    let rel = geometry.relative_to(&frame.layout);
    let x = ((rel.x as f64) * s).round().max(0.0) as u32;
    let y = ((rel.y as f64) * s).round().max(0.0) as u32;
    let w = ((rel.w as f64) * s).round() as u32;
    let h = ((rel.h as f64) * s).round() as u32;
    let w = w.min(frame.width.saturating_sub(x)).max(1);
    let h = h.min(frame.height.saturating_sub(y)).max(1);
    let cropped = img.crop_imm(x, y, w, h);
    if let Some(parent) = out.parent() {
        paths::ensure_dir(parent)?;
    }
    cropped.save_with_format(out, image::ImageFormat::Png).map_err(|e| anyhow::anyhow!("write {}: {e}", out.display()))?;
    Ok((w, h))
}

/// Runs the selection overlay and returns the chosen geometry.
pub fn select(plan: &CapturePlan, palette: &Palette, monitors: &[hypr::Monitor], clients: &[hypr::Client], frozen: Option<&FrozenFrame>) -> Result<Rect> {
    match plan.selector {
        Selector::Fixed => plan.geometry.ok_or_else(|| Error::Usage("no geometry".into())),
        Selector::ActiveWindow => {
            if let Some(w) = hypr::active_window()? {
                return Ok(w.rect());
            }
            let cp = hypr::cursor_pos()?;
            hypr::window_at(clients, monitors, cp.x, cp.y).map(|c| c.rect()).ok_or_else(|| Error::Usage("no active window".into()))
        }
        Selector::FocusedOutput => monitors.iter().find(|m| m.focused).or_else(|| monitors.first()).map(hypr::Monitor::rect).ok_or_else(|| Error::Unsupported("no monitors reported".into())),
        Selector::AllOutputs => Ok(layout_rect(monitors)),
        Selector::Slurp => select_slurp(plan, palette, clients, monitors),
        Selector::Native => select_native(plan, palette, clients, monitors, frozen),
    }
}

/// Snap rectangles: windows (smallest first) then monitors, like Omarchy's
/// `get_rectangles` (which lists monitors first; slurp does not care, but our
/// click-snapping picks the first hit so windows must come first).
pub fn snap_rects(plan: &CapturePlan, clients: &[hypr::Client], monitors: &[hypr::Monitor]) -> Vec<Rect> {
    if !plan.request.snap_windows || plan.request.mode == CaptureMode::Region {
        return vec![];
    }
    let mut v = hypr::snap_rects(clients, monitors);
    v.reverse(); // smallest first
    v.extend(monitors.iter().map(hypr::Monitor::rect));
    v
}

/// Parses a selector's geometry line and applies the click rule. Both
/// selectors go through here: the rule lived only in the slurp path for a
/// while, so the native overlay returned four-pixel selections.
fn parse_selection(stdout: &str, rects: &[Rect]) -> Result<Rect> {
    let sel = stdout.trim().parse::<Rect>().map_err(|e| Error::Other(anyhow::anyhow!("{e}")))?;
    Ok(snap_click(sel, rects))
}

/// Omarchy's rule: a selection smaller than 20 px² is a click; snap it to the
/// first rectangle containing the click point.
pub fn snap_click(sel: Rect, rects: &[Rect]) -> Rect {
    if sel.area() >= 20 {
        return sel;
    }
    rects.iter().find(|r| r.contains(sel.x, sel.y)).copied().unwrap_or(sel)
}

/// Keeps `hyprpicker -r -z` alive so slurp shows a frozen frame and grim
/// captures the frozen overlay (Omarchy's trick).
pub struct Freeze(Option<std::process::Child>);

impl Freeze {
    pub fn start() -> Freeze {
        if tools::which("hyprpicker").is_none() {
            return Freeze(None);
        }
        let child = Command::new("hyprpicker").args(["-r", "-z"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();
        if child.is_some() {
            std::thread::sleep(Duration::from_millis(100));
        }
        Freeze(child)
    }
    pub fn none() -> Freeze {
        Freeze(None)
    }
    pub fn active(&self) -> bool {
        self.0.is_some()
    }
}

impl Drop for Freeze {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn select_slurp(plan: &CapturePlan, palette: &Palette, clients: &[hypr::Client], monitors: &[hypr::Monitor]) -> Result<Rect> {
    tools::require("slurp", "pacman -S slurp")?;
    let rects = snap_rects(plan, clients, monitors);
    let stdin: String = rects.iter().map(|r| format!("{}\n", r.to_slurp())).collect();
    let hexa = |c: crate::theme::Color| c.to_hex().trim_start_matches('#').to_string();
    let mut cmd = Command::new("slurp");
    cmd.args(["-d", "-w", "2", "-f", "%x,%y %wx%h"])
        .args(["-b", &hexa(palette.dim())])
        .args(["-c", &hexa(palette.accent)])
        .args(["-s", &hexa(palette.accent.with_alpha(40))])
        .args(["-B", &hexa(palette.background.with_alpha(60))]);
    if plan.request.mode == CaptureMode::Pick && !rects.is_empty() {
        cmd.arg("-r");
    }
    let out = match tools::run_cmd("slurp", &mut cmd, Some(stdin.as_bytes())) {
        Ok(o) => o,
        Err(Error::ToolFailed { status: 1, .. }) => return Err(Error::Cancelled),
        Err(e) => return Err(e),
    };
    let s = String::from_utf8_lossy(&out.stdout);
    parse_selection(&s, &rects)
}

fn select_native(plan: &CapturePlan, palette: &Palette, clients: &[hypr::Client], monitors: &[hypr::Monitor], frozen: Option<&FrozenFrame>) -> Result<Rect> {
    let snap = snap_rects(plan, clients, monitors);
    let rects: String = snap.iter().map(|r| format!("{}\n", r.to_slurp())).collect();
    let mut cmd = Command::new(overlay_bin());
    cmd.arg("--mode").arg(if plan.request.mode == CaptureMode::Smart { "smart" } else { "region" });
    cmd.arg("--palette").arg(serde_json::to_string(palette)?);
    if let Some(f) = frozen {
        cmd.arg("--freeze").arg(&f.path).arg("--layout").arg(f.layout.to_slurp());
    }
    if !rects.is_empty() {
        cmd.arg("--rects-stdin");
    }
    let out = match tools::run_cmd("blitzer-overlay", &mut cmd, Some(rects.as_bytes())) {
        Ok(o) => o,
        Err(Error::ToolFailed { status: 3, .. }) => return Err(Error::Cancelled),
        Err(Error::ToolMissing { .. }) => {
            log::warn!("blitzer-overlay not found, falling back to slurp");
            return select_slurp(plan, palette, clients, monitors);
        }
        Err(e) => return Err(e),
    };
    let s = String::from_utf8_lossy(&out.stdout);
    // The overlay has its own few-pixel drag threshold, so a press that
    // drifts past it arrives here as a deliberate selection of a few pixels.
    parse_selection(&s, &snap)
}

/// `grim -g` into `out`. Returns image dimensions.
pub fn grab(geometry: Rect, grim_args: &[String], out: &Path) -> Result<(u32, u32)> {
    tools::require("grim", "pacman -S grim")?;
    if let Some(parent) = out.parent() {
        paths::ensure_dir(parent)?;
    }
    let mut cmd = Command::new("grim");
    cmd.args(grim_args).args(["-g", &geometry.to_slurp()]).arg(out);
    tools::run_cmd("grim", &mut cmd, None)?;
    let (w, h) = image::image_dimensions(out).map_err(|e| anyhow::anyhow!("read {}: {e}", out.display()))?;
    Ok((w, h))
}

/// Executes the plan. `on_selected` is invoked with the geometry before the
/// grab (the daemon uses it to emit progress).
pub fn execute(cfg: &Config, plan: &CapturePlan) -> Result<CaptureResult> {
    let t0 = Instant::now();
    let palette = Palette::load();
    let mut result = CaptureResult { path: plan.path.clone(), ..Default::default() };

    if plan.request.delay_ms > 0 {
        if plan.request.notify && plan.request.delay_ms >= 1000 {
            crate::notify::notify(&format!("Capture in {} s", plan.request.delay_ms / 1000), None, None);
        }
        std::thread::sleep(Duration::from_millis(plan.request.delay_ms));
    }

    let (monitors, clients) = if hypr::available() { (hypr::monitors().unwrap_or_default(), hypr::clients().unwrap_or_default()) } else { (vec![], vec![]) };
    if monitors.is_empty() && matches!(plan.selector, Selector::FocusedOutput | Selector::AllOutputs | Selector::ActiveWindow) {
        // Without Hyprland we can still do a full grab.
        if plan.selector == Selector::ActiveWindow {
            return Err(Error::Unsupported("window capture needs Hyprland".into()));
        }
    }

    let _cursor = if plan.hide_cursor { hypr::CursorGuard::hide() } else { hypr::CursorGuard::noop() };

    let frozen = if plan.selector == Selector::Native && plan.request.freeze && !monitors.is_empty() {
        match grab_frozen(&monitors, &plan.grim_args) {
            Ok(f) => Some(f),
            Err(e) => {
                result.warnings.push(format!("frozen frame failed, live overlay: {e}"));
                None
            }
        }
    } else {
        None
    };

    // Slurp path: Omarchy-style frozen frame via hyprpicker, kept alive until grim is done.
    let want_freeze = plan.selector == Selector::Slurp && plan.request.freeze;
    let _freeze = if want_freeze { Freeze::start() } else { Freeze::none() };
    if want_freeze && !_freeze.active() {
        result.warnings.push("hyprpicker not installed: selecting on the live desktop instead of a frozen frame".into());
    }

    let geometry = if plan.selector == Selector::AllOutputs && monitors.is_empty() {
        // grim without -g grabs everything.
        Rect::default()
    } else {
        select(plan, &palette, &monitors, &clients, frozen.as_ref())?
    };
    if geometry.is_empty() && plan.selector != Selector::AllOutputs {
        return Err(Error::Cancelled);
    }

    let (w, h) = match &frozen {
        Some(f) => crop_frozen(f, geometry, &plan.path)?,
        None if geometry.is_empty() => {
            tools::require("grim", "pacman -S grim")?;
            let mut cmd = Command::new("grim");
            cmd.args(&plan.grim_args).arg(&plan.path);
            tools::run_cmd("grim", &mut cmd, None)?;
            image::image_dimensions(&plan.path).map_err(|e| anyhow::anyhow!("{e}"))?
        }
        None => grab(geometry, &plan.grim_args, &plan.path)?,
    };
    drop(frozen);
    drop(_freeze);
    drop(_cursor);

    result.geometry = geometry;
    result.width = w;
    result.height = h;
    if let Some(m) = monitors.iter().find(|m| m.rect().intersect(&geometry).is_some()) {
        result.monitor = Some(m.name.clone());
    }
    let cx = geometry.x + geometry.w / 2;
    let cy = geometry.y + geometry.h / 2;
    if let Some(c) = hypr::window_at(&clients, &monitors, cx, cy) {
        result.app_class = Some(c.class);
        result.title = Some(c.title);
    }

    result.saved = plan.persistent;
    run_post_actions(cfg, plan, &mut result);
    match &plan.draft_target {
        // The editor has it, and deletes it.
        Some(_) if result.edited => {}
        // The editor did not start. Nobody has seen the shot yet: keep it.
        Some(target) => {
            let kept = target.parent().map_or(Ok(()), paths::ensure_dir).and_then(|()| {
                let target = paths::unused(target);
                std::fs::copy(&plan.path, &target).map_err(|e| Error::io(&target, e))?;
                Ok(target)
            });
            match kept {
                Ok(target) => {
                    let _ = std::fs::remove_file(&plan.path);
                    result.warnings.push(format!("saved to {} because the editor did not open", target.display()));
                    result.path = target;
                    result.saved = true;
                }
                Err(e) => result.warnings.push(format!("left in {}: {e}", plan.path.display())),
            }
        }
        None if !plan.persistent => {
            let _ = std::fs::remove_file(&plan.path);
        }
        None => {}
    }
    result.duration_ms = t0.elapsed().as_millis() as u64;
    Ok(result)
}

fn run_post_actions(cfg: &Config, plan: &CapturePlan, result: &mut CaptureResult) {
    for action in &plan.request.actions {
        match action {
            PostAction::Save => {}
            PostAction::Copy => match crate::clipboard::copy_file(&plan.path, "image/png") {
                Ok(()) => result.copied = true,
                Err(e) => result.warnings.push(format!("copy: {e}")),
            },
            PostAction::Notify => {
                if plan.request.notify {
                    let name = plan.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                    // Clicking it opens the editor, as Omarchy's own toast
                    // does, unless the shot is not kept or already opening.
                    if plan.persistent && !plan.request.actions.contains(&PostAction::Edit) {
                        crate::notify::notify_action(crate::NOTIFY_CAPTURED, Some(&name), Some(&plan.path), &crate::notify::Action::edit(&plan.request.editor, &plan.path));
                    } else if plan.persistent {
                        crate::notify::notify(crate::NOTIFY_CAPTURED, Some(&name), Some(&plan.path));
                    } else {
                        // A temporary file's name says nothing, and the file
                        // may be gone before the card is drawn.
                        crate::notify::notify(crate::NOTIFY_CAPTURED, result.copied.then_some("Copied to the clipboard, not saved"), None);
                    }
                }
            }
            PostAction::Edit => match open_capture(plan) {
                Ok(()) => result.edited = true,
                Err(e) => result.warnings.push(format!("edit: {e}")),
            },
            PostAction::Pin => match Command::new(tools::which("blitzer-pin").unwrap_or_else(|| "blitzer-pin".into())).arg(&plan.path).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                Ok(_) => result.pinned = true,
                Err(e) => result.warnings.push(format!("pin: {e}")),
            },
            PostAction::Share => match cfg.share.command.as_deref() {
                Some(cmd) => match crate::share::share(cmd, &plan.path) {
                    Ok(url) => {
                        if cfg.share.copy_url {
                            let _ = crate::clipboard::copy_text(&url);
                        }
                        result.share_url = Some(url);
                    }
                    Err(e) => result.warnings.push(format!("share: {e}")),
                },
                None => result.warnings.push("share: no share.command configured".into()),
            },
        }
    }
}

fn is_internal(editor: &str) -> bool {
    matches!(editor, "internal" | "")
}

/// Opens a fresh capture in its editor, as a draft if it is not saved.
fn open_capture(plan: &CapturePlan) -> Result<()> {
    let Some(target) = &plan.draft_target else { return open_editor(&plan.request.editor, &plan.path) };
    let mut cmd = internal_editor()?;
    cmd.arg(&plan.path).arg("--draft-target").arg(target);
    detach(cmd)
}

fn internal_editor() -> Result<Command> {
    let bin = std::env::var_os("BLITZER_EDITOR_BIN")
        .map(PathBuf::from)
        .or_else(|| tools::which("blitzer-editor"))
        .ok_or_else(|| Error::ToolMissing { tool: "blitzer-editor".into(), hint: Some("build with the `editor` feature".into()) })?;
    Ok(Command::new(bin))
}

/// Opens `file` in the configured editor. `internal` → blitzer-editor,
/// `satty` → satty with Omarchy's flags, otherwise a shell command with `{file}`.
pub fn open_editor(editor: &str, file: &Path) -> Result<()> {
    let cmd = match editor {
        e if is_internal(e) => {
            let mut c = internal_editor()?;
            c.arg(file);
            c
        }
        "satty" => {
            tools::require("satty", "pacman -S satty")?;
            let mut c = Command::new("satty");
            c.args(["--filename"]).arg(file).arg("--output-filename").arg(file).args(["--early-exit", "--actions-on-enter", "save-to-clipboard", "--save-after-copy", "--copy-command", "wl-copy"]);
            c
        }
        // Same positional-argument treatment as share.command: a path
        // pasted into the template can break out of its quoting.
        custom => crate::share::shell_command(custom, file),
    };
    detach(cmd)
}

fn detach(mut cmd: Command) -> Result<()> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // The editor outlives the CLI.
    cmd.spawn().map_err(|e| Error::Other(anyhow::anyhow!("spawn editor: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Both selectors must apply the click rule. It lived only in the slurp
    /// path, so a click through the native overlay produced a few pixels.
    #[test]
    fn a_click_snaps_whichever_selector_reported_it() {
        let window = Rect::new(100, 100, 800, 600);
        let rects = [window];
        // A real drag is kept as it is.
        assert_eq!(parse_selection("10,20 300x200\n", &rects).unwrap(), Rect::new(10, 20, 300, 200));
        // A click, and a press that drifted a few pixels, snap to the window.
        assert_eq!(parse_selection("400,300 0x0", &rects).unwrap(), window);
        assert_eq!(parse_selection("400,300 4x4", &rects).unwrap(), window);
        // A click outside every rectangle has nothing to snap to.
        assert_eq!(parse_selection("5,5 2x2", &rects).unwrap(), Rect::new(5, 5, 2, 2));
        assert!(parse_selection("not a geometry", &rects).is_err());
    }

    #[test]
    fn plan_selects_backend_and_path() {
        let cfg = Config::default();
        let mut req = CaptureRequest::from_config(&cfg, CaptureMode::Region);
        req.overlay = OverlayKind::Slurp;
        let p = plan(&cfg, req).unwrap();
        assert_eq!(p.selector, Selector::Slurp);
        assert!(p.persistent);
        assert!(p.path.file_name().unwrap().to_string_lossy().starts_with("screenshot-"));
        assert!(!p.hide_cursor, "default relies on grim's no-cursor default");
        let mut req = CaptureRequest::from_config(&cfg, CaptureMode::Region);
        req.geometry = Some(Rect::new(1, 2, 3, 4));
        req.actions = vec![PostAction::Copy];
        let p = plan(&cfg, req).unwrap();
        assert_eq!(p.selector, Selector::Fixed);
        assert!(!p.persistent, "copy-only captures are not persisted");
        assert!(p.draft_target.is_none());
    }
    #[test]
    fn an_unsaved_capture_opens_as_a_draft() {
        let cfg = Config::default();
        let mut req = CaptureRequest::from_config(&cfg, CaptureMode::Region);
        req.geometry = Some(Rect::new(1, 2, 3, 4));
        req.actions = vec![PostAction::Copy, PostAction::Edit];
        req.editor = "internal".into();
        let p = plan(&cfg, req.clone()).unwrap();
        assert!(!p.persistent);
        assert!(p.path.starts_with(paths::runtime_dir()), "{}", p.path.display());
        assert!(p.draft_target.unwrap().file_name().unwrap().to_string_lossy().starts_with("screenshot-"));
        // Another editor cannot keep it unsaved.
        req.editor = "satty".into();
        let p = plan(&cfg, req.clone()).unwrap();
        assert!(p.persistent && p.draft_target.is_none());
        req.editor = "internal".into();
        req.actions.push(PostAction::Save);
        assert!(plan(&cfg, req).unwrap().persistent);
    }
    #[test]
    fn crop_scales_by_frame_scale() {
        let dir = tempfile::tempdir().unwrap();
        let ppm = dir.path().join("f.ppm");
        // 20x10 image (scale 2 of a 10x5 layout), gradient by x.
        let mut data = b"P6\n20 10\n255\n".to_vec();
        for _y in 0..10 {
            for x in 0..20u8 {
                data.extend_from_slice(&[x * 10, 0, 0]);
            }
        }
        std::fs::write(&ppm, data).unwrap();
        let frame = FrozenFrame { path: ppm, layout: Rect::new(0, 0, 10, 5), width: 20, height: 10 };
        assert_eq!(frame.scale(), 2.0);
        let out = dir.path().join("o.png");
        let (w, h) = crop_frozen(&frame, Rect::new(2, 1, 3, 2), &out).unwrap();
        assert_eq!((w, h), (6, 4));
        let img = image::open(&out).unwrap().to_rgb8();
        assert_eq!(img.get_pixel(0, 0)[0], 40, "crop starts at x=4 in frame pixels");
    }
    #[test]
    fn click_snaps_to_first_containing_rect() {
        let rects = [Rect::new(100, 100, 50, 50), Rect::new(0, 0, 1000, 1000)];
        assert_eq!(snap_click(Rect::new(120, 120, 2, 2), &rects), rects[0]);
        assert_eq!(snap_click(Rect::new(500, 500, 1, 1), &rects), rects[1]);
        assert_eq!(snap_click(Rect::new(120, 120, 30, 30), &rects), Rect::new(120, 120, 30, 30));
    }
    #[test]
    fn mode_parsing() {
        assert_eq!("display".parse::<CaptureMode>().unwrap(), CaptureMode::Output);
        assert_eq!("fullscreen".parse::<CaptureMode>().unwrap(), CaptureMode::Output, "Omarchy semantics");
        assert_eq!("windows".parse::<CaptureMode>().unwrap(), CaptureMode::Pick);
        assert!("nope".parse::<CaptureMode>().is_err());
    }
}
