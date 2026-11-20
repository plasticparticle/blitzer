//! Screen recording via gpu-screen-recorder (default) or wf-recorder.
//!
//! The single source of truth for "are we recording" is a state file in
//! `$XDG_RUNTIME_DIR/blitzer/recording.json` plus a liveness check on the
//! recorder pid. The CLI and the daemon both go through this module, so a
//! recording started from a keybinding can be stopped from Waybar and vice
//! versa, with or without the daemon.

use crate::config::{AudioMode, Codec, Config, RecordBackend};
use crate::error::{Error, Result};
use crate::geometry::Rect;
use crate::hypr;
use crate::paths;
use crate::tools;
use serde::{Deserialize, Serialize};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RecordMode {
    #[default]
    Region,
    Window,
    Output,
}

impl std::str::FromStr for RecordMode {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "region" | "area" | "" => RecordMode::Region,
            "window" | "win" => RecordMode::Window,
            "output" | "display" | "monitor" | "screen" | "full" => RecordMode::Output,
            other => return Err(Error::Usage(format!("unknown record mode `{other}`"))),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Gsr,
    Wf,
}

impl Backend {
    pub fn binary(self) -> &'static str {
        match self {
            Backend::Gsr => "gpu-screen-recorder",
            Backend::Wf => "wf-recorder",
        }
    }
    pub fn supports_pause(self) -> bool {
        matches!(self, Backend::Gsr)
    }
}

