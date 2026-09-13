//! `blitzer-daemon` — the D-Bus facade `org.omarchy.Blitzer`.
//!
//! Nothing in Tier 1 requires the daemon: the CLI executes in-process and
//! the recording state lives in a runtime file. The daemon exists so that
//! third parties (walker, Waybar, scripts) get a stable API with signals,
//! and so that D-Bus activation can start blitzer on demand.

use blitzer_core::capture::{self, CaptureMode, CaptureRequest};
use blitzer_core::config::{Config, PostAction};
use blitzer_core::history::{HistoryDb, NewEntry};
use blitzer_core::record::{self, RecordMode, RecordRequest};
use blitzer_core::{paths, DBUS_NAME, DBUS_PATH};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{fdo, interface, Connection};

type Options<'a> = HashMap<String, Value<'a>>;

fn opt_str(o: &Options<'_>, k: &str) -> Option<String> {
    o.get(k).and_then(|v| match v {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    })
}
fn opt_bool(o: &Options<'_>, k: &str) -> Option<bool> {
    o.get(k).and_then(|v| match v {
        Value::Bool(b) => Some(*b),
        _ => None,
    })
}
fn opt_u64(o: &Options<'_>, k: &str) -> Option<u64> {
    o.get(k).and_then(|v| match v {
        Value::U32(n) => Some(*n as u64),
        Value::U64(n) => Some(*n),
        Value::I32(n) => Some(*n as u64),
        Value::I64(n) => Some(*n as u64),
        _ => None,
    })
}

fn to_dict(v: &serde_json::Value) -> HashMap<String, OwnedValue> {
    let mut m = HashMap::new();
    if let serde_json::Value::Object(o) = v {
        for (k, v) in o {
            let ov: Option<OwnedValue> = match v {
                serde_json::Value::Bool(b) => Value::Bool(*b).try_into().ok(),
                serde_json::Value::Number(n) if n.is_i64() => Value::I64(n.as_i64().unwrap()).try_into().ok(),
                serde_json::Value::Number(n) if n.is_u64() => Value::U64(n.as_u64().unwrap()).try_into().ok(),
                serde_json::Value::Number(n) => Value::F64(n.as_f64().unwrap_or(0.0)).try_into().ok(),
                serde_json::Value::String(s) => Value::Str(s.as_str().into()).try_into().ok(),
                serde_json::Value::Null => None,
                other => Value::Str(other.to_string().into()).try_into().ok(),
            };
            if let Some(ov) = ov {
                m.insert(k.clone(), ov);
            }
        }
    }
    m
}

fn dbus_err(e: blitzer_core::Error) -> fdo::Error {
    match e {
        blitzer_core::Error::Cancelled => fdo::Error::Failed("cancelled".into()),
        blitzer_core::Error::Usage(m) => fdo::Error::InvalidArgs(m),
        blitzer_core::Error::ToolMissing { .. } => fdo::Error::FileNotFound(e.to_string()),
        other => fdo::Error::Failed(other.to_string()),
    }
}

#[derive(Clone)]
struct Shared {
    cfg: Arc<Mutex<Config>>,
}

impl Shared {
    fn cfg(&self) -> Config {
        self.cfg.lock().map(|c| c.clone()).unwrap_or_default()
    }
}

fn add_history(cfg: &Config, e: NewEntry) -> Option<i64> {
    if !cfg.history.enabled {
        return None;
    }
    let db = HistoryDb::open_default().ok()?;
    db.add(&e, cfg.history.thumbnails, cfg.history.thumb_size).ok()
}

// ---------------------------------------------------------------- Capture

struct CaptureIface(Shared);