pub fn resolve_backend(pref: RecordBackend) -> Result<Backend> {
    match pref {
        RecordBackend::Gsr => tools::require("gpu-screen-recorder", "pacman -S gpu-screen-recorder").map(|_| Backend::Gsr),
        RecordBackend::Wf => tools::require("wf-recorder", "pacman -S wf-recorder").map(|_| Backend::Wf),
        RecordBackend::Auto => {
            if tools::which("gpu-screen-recorder").is_some() {
                Ok(Backend::Gsr)
            } else if tools::which("wf-recorder").is_some() {
                Ok(Backend::Wf)
            } else {
                Err(Error::ToolMissing { tool: "gpu-screen-recorder".into(), hint: Some("pacman -S gpu-screen-recorder (or wf-recorder)".into()) })
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRequest {
    pub mode: RecordMode,
    /// gpu-screen-recorder `-s WxH` output resolution (Omarchy caps > 4K monitors to 3840x2160).
    pub resolution: Option<String>,
    pub audio: AudioMode,
    pub codec: Codec,
    pub fps: u32,
    pub gif: bool,
    pub webcam: bool,
    pub cursor: bool,
    pub backend: RecordBackend,
    pub out: Option<PathBuf>,
    pub geometry: Option<Rect>,
    pub notify: bool,
}

impl RecordRequest {
    pub fn from_config(cfg: &Config, mode: RecordMode) -> Self {
        let r = &cfg.record;
        RecordRequest {
            mode,
            resolution: None,
            audio: r.audio,
            codec: r.codec,
            fps: r.fps,
            gif: r.gif,
            webcam: r.webcam,
            cursor: true,
            backend: r.backend,
            out: None,
            geometry: None,
            notify: r.notify,
        }
    }
}

/// Persisted while a recording runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingState {
    pub pid: u32,
    pub backend: Backend,
    pub path: PathBuf,
    pub final_path: PathBuf,
    pub gif: bool,
    pub started_at: u64,
    pub paused: bool,
    pub paused_since: Option<u64>,
    pub paused_total: u64,
    pub mode: RecordMode,
    pub geometry: Option<Rect>,
    pub monitor: Option<String>,
    pub webcam_pid: Option<u32>,
    pub audio: AudioMode,
    pub waybar_signal: u32,
}

const STATE_FILE: &str = "recording.json";

fn state_file() -> PathBuf {
    paths::runtime_dir().join(STATE_FILE)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Process state letter from a `/proc/<pid>/stat` line. The comm field is
/// parenthesised and may itself contain spaces and parentheses, so the state
/// is the first token after the *last* `)`.
fn state_char(stat_line: &str) -> Option<char> {
    stat_line.rsplit_once(')')?.1.split_whitespace().next()?.chars().next()
}

/// Whether the recorder is still running.
///
/// `kill(pid, 0)` alone is not enough: a child that has exited but not been
/// waited for is a zombie, and still answers it. The daemon starts recorders
/// in-process and never reaps them, so a recorder that died on its own kept
/// the state file alive and latched the daemon at "recording" for good.
pub fn pid_alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().as_deref().and_then(state_char) {
        Some('Z') | Some('X') => false,
        Some(_) => true,
        // No procfs: fall back to the signal probe.
        None => signal(pid, 0),
    }
}

/// A pid that names exactly one process. Pids come from files on disk, and
/// `kill` gives other values a meaning: 0 is the caller's whole process
/// group, and anything past `i32::MAX` wraps negative, where -1 is every
/// process the user owns.
fn single_process(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|p| *p > 0)
}

/// Sends `sig` to the one process `pid` (0 only probes). Returns whether it
/// was delivered; a pid that is not a single process is never signalled.
pub fn signal(pid: u32, sig: libc::c_int) -> bool {
    match single_process(pid) {
        Some(p) => unsafe { libc::kill(p, sig) == 0 },
        None => false,
    }
}

/// Best-effort reap, so our own dead children stop lingering as zombies.
/// Fails harmlessly (ECHILD) when the pid is not ours.
fn reap(pid: u32) {
    // waitpid gives 0 and negative pids a group meaning too.
    let Some(p) = single_process(pid) else { return };
    unsafe {
        let mut status = 0;
        libc::waitpid(p, &mut status, libc::WNOHANG);
    }
}

/// Loads the state, discarding it if the recorder died.
pub fn load_state() -> Option<RecordingState> {
    let text = paths::read_runtime(STATE_FILE)?;
    let st: RecordingState = serde_json::from_str(&text).ok()?;
    if pid_alive(st.pid) {
        Some(st)
    } else {
        reap(st.pid);
        // The overlay outlives its recorder otherwise, with nothing left that
        // knows how to close it.
        if let Some(cam) = st.webcam_pid {
            stop_webcam_overlay(cam);
        }
        let _ = std::fs::remove_file(state_file());
        None
    }
}

/// Advisory lock over the recording state, held across check, spawn and
/// claim. Without it two presses of a toggle binding inside the start window
/// both saw "idle" and spawned a recorder, and because the output file does
/// not exist yet both picked the same timestamped name. Released when the
/// file closes, so it cannot go stale.
struct StateLock {
    /// Holding the file open holds the lock; dropping it releases.
    _file: std::fs::File,
}

impl StateLock {
    fn acquire() -> Result<StateLock> {
        paths::ensure_dir(&paths::runtime_dir())?;
        Self::at(&paths::runtime_dir().join("recording.lock"))
    }

    /// Locks an explicit path. Separate from [`StateLock::acquire`] so tests
    /// need not repoint XDG_RUNTIME_DIR, which every thread shares.
    fn at(path: &Path) -> Result<StateLock> {
        let f = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(path).map_err(|e| Error::io(path, e))?;
        let rc = unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&f), libc::LOCK_EX) };
        if rc != 0 {
            return Err(Error::io(path, std::io::Error::last_os_error()));
        }
        Ok(StateLock { _file: f })
    }
}

fn save_state(st: &RecordingState) -> Result<()> {
    paths::ensure_dir(&paths::runtime_dir())?;
    let f = state_file();
    // Write and rename, so a reader never sees a half-written state.
    let tmp = f.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(st)?).map_err(|e| Error::io(&tmp, e))?;
    std::fs::rename(&tmp, &f).map_err(|e| Error::io(&f, e))
}

/// Closes the picture-in-picture overlay belonging to a recording.
fn stop_webcam_overlay(pid: u32) {
    signal(pid, libc::SIGTERM);
    reap(pid);
}

fn clear_state() {
    let _ = std::fs::remove_file(state_file());
}

/// Tells the bar that the recording state changed, so its indicator
/// updates: Waybar (before Omarchy 4) by `pkill -RTMIN+N waybar`, Omarchy 4's
/// Quickshell bar by `omarchy-shell -q omarchy.indicators refresh`. Its
/// indicator then asks `omarchy-capture-screenrecording --status`, which
/// sees blitzer's gpu-screen-recorder (or, with the shim, asks blitzer).
/// Both are best effort; whichever bar is not running ignores its call.
pub fn signal_waybar(n: u32) {
    let quiet = |c: &mut Command| {
        let _ = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    };
    quiet(Command::new("pkill").arg(format!("-RTMIN+{n}")).arg("waybar"));
    if tools::which("omarchy-shell").is_some() {
        quiet(Command::new("omarchy-shell").args(["-q", "omarchy.indicators", "refresh"]));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordPlan {
    pub request: RecordRequest,
    pub backend: Backend,
    pub path: PathBuf,
    pub final_path: PathBuf,
    pub argv: Vec<String>,
    pub tools: Vec<String>,
    pub steps: Vec<String>,
    pub warnings: Vec<String>,
}

fn audio_arg_gsr(a: AudioMode) -> Option<String> {
    match a {
        AudioMode::None => None,
        AudioMode::Mic => Some("default_input".into()),
        AudioMode::System => Some("default_output".into()),
        AudioMode::Both => Some("default_output|default_input".into()),
    }
}

pub fn plan(cfg: &Config, req: RecordRequest) -> Result<RecordPlan> {
    let mut warnings = vec![];
    let backend = match resolve_backend(req.backend) {
        Ok(b) => b,
        Err(e) => {
            // Planning must not fail on a missing tool (dry-run should still
            // show what would happen); `start` re-checks and fails for real.
            warnings.push(e.to_string());
            match req.backend {
                RecordBackend::Wf => Backend::Wf,
                _ => Backend::Gsr,
            }
        }
    };
    let dir = paths::screenrecord_dir(cfg.paths.recordings.as_deref());
    let final_path = match &req.out {
        Some(p) => p.clone(),
        None => paths::screenrecord_path(&dir, if req.gif { "gif" } else { "mp4" }),
    };
    let path = if req.gif || final_path.extension().map(|e| e == "gif").unwrap_or(false) { final_path.with_extension("mp4") } else { final_path.clone() };
    let mut tools_needed = vec![backend.binary().to_string()];
    if req.gif {
        tools_needed.push("ffmpeg".into());
    }
    if backend == Backend::Wf && req.audio == AudioMode::Both {
        warnings.push("wf-recorder mixes a single source; using system audio".into());
    }
    if backend == Backend::Wf && req.codec == Codec::Av1 {
        warnings.push("wf-recorder AV1 needs a VA-API driver with AV1 encode; falling back may be needed".into());
    }
    let argv = build_argv(cfg, &req, backend, &path, req.geometry, None);
    let steps = vec![
        match req.mode {
            RecordMode::Region => "select region (overlay)".to_string(),
            RecordMode::Window => "hyprctl activewindow → rect".to_string(),
            RecordMode::Output => "hyprctl monitors → focused monitor".to_string(),
        },
        format!("spawn: {}", argv.join(" ")),
        format!("write state {}", state_file().display()),
        format!("pkill -RTMIN+{} waybar; omarchy-shell -q omarchy.indicators refresh", cfg.record.waybar_signal),
    ];
    Ok(RecordPlan { request: req, backend, path, final_path, argv, tools: tools_needed, steps, warnings })
}

/// Builds the recorder command line. `geometry`/`monitor` are filled in after selection.
pub fn build_argv(cfg: &Config, req: &RecordRequest, backend: Backend, path: &Path, geometry: Option<Rect>, monitor: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = vec![backend.binary().into()];
    match backend {
        Backend::Gsr => {
            // Same argument style as Omarchy's omarchy-capture-screenrecording:
            // `-w WxH+X+Y` for a region (logical coordinates, gsr scales), `-w NAME` for a monitor.
            match (geometry, monitor) {
                (Some(g), _) => v.extend(["-w".into(), format!("{}x{}+{}+{}", g.w, g.h, g.x, g.y)]),
                (None, Some(m)) => v.extend(["-w".into(), m.into()]),
                (None, None) => v.extend(["-w".into(), "<geometry>".into()]),
            }
            if let Some(r) = &req.resolution {
                v.extend(["-s".into(), r.clone()]);
            }
            v.extend(["-k".into(), req.codec.gsr_name().into(), "-f".into(), req.fps.to_string(), "-fm".into(), "cfr".into(), "-fallback-cpu-encoding".into(), "yes".into()]);
            if !req.cursor {
                v.extend(["-cursor".into(), "no".into()]);
            }
            if let Some(a) = audio_arg_gsr(req.audio) {
                v.extend(["-a".into(), a, "-ac".into(), "aac".into()]);
            }
            v.extend(cfg.record.gsr_args.iter().cloned());
            v.extend(["-o".into(), path.to_string_lossy().into_owned()]);
        }
        Backend::Wf => {
            if let Some(g) = geometry {
                v.extend(["-g".into(), g.to_slurp()]);
            } else if let Some(m) = monitor {
                v.extend(["-o".into(), m.into()]);
            } else {
                v.extend(["-g".into(), "<geometry>".into()]);
            }
            v.extend(["-r".into(), req.fps.to_string(), "-c".into(), req.codec.wf_name().into()]);
            match req.audio {
                AudioMode::None => {}
                AudioMode::Mic => v.push("--audio".into()),
                AudioMode::System | AudioMode::Both => v.push("--audio=@DEFAULT_MONITOR@".into()),
            }
            if !req.cursor {
                v.push("--no-dmabuf".into());
            }
            v.extend(cfg.record.wf_args.iter().cloned());
            v.extend(["-f".into(), path.to_string_lossy().into_owned()]);
        }
    }
    v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub state: String,
    pub path: Option<PathBuf>,
    pub elapsed: u64,
    pub backend: Option<Backend>,
    pub pid: Option<u32>,
    /// Ready-made Waybar `custom` module payload.
    pub waybar: WaybarPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaybarPayload {
    pub text: String,
    pub alt: String,
    pub class: String,
    pub tooltip: String,
}

pub fn elapsed(st: &RecordingState) -> u64 {
    let mut e = now().saturating_sub(st.started_at).saturating_sub(st.paused_total);
    if let Some(ps) = st.paused_since {
        e = e.saturating_sub(now().saturating_sub(ps));
    }
    e
}

pub fn status() -> Status {
    match load_state() {
        None => Status {
            state: "idle".into(),
            path: None,
            elapsed: 0,
            backend: None,
            pid: None,
            waybar: WaybarPayload { text: "".into(), alt: "idle".into(), class: "idle".into(), tooltip: "not recording".into() },
        },
        Some(st) => {
            let e = elapsed(&st);
            let state = if st.paused { "paused" } else { "recording" };
            let mm = e / 60;
            let ss = e % 60;
            Status {
                state: state.into(),
                path: Some(st.final_path.clone()),
                elapsed: e,
                backend: Some(st.backend),
                pid: Some(st.pid),
                waybar: WaybarPayload {
                    text: if st.paused { "⏸".into() } else { format!("● {mm:02}:{ss:02}") },
                    alt: state.into(),
                    class: state.into(),
                    tooltip: format!("{} → {}", state, st.final_path.display()),
                },
            }
        }
    }
}

/// Starts a recording. Selection happens here (region overlay or hyprctl).
pub fn start(cfg: &Config, plan: &RecordPlan) -> Result<RecordingState> {
    // Held until the state file names our recorder, so a second start cannot
    // slip between the check and the claim.
    let lock = StateLock::acquire()?;
    if let Some(st) = load_state() {
        return Err(Error::AlreadyRecording(st.final_path));
    }
    resolve_backend(plan.request.backend)?;
    let palette = crate::theme::Palette::load();
    let (monitors, clients) = if hypr::available() { (hypr::monitors().unwrap_or_default(), hypr::clients().unwrap_or_default()) } else { (vec![], vec![]) };

    let (geometry, monitor): (Option<Rect>, Option<String>) = match (plan.request.geometry, plan.request.mode) {
        (Some(g), _) => (Some(g), None),
        (None, RecordMode::Output) => {
            let m = monitors.iter().find(|m| m.focused).or_else(|| monitors.first()).ok_or_else(|| Error::Unsupported("no monitors reported".into()))?;
            (None, Some(m.name.clone()))
        }
        (None, RecordMode::Window) => {
            let w = hypr::active_window()?.ok_or_else(|| Error::Usage("no active window".into()))?;
            (Some(w.rect()), None)
        }
        (None, RecordMode::Region) => {
            // Smart picker like Omarchy: rects for snapping, a click picks a window/monitor.
            let mut creq = crate::capture::CaptureRequest::from_config(cfg, crate::capture::CaptureMode::Smart);
            creq.freeze = false;
            let cplan = crate::capture::plan(cfg, creq)?;
            let _freeze = if cfg.capture.freeze { crate::capture::Freeze::start() } else { crate::capture::Freeze::none() };
            let sel = crate::capture::select(&cplan, &palette, &monitors, &clients, None)?;
            drop(_freeze);
            // A selection that exactly matches a monitor is recorded as that monitor (native res, no scaling).
            match monitors.iter().find(|m| m.rect() == sel) {
                Some(m) => (None, Some(m.name.clone())),
                None => (Some(sel), None),
            }
        }
    };
    let mut req = plan.request.clone();
    if req.resolution.is_none() && plan.backend == Backend::Gsr {
        if let Some(name) = &monitor {
            // Omarchy caps monitors larger than 4K to 3840x2160 (encoder limits).
            if let Some(m) = monitors.iter().find(|m| &m.name == name) {
                if m.width > 3840 || m.height > 2160 {
                    req.resolution = Some("3840x2160".into());
                }
            }
        }
    }

    if let Some(parent) = plan.path.parent() {
        paths::ensure_dir(parent)?;
    }
    paths::ensure_dir(&paths::runtime_dir())?;
    let argv = build_argv(cfg, &req, plan.backend, &plan.path, geometry, monitor.as_deref());
    let log = std::fs::File::create(paths::runtime_dir().join("recorder.log")).map_err(|e| Error::io(paths::runtime_dir(), e))?;
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    // New session so the recorder survives the CLI and does not get the
    // terminal's SIGINT; we stop it explicitly.
    cmd.process_group(0);
    let child =
        cmd.spawn()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Error::ToolMissing { tool: argv[0].clone(), hint: None } } else { Error::Other(anyhow::anyhow!("spawn recorder: {e}")) })?;
    let pid = child.id();

    let mut st = RecordingState {
        pid,
        backend: plan.backend,
        path: plan.path.clone(),
        final_path: plan.final_path.clone(),
        gif: plan.request.gif,
        started_at: now(),
        paused: false,
        paused_since: None,
        paused_total: 0,
        mode: plan.request.mode,
        geometry,
        monitor,
        webcam_pid: None,
        audio: plan.request.audio,
        waybar_signal: cfg.record.waybar_signal,
    };
    // Claim the slot before the wait below, so the lock is held for
    // milliseconds rather than for the recorder's whole start-up.
    if let Err(e) = save_state(&st) {
        // Otherwise the recorder runs on with nothing recording its pid.
        signal(pid, libc::SIGTERM);
        reap(pid);
        return Err(e);
    }
    drop(lock);

    // Like Omarchy: wait until the recorder created the file (or died).
    let t0 = Instant::now();
    while pid_alive(pid) && !plan.path.exists() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    if !pid_alive(pid) {
        reap(pid);
        clear_state();
        let stderr = std::fs::read_to_string(paths::runtime_dir().join("recorder.log")).unwrap_or_default();
        return Err(Error::ToolFailed { tool: argv[0].clone(), status: -1, stderr: stderr.trim().to_string() });
    }

    if plan.request.webcam {
        st.webcam_pid = start_webcam_overlay(cfg, &monitors);
        save_state(&st)?;
    }
    signal_waybar(cfg.record.waybar_signal);
    if plan.request.notify {
        crate::notify::notify("Recording", Some(&format!("{} · stop with the same shortcut", plan.backend.binary())), None);
    }
    Ok(st)
}

/// Stops the running recording, post-processes (GIF) and returns the final path.
pub fn stop(cfg: &Config) -> Result<RecordingState> {
    let mut st = load_state().ok_or(Error::NotRecording)?;
    if st.paused && st.backend.supports_pause() {
        // Unpause first so the encoder flushes cleanly.
        signal(st.pid, libc::SIGUSR2);
        std::thread::sleep(Duration::from_millis(100));
    }
    signal(st.pid, libc::SIGINT);
    let t0 = Instant::now();
    while pid_alive(st.pid) && t0.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(50));
    }
    if pid_alive(st.pid) {
        signal(st.pid, libc::SIGTERM);
    }
    if let Some(wp) = st.webcam_pid {
        stop_webcam_overlay(wp);
    }
    clear_state();
    signal_waybar(st.waybar_signal);

    if cfg.record.postprocess && st.path.exists() {
        if let Err(e) = postprocess(&st.path) {
            log::warn!("postprocess skipped: {e}");
        }
    }

    if st.gif {
        match to_gif(&st.path, &st.final_path, cfg.record.gif_fps, cfg.record.gif_max_width) {
            Ok(()) => {
                let _ = std::fs::remove_file(&st.path);
            }
            Err(e) => {
                log::warn!("gif conversion failed: {e}; keeping mp4");
                st.final_path = st.path.clone();
            }
        }
    }
    if cfg.record.notify {
        crate::notify::notify("Geblitzt.", Some(&st.final_path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()), None);
    }
    Ok(st)
}