#[interface(name = "org.omarchy.Blitzer.Capture")]
impl CaptureIface {
    /// Options: mode (s smart|region|pick|window|output|screen), delay (u ms),
    /// cursor (s auto|include|exclude), overlay (s auto|native|slurp),
    /// freeze (b), copy/edit/pin/share/save (b), out (s),
    /// geometry (s "x,y wxh"), notify (b). Returns the path and a result dict.
    /// A result with `switch_to_video` true means the user pressed `V`: no
    /// file was written, and `geometry` is the region to record.
    async fn capture(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, options: Options<'_>) -> fdo::Result<(String, HashMap<String, OwnedValue>)> {
        let cfg = self.0.cfg();
        let mode: CaptureMode = opt_str(&options, "mode").unwrap_or_default().parse().map_err(dbus_err)?;
        let mut req = CaptureRequest::from_config(&cfg, mode);
        if let Some(d) = opt_u64(&options, "delay") {
            req.delay_ms = d;
        }
        if let Some(c) = opt_str(&options, "cursor") {
            req.cursor = match c.as_str() {
                "include" => blitzer_core::config::CursorMode::Include,
                "exclude" => blitzer_core::config::CursorMode::Exclude,
                _ => blitzer_core::config::CursorMode::Auto,
            };
        }
        if let Some(o) = opt_str(&options, "out") {
            req.out = Some(o.into());
        }
        if let Some(o) = opt_str(&options, "overlay") {
            req.overlay = match o.as_str() {
                "native" => blitzer_core::config::OverlayKind::Native,
                "slurp" => blitzer_core::config::OverlayKind::Slurp,
                "auto" => blitzer_core::config::OverlayKind::Auto,
                other => return Err(fdo::Error::InvalidArgs(format!("overlay `{other}`: expected auto|native|slurp"))),
            };
        }
        if let Some(g) = opt_str(&options, "geometry") {
            req.geometry = Some(g.parse().map_err(|e: blitzer_core::geometry::ParseRectError| fdo::Error::InvalidArgs(e.to_string()))?);
        }
        if let Some(d) = opt_bool(&options, "freeze") {
            req.freeze = d;
        }
        if let Some(n) = opt_bool(&options, "notify") {
            req.notify = n;
        }
        for (key, action) in [("copy", PostAction::Copy), ("edit", PostAction::Edit), ("pin", PostAction::Pin), ("share", PostAction::Share), ("save", PostAction::Save)] {
            match opt_bool(&options, key) {
                Some(true) if !req.actions.contains(&action) => req.actions.push(action),
                Some(false) => req.actions.retain(|a| *a != action),
                _ => {}
            }
        }
        let plan = capture::plan(&cfg, req).map_err(dbus_err)?;
        let cfg2 = cfg.clone();
        let (result, persistent) = blocking::unblock(move || capture::execute(&cfg2, &plan).map(|r| (r, plan.persistent))).await.map_err(dbus_err)?;
        let history_id = if persistent {
            add_history(
                &cfg,
                NewEntry {
                    path: result.path.clone(),
                    kind: "image".into(),
                    width: result.width,
                    height: result.height,
                    duration_ms: result.duration_ms,
                    geometry: Some(result.geometry),
                    monitor: result.monitor.clone(),
                    app_class: result.app_class.clone(),
                    title: result.title.clone(),
                    tags: vec![],
                },
            )
        } else {
            None
        };
        let mut v = serde_json::to_value(&result).unwrap_or_default();
        v["history_id"] = serde_json::json!(history_id);
        // `V` in the overlay produces no file; callers see switch_to_video
        // with the geometry and can call Record.Start themselves.
        let path = if result.switch_to_video { String::new() } else { result.path.to_string_lossy().into_owned() };
        let _ = Self::capture_done(&emitter, &path, &v.to_string()).await;
        Ok((path, to_dict(&v)))
    }