pub fn pause() -> Result<RecordingState> {
    let mut st = load_state().ok_or(Error::NotRecording)?;
    if !st.backend.supports_pause() {
        return Err(Error::Unsupported(format!("{} cannot pause", st.backend.binary())));
    }
    if st.paused {
        return Ok(st);
    }
    signal(st.pid, libc::SIGUSR2);
    st.paused = true;
    st.paused_since = Some(now());
    save_state(&st)?;
    signal_waybar(st.waybar_signal);
    Ok(st)
}

pub fn resume() -> Result<RecordingState> {
    let mut st = load_state().ok_or(Error::NotRecording)?;
    if !st.paused {
        return Ok(st);
    }
    signal(st.pid, libc::SIGUSR2);
    st.paused = false;
    if let Some(ps) = st.paused_since.take() {
        st.paused_total += now().saturating_sub(ps);
    }
    save_state(&st)?;
    signal_waybar(st.waybar_signal);
    Ok(st)
}

/// `s`, `m` or `l`: `BLITZER_WEBCAM_SIZE` (set by `record --compat
/// --webcam-size=…`) over `record.webcam_size`.
fn webcam_size(cfg: &Config) -> String {
    std::env::var("BLITZER_WEBCAM_SIZE").ok().filter(|s| matches!(s.as_str(), "s" | "m" | "l")).unwrap_or_else(|| cfg.record.webcam_size.clone())
}

/// Webcam picture-in-picture. Prefers `blitzer-cam` (native layer-shell
/// surface); falls back to exactly what Omarchy does today: an `ffplay`
/// window titled `WebcamOverlay`, which Omarchy's Hyprland rules float and
/// pin. Honest label: this is an overlay *window* recorded as part of the
/// screen, not an in-stream composite (ARCHITECTURE.md R3).
pub fn start_webcam_overlay(cfg: &Config, monitors: &[hypr::Monitor]) -> Option<u32> {
    let device = std::env::var("BLITZER_WEBCAM_DEVICE").ok().or_else(detect_webcam);
    if let Some(bin) = tools::which("blitzer-cam") {
        let mut c = Command::new(bin);
        c.args(["--corner", &cfg.record.webcam_corner, "--size", &webcam_size(cfg)]);
        if let Some(d) = &device {
            c.args(["--device", d]);
        }
        return c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok().map(|c| c.id());
    }
    let device = device?;
    tools::which("ffplay")?;
    let scale = monitors.iter().find(|m| m.focused).map(|m| m.scale).unwrap_or(1.0);
    let base = match webcam_size(cfg).as_str() {
        "s" => 240.0,
        "l" => 480.0,
        _ => 360.0,
    };
    let width = (base * scale).round() as u32;
    let mut c = Command::new("ffplay");
    c.args(["-f", "v4l2", "-framerate", "30"]).arg(&device).args([
        "-vf",
        &format!("crop=iw/2:ih,scale={width}:-1"),
        "-window_title",
        "WebcamOverlay",
        "-noborder",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-loglevel",
        "quiet",
    ]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok().map(|c| c.id())
}

/// First `/dev/video*` that looks like a capture device (lowest number).
pub fn detect_webcam() -> Option<String> {
    let mut devs: Vec<_> =
        std::fs::read_dir("/dev").ok()?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("video")).unwrap_or(false)).collect();
    devs.sort();
    devs.first().map(|p| p.to_string_lossy().into_owned())
}