    /// Called by the CLI after an in-process capture so listeners get the signal.
    async fn announce(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, path: String, result_json: String) -> fdo::Result<()> {
        Self::capture_done(&emitter, &path, &result_json).await.map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    #[zbus(signal)]
    async fn capture_done(emitter: &SignalEmitter<'_>, path: &str, result_json: &str) -> zbus::Result<()>;
}

// ----------------------------------------------------------------- Record

struct RecordIface(Shared);

#[interface(name = "org.omarchy.Blitzer.Record")]
impl RecordIface {
    /// Options: mode (s region|window|output), audio (s), codec (s), fps (u),
    /// gif (b), webcam (b), out (s), geometry (s).
    async fn start(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, options: Options<'_>) -> fdo::Result<String> {
        let cfg = self.0.cfg();
        let mode: RecordMode = opt_str(&options, "mode").unwrap_or_default().parse().map_err(dbus_err)?;
        let mut req = RecordRequest::from_config(&cfg, mode);
        if let Some(a) = opt_str(&options, "audio") {
            req.audio = match a.as_str() {
                "mic" => blitzer_core::config::AudioMode::Mic,
                "system" => blitzer_core::config::AudioMode::System,
                "both" => blitzer_core::config::AudioMode::Both,
                _ => blitzer_core::config::AudioMode::None,
            };
        }
        if let Some(c) = opt_str(&options, "codec") {
            req.codec = match c.as_str() {
                "hevc" => blitzer_core::config::Codec::Hevc,
                "av1" => blitzer_core::config::Codec::Av1,
                _ => blitzer_core::config::Codec::H264,
            };
        }
        if let Some(f) = opt_u64(&options, "fps") {
            req.fps = f as u32;
        }
        req.gif = opt_bool(&options, "gif").unwrap_or(req.gif);
        req.webcam = opt_bool(&options, "webcam").unwrap_or(req.webcam);
        if let Some(o) = opt_str(&options, "out") {
            req.out = Some(o.into());
        }
        if let Some(g) = opt_str(&options, "geometry") {
            req.geometry = Some(g.parse().map_err(|e: blitzer_core::geometry::ParseRectError| fdo::Error::InvalidArgs(e.to_string()))?);
        }
        let plan = record::plan(&cfg, req).map_err(dbus_err)?;
        let cfg2 = cfg.clone();
        let st = blocking::unblock(move || record::start(&cfg2, &plan)).await.map_err(dbus_err)?;
        let path = st.final_path.to_string_lossy().into_owned();
        let _ = Self::emit_state_changed(&emitter, "recording", &path).await;
        let _ = self.state_changed_prop(&emitter).await;
        Ok(path)
    }

    async fn stop(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<String> {
        let cfg = self.0.cfg();
        let cfg2 = cfg.clone();
        let st = blocking::unblock(move || record::stop(&cfg2)).await.map_err(dbus_err)?;
        let (w, h) = st.geometry.map(|g| (g.w as u32, g.h as u32)).unwrap_or((0, 0));
        add_history(
            &cfg,
            NewEntry {
                path: st.final_path.clone(),
                kind: "video".into(),
                width: w,
                height: h,
                duration_ms: record::elapsed(&st) * 1000,
                geometry: st.geometry,
                monitor: st.monitor.clone(),
                ..Default::default()
            },
        );
        let path = st.final_path.to_string_lossy().into_owned();
        let _ = Self::emit_state_changed(&emitter, "idle", &path).await;
        let _ = self.state_changed_prop(&emitter).await;
        Ok(path)
    }

    async fn pause(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        let st = blocking::unblock(record::pause).await.map_err(dbus_err)?;
        let _ = Self::emit_state_changed(&emitter, "paused", &st.final_path.to_string_lossy()).await;
        let _ = self.state_changed_prop(&emitter).await;
        Ok(())
    }

    async fn resume(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        let st = blocking::unblock(record::resume).await.map_err(dbus_err)?;
        let _ = Self::emit_state_changed(&emitter, "recording", &st.final_path.to_string_lossy()).await;
        let _ = self.state_changed_prop(&emitter).await;
        Ok(())
    }

    /// Start with defaults if idle, stop otherwise. Returns the new state.
    async fn toggle(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<String> {
        if record::load_state().is_some() {
            self.stop(emitter).await?;
            Ok("idle".into())
        } else {
            self.start(emitter, HashMap::new()).await?;
            Ok("recording".into())
        }
    }

    /// Called by the CLI after it changed the recording state in-process.
    async fn announce(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, state: String, path: String) -> fdo::Result<()> {
        let _ = Self::emit_state_changed(&emitter, &state, &path).await;
        let _ = self.state_changed_prop(&emitter).await;
        Ok(())
    }

    #[zbus(property)]
    fn state(&self) -> String {
        record::status().state
    }

    #[zbus(property)]
    fn current_file(&self) -> String {
        record::status().path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }

    #[zbus(property)]
    fn elapsed(&self) -> u64 {
        record::status().elapsed
    }

    /// Ready-made Waybar payload as JSON.
    #[zbus(property)]
    fn waybar(&self) -> String {
        serde_json::to_string(&record::status().waybar).unwrap_or_default()
    }

    /// `StateChanged(s state, s path)` — state is idle | recording | paused.
    #[zbus(signal, name = "StateChanged")]
    async fn emit_state_changed(emitter: &SignalEmitter<'_>, state: &str, path: &str) -> zbus::Result<()>;
}

impl RecordIface {
    /// Emits `PropertiesChanged` for the derived properties.
    async fn state_changed_prop(&self, emitter: &SignalEmitter<'_>) -> zbus::Result<()> {
        self.state_changed(emitter).await?;
        self.current_file_changed(emitter).await?;
        self.elapsed_changed(emitter).await?;
        self.waybar_changed(emitter).await
    }
}

// ---------------------------------------------------------------- History

struct HistoryIface(Shared);

fn entry_dict(e: &blitzer_core::history::Entry) -> HashMap<String, OwnedValue> {
    to_dict(&serde_json::to_value(e).unwrap_or_default())
}

#[interface(name = "org.omarchy.Blitzer.History")]
impl HistoryIface {
    async fn add(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, path: String, meta: Options<'_>) -> fdo::Result<i64> {
        let cfg = self.0.cfg();
        let (w, h) = image_dims(&path);
        let e = NewEntry {
            path: path.clone().into(),
            kind: opt_str(&meta, "kind").unwrap_or_else(|| "image".into()),
            width: w,
            height: h,
            title: opt_str(&meta, "title"),
            app_class: opt_str(&meta, "app_class"),
            tags: opt_str(&meta, "tags").map(|t| t.split(',').map(str::to_string).collect()).unwrap_or_default(),
            ..Default::default()
        };
        let id = blocking::unblock(move || HistoryDb::open_default().and_then(|db| db.add(&e, cfg.history.thumbnails, cfg.history.thumb_size))).await.map_err(dbus_err)?;
        let _ = Self::added(&emitter, id, &path).await;
        Ok(id)
    }

    async fn list(&self, limit: u32) -> fdo::Result<Vec<HashMap<String, OwnedValue>>> {
        let v = blocking::unblock(move || HistoryDb::open_default().and_then(|db| db.list(limit))).await.map_err(dbus_err)?;
        Ok(v.iter().map(entry_dict).collect())
    }

    async fn search(&self, query: String, limit: u32) -> fdo::Result<Vec<HashMap<String, OwnedValue>>> {
        let v = blocking::unblock(move || HistoryDb::open_default().and_then(|db| db.search(&query, limit))).await.map_err(dbus_err)?;
        Ok(v.iter().map(entry_dict).collect())
    }

    async fn get(&self, id: i64) -> fdo::Result<HashMap<String, OwnedValue>> {
        let e = blocking::unblock(move || HistoryDb::open_default().and_then(|db| db.get(id))).await.map_err(dbus_err)?;
        e.as_ref().map(entry_dict).ok_or_else(|| fdo::Error::FileNotFound(format!("no history entry {id}")))
    }

    async fn remove(&self, id: i64, delete_file: bool) -> fdo::Result<bool> {
        blocking::unblock(move || HistoryDb::open_default().and_then(|db| db.remove(id, delete_file))).await.map_err(dbus_err)
    }

    async fn tag(&self, id: i64, tag: String) -> fdo::Result<()> {
        blocking::unblock(move || HistoryDb::open_default().and_then(|db| db.tag(id, &tag))).await.map_err(dbus_err)
    }

    #[zbus(signal)]
    async fn added(emitter: &SignalEmitter<'_>, id: i64, path: &str) -> zbus::Result<()>;
}

fn image_dims(path: &str) -> (u32, u32) {
    image_dimensions(path).unwrap_or((0, 0))
}
fn image_dimensions(path: &str) -> Option<(u32, u32)> {
    // PNG header only; avoids pulling the image crate into the daemon.
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 24];
    use std::io::Read;
    f.read_exact(&mut buf).ok()?;
    if &buf[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    Some((u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]), u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]])))
}

// -------------------------------------------------------------------- Pin

struct PinIface {
    pins: Arc<Mutex<HashMap<u32, std::process::Child>>>,
    next: Arc<Mutex<u32>>,
}

/// A poisoned mutex would otherwise disable pinning for the rest of the
/// daemon's life; the guarded data is a plain map, so recovering is safe.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[interface(name = "org.omarchy.Blitzer.Pin")]
impl PinIface {
    /// Options: at (s "X,Y"), scale (s or d).
    async fn pin(&self, path: String, options: Options<'_>) -> fdo::Result<u32> {
        let bin = blitzer_core::tools::sibling_binary("blitzer-pin").ok_or_else(|| fdo::Error::FileNotFound("blitzer-pin not installed".into()))?;
        let mut cmd = std::process::Command::new(bin);
        cmd.arg(&path);
        if let Some(at) = opt_str(&options, "at") {
            cmd.args(["--at", &at]);
        }
        if let Some(s) = opt_str(&options, "scale") {
            cmd.args(["--scale", &s]);
        }
        let child = cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let mut n = lock(&self.next);
        *n += 1;
        let id = *n;
        lock(&self.pins).insert(id, child);
        Ok(id)
    }