/// Omarchy's `finalize_recording`: drop the first 100 ms (encoder warm-up)
/// and, when there is audio, mute the PipeWire open-pop and normalise to
/// -14 LUFS. Stream-copies video unless the first GOP has discardable packets.
pub fn postprocess(path: &Path) -> Result<()> {
    tools::require("ffmpeg", "pacman -S ffmpeg")?;
    let probe = |args: &[&str]| -> String { Command::new("ffprobe").args(args).arg(path).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default() };
    let discardable = probe(&["-v", "error", "-select_streams", "v:0", "-read_intervals", "%+0.2", "-show_entries", "packet=flags", "-of", "csv=p=0"]).contains('D');
    let has_audio = probe(&["-v", "error", "-select_streams", "a", "-show_entries", "stream=codec_type", "-of", "csv=p=0"]).contains("audio");
    let processed = path.with_extension("processed.mp4");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error", "-ss", "0.1", "-i"]).arg(path);
    if discardable {
        cmd.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"]);
    } else {
        cmd.args(["-c:v", "copy"]);
    }
    if has_audio {
        cmd.args(["-af", "volume=enable='lt(t,0.4)':volume=0,afade=t=in:st=0.4:d=0.05,loudnorm=I=-14:TP=-1.5:LRA=11"]);
    }
    cmd.arg(&processed);
    match tools::run_cmd("ffmpeg", &mut cmd, None) {
        Ok(_) => std::fs::rename(&processed, path).map_err(|e| Error::io(path, e)),
        Err(e) => {
            let _ = std::fs::remove_file(&processed);
            Err(e)
        }
    }
}

/// MP4 → GIF with a two-pass palette for decent quality.
pub fn to_gif(input: &Path, output: &Path, fps: u32, max_width: u32) -> Result<()> {
    tools::require("ffmpeg", "pacman -S ffmpeg")?;
    let filter = format!("fps={fps},scale='min({max_width},iw)':-1:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error", "-i"]).arg(input).args(["-vf", &filter, "-loop", "0"]).arg(output);
    tools::run_cmd("ffmpeg", &mut cmd, None).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_char_survives_a_comm_with_spaces_and_parens() {
        assert_eq!(state_char("1234 (gpu-screen-recorder) S 1 1234"), Some('S'));
        assert_eq!(state_char("1234 (weird (prog) name) Z 1 1234"), Some('Z'));
        assert_eq!(state_char("1234 (x) R 1"), Some('R'));
        assert_eq!(state_char("garbage"), None);
    }

    /// A pid file holding 0 or a value that wraps negative must never reach
    /// `kill`: those address a process group, or everything the user runs.
    #[test]
    fn only_a_single_process_is_ever_signalled() {
        for hostile in [0, u32::MAX, i32::MAX as u32 + 1] {
            assert_eq!(single_process(hostile), None);
            assert!(!signal(hostile, 0), "{hostile}");
            assert!(!pid_alive(hostile), "{hostile}");
        }
        assert!(signal(std::process::id(), 0), "our own pid answers the probe");
        assert!(pid_alive(std::process::id()));
    }

    /// A zombie answers `kill(pid, 0)`, which is how a recorder that died on
    /// its own used to keep the daemon pinned at "recording".
    #[test]
    fn a_zombie_does_not_count_as_alive() {
        let mut child = Command::new("true").spawn().expect("spawn true");
        let pid = child.id();
        // Wait for it to exit without reaping, so it is a zombie.
        for _ in 0..200 {
            if std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().as_deref().and_then(state_char) == Some('Z') {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, 0, "the signal probe still finds a zombie");
        assert!(!pid_alive(pid), "pid_alive must not");
        let _ = child.wait();
        assert!(pid_alive(std::process::id()), "our own process is alive");
    }

    #[test]
    fn the_state_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.lock");
        let held = StateLock::at(&path).expect("first lock");
        // Exclusivity only means anything across processes, so ask one.
        let acquirable = || Command::new("flock").args(["-n".as_ref(), path.as_os_str(), "-c".as_ref(), "true".as_ref()]).status().ok().map(|s| s.success());
        assert_eq!(acquirable(), Some(false), "a second process took the lock while it was held");
        drop(held);
        assert_eq!(acquirable(), Some(true), "the lock was not released on drop");
        let _again = StateLock::at(&path).expect("re-acquire");
    }
    #[test]
    fn gsr_argv_region_and_audio() {
        let cfg = Config::default();
        let mut req = RecordRequest::from_config(&cfg, RecordMode::Region);
        req.audio = AudioMode::Both;
        let v = build_argv(&cfg, &req, Backend::Gsr, Path::new("/tmp/x.mp4"), Some(Rect::new(10, 20, 300, 200)), None);
        let s = v.join(" ");
        assert!(s.starts_with("gpu-screen-recorder -w 300x200+10+20 -k auto -f 60 -fm cfr -fallback-cpu-encoding yes"), "{s}");
        assert!(s.contains("-a default_output|default_input -ac aac"), "{s}");
        assert!(s.ends_with("-o /tmp/x.mp4"));
        let v = build_argv(&cfg, &req, Backend::Gsr, Path::new("/tmp/x.mp4"), None, Some("DP-1"));
        assert_eq!(&v[1..3], &["-w", "DP-1"]);
    }
    #[test]
    fn wf_argv() {
        let cfg = Config::default();
        let mut req = RecordRequest::from_config(&cfg, RecordMode::Region);
        req.audio = AudioMode::System;
        let v = build_argv(&cfg, &req, Backend::Wf, Path::new("/tmp/x.mp4"), Some(Rect::new(1, 2, 3, 4)), None);
        assert_eq!(&v[1..3], &["-g", "1,2 3x4"]);
        assert!(v.contains(&"--audio=@DEFAULT_MONITOR@".to_string()));
    }
    #[test]
    fn status_idle_without_state() {
        std::env::set_var("XDG_RUNTIME_DIR", tempfile::tempdir().unwrap().keep());
        let s = status();
        assert_eq!(s.state, "idle");
        assert_eq!(s.waybar.class, "idle");
    }
}