    async fn unpin(&self, id: u32) -> fdo::Result<()> {
        let mut pins = lock(&self.pins);
        let mut child = pins.remove(&id).ok_or_else(|| fdo::Error::InvalidArgs(format!("no pin {id}")))?;
        let _ = child.kill();
        let _ = child.wait();
        Ok(())
    }

    async fn list(&self) -> Vec<u32> {
        let mut pins = lock(&self.pins);
        pins.retain(|_, c| matches!(c.try_wait(), Ok(None)));
        pins.keys().copied().collect()
    }
}

// ------------------------------------------------------------------- main

fn write_pid() {
    let _ = paths::ensure_dir(&paths::runtime_dir());
    let _ = std::fs::write(paths::runtime_dir().join("daemon.pid"), std::process::id().to_string());
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().filter_or("BLITZER_LOG", "info")).format_timestamp(None).init();
    let cfg = Config::load_default().unwrap_or_else(|e| {
        log::warn!("{e}; using defaults");
        Config::default()
    });
    let shared = Shared { cfg: Arc::new(Mutex::new(cfg)) };
    async_io::block_on(async move {
        let conn = Connection::session().await?;
        conn.object_server().at(DBUS_PATH, CaptureIface(shared.clone())).await?;
        conn.object_server().at(DBUS_PATH, RecordIface(shared.clone())).await?;
        conn.object_server().at(DBUS_PATH, HistoryIface(shared.clone())).await?;
        conn.object_server().at(DBUS_PATH, PinIface { pins: Default::default(), next: Default::default() }).await?;
        conn.request_name(DBUS_NAME).await?;
        write_pid();
        log::info!("{DBUS_NAME} at {DBUS_PATH}");

        // Watch the recording state: a recorder that dies on its own (or a
        // recording stopped by the CLI without the daemon) still yields a
        // StateChanged signal for Waybar & co.
        let iface = conn.object_server().interface::<_, RecordIface>(DBUS_PATH).await?;
        let mut last = record::status().state;
        loop {
            async_io::Timer::after(Duration::from_secs(2)).await;
            let now = record::status();
            if now.state != last {
                let path = now.path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                let _ = RecordIface::emit_state_changed(iface.signal_emitter(), &now.state, &path).await;
                let _ = iface.get().await.state_changed_prop(iface.signal_emitter()).await;
                last = now.state;
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    })
}
