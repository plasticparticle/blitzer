//! Minimal Hyprland IPC client. Talks to the control socket directly (no
//! subprocess) and falls back to the `hyprctl` binary.

use crate::error::{Error, Result};
use crate::geometry::Rect;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Client {
    pub address: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub at: [i32; 2],
    #[serde(default)]
    pub size: [i32; 2],
    #[serde(default)]
    pub mapped: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub floating: bool,
    #[serde(default)]
    pub monitor: i64,
    #[serde(default)]
    pub workspace: Workspace,
    #[serde(default, rename = "focusHistoryID")]
    pub focus_history_id: i64,
    #[serde(default)]
    pub pid: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Workspace {
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub transform: i32,
    #[serde(default)]
    pub focused: bool,
    #[serde(default, rename = "activeWorkspace")]
    pub active_workspace: Workspace,
    /// Logical pixels taken by bars and other exclusive layers, in
    /// Hyprland's order: left, top, right, bottom.
    #[serde(default)]
    pub reserved: [i32; 4],
}
fn one() -> f64 {
    1.0
}

impl Client {
    pub fn rect(&self) -> Rect {
        Rect::new(self.at[0], self.at[1], self.size[0], self.size[1])
    }
}

impl Monitor {
    /// Logical (layout) rectangle: pixel size divided by scale, rotated by transform.
    pub fn rect(&self) -> Rect {
        let (w, h) = if self.transform % 2 == 1 { (self.height, self.width) } else { (self.width, self.height) };
        Rect::new(self.x, self.y, (w as f64 / self.scale).round() as i32, (h as f64 / self.scale).round() as i32)
    }

    /// The logical rectangle windows may occupy: `rect` minus `reserved`.
    pub fn usable(&self) -> Rect {
        let r = self.rect();
        let [left, top, right, bottom] = self.reserved.map(|v| v.max(0));
        Rect::new(r.x + left, r.y + top, (r.w - left - right).max(0), (r.h - top - bottom).max(0))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CursorPos {
    pub x: i32,
    pub y: i32,
}

fn socket_path() -> Option<PathBuf> {
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let rt = std::env::var_os("XDG_RUNTIME_DIR")?;
    let p = PathBuf::from(rt).join("hypr").join(sig).join(".socket.sock");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

/// Sends a raw request to Hyprland (`j/clients`, `keyword ...`, `dispatch ...`).
pub fn request(req: &str) -> Result<String> {
    if let Some(sock) = socket_path() {
        let mut s = UnixStream::connect(&sock).map_err(|e| Error::io(&sock, e))?;
        s.set_read_timeout(Some(Duration::from_secs(3))).ok();
        s.write_all(req.as_bytes()).map_err(|e| Error::io(&sock, e))?;
        let mut out = String::new();
        s.read_to_string(&mut out).map_err(|e| Error::io(&sock, e))?;
        return Ok(out);
    }
    // Fallback: hyprctl binary (handles the `j/` prefix as `-j`).
    let (json, body) = match req.strip_prefix("j/") {
        Some(b) => (true, b),
        None => (false, req),
    };
    let mut args: Vec<&str> = if json { vec!["-j"] } else { vec![] };
    args.extend(body.split_whitespace());
    let out = crate::tools::run("hyprctl", &args, None).map_err(|e| match e {
        Error::ToolMissing { .. } => Error::Unsupported("not running under Hyprland (no socket, no hyprctl)".into()),
        other => other,
    })?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn available() -> bool {
    socket_path().is_some() || crate::tools::which("hyprctl").is_some()
}

pub fn clients() -> Result<Vec<Client>> {
    Ok(serde_json::from_str(&request("j/clients")?)?)
}
pub fn monitors() -> Result<Vec<Monitor>> {
    Ok(serde_json::from_str(&request("j/monitors")?)?)
}
pub fn active_window() -> Result<Option<Client>> {
    let s = request("j/activewindow")?;
    if s.trim().is_empty() || s.trim() == "{}" {
        return Ok(None);
    }
    Ok(serde_json::from_str(&s).ok())
}
pub fn cursor_pos() -> Result<CursorPos> {
    Ok(serde_json::from_str(&request("j/cursorpos")?)?)
}
/// Whether a command reply means success. Hyprland answers `ok`, and reports
/// failure as a reply body rather than as a transport error, so a caller that
/// only checks `is_ok()` cannot tell the two apart.
fn reply_ok(reply: &str) -> bool {
    reply.trim().eq_ignore_ascii_case("ok")
}

/// `cursor:no_hardware_cursors` + `2` -> `hl.config({ cursor = { no_hardware_cursors = 2 } })`.
fn lua_config_expr(key: &str, value: &str) -> String {
    let literal = match value {
        "true" | "false" => value.to_string(),
        v if v.parse::<f64>().is_ok() => v.to_string(),
        v => format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")),
    };
    let mut expr = literal;
    for part in key.split(':').rev() {
        expr = format!("{{ {part} = {expr} }}");
    }
    format!("hl.config({expr})")
}

/// Sets a Hyprland option.
///
/// Hyprland's Lua config provider refuses `keyword` outright ("keyword can't
/// work with non-legacy parsers. Use eval.") and returns that refusal as an
/// ordinary reply, so the old call looked like it had succeeded and cursor
/// exclusion quietly did nothing. Try `eval` first, as Omarchy's own capture
/// script does, and keep `keyword` for legacy configs.
pub fn keyword(key: &str, value: &str) -> Result<()> {
    let expr = lua_config_expr(key, value);
    match request(&format!("eval {expr}")) {
        Ok(r) if reply_ok(&r) => return Ok(()),
        Ok(r) => log::debug!("hyprctl eval {expr}: {}", r.trim()),
        Err(e) => log::debug!("hyprctl eval {expr}: {e}"),
    }
    let reply = request(&format!("keyword {key} {value}"))?;
    if reply_ok(&reply) {
        Ok(())
    } else {
        Err(Error::Other(anyhow::anyhow!("hyprctl keyword {key} {value}: {}", reply.trim())))
    }
}
pub fn dispatch(cmd: &str) -> Result<()> {
    request(&format!("dispatch {cmd}")).map(|_| ())
}
/// `getoption` for a bool/int option. Returns the raw `int:` value when present.
pub fn get_option_int(key: &str) -> Result<Option<i64>> {
    let s = request(&format!("j/getoption {key}"))?;
    let v: serde_json::Value = serde_json::from_str(&s)?;
    Ok(v.get("int").and_then(|i| i.as_i64()))
}

/// Visible, mapped windows on the given workspaces (or all), largest last so
/// that smaller windows win on overlap when snapping.
pub fn snap_rects(clients: &[Client], monitors: &[Monitor]) -> Vec<Rect> {
    let active: Vec<i64> = monitors.iter().map(|m| m.active_workspace.id).collect();
    let mut v: Vec<Rect> = clients.iter().filter(|c| c.mapped && !c.hidden && active.contains(&c.workspace.id)).map(Client::rect).filter(|r| !r.is_empty()).collect();
    v.sort_by_key(|r| std::cmp::Reverse(r.area()));
    v
}

/// The window under the cursor, preferring floating (topmost) windows.
pub fn window_at(clients: &[Client], monitors: &[Monitor], x: i32, y: i32) -> Option<Client> {
    let active: Vec<i64> = monitors.iter().map(|m| m.active_workspace.id).collect();
    let mut hits: Vec<&Client> = clients.iter().filter(|c| c.mapped && !c.hidden && active.contains(&c.workspace.id) && c.rect().contains(x, y)).collect();
    hits.sort_by_key(|c| (!c.floating, c.focus_history_id));
    hits.first().cloned().cloned()
}

/// RAII guard that forces hardware cursors (`cursor:no_hardware_cursors false`)
/// for the duration of a capture so the cursor plane is not composited into
/// the frame, then restores the previous value. Only used for
/// `cursor = "exclude"`; the default relies on grim's default (no cursor).
/// Confirms that setting an option works, by writing
/// `cursor:no_hardware_cursors` back to the value it already has. No visible
/// effect, but it exercises exactly the path `CursorGuard` depends on, which
/// silently stopped working when Hyprland moved to a Lua config.
pub fn self_test_set_option() -> Result<String> {
    let key = "cursor:no_hardware_cursors";
    let current = get_option_int(key)?.ok_or_else(|| Error::Other(anyhow::anyhow!("{key}: no value")))?;
    keyword(key, &current.to_string())?;
    Ok(format!("{key} = {current}"))
}

pub struct CursorGuard {
    previous: Option<i64>,
    active: bool,
}

impl CursorGuard {
    /// Keeps the cursor out of the frame. Silently a no-op outside Hyprland
    /// or when hardware cursors are already on.
    pub fn hide() -> CursorGuard {
        if !available() {
            return CursorGuard { previous: None, active: false };
        }
        let previous = get_option_int("cursor:no_hardware_cursors").ok().flatten();
        if previous == Some(0) {
            return CursorGuard { previous, active: false };
        }
        let ok = keyword("cursor:no_hardware_cursors", "false").is_ok();
        CursorGuard { previous, active: ok }
    }
    pub fn noop() -> CursorGuard {
        CursorGuard { previous: None, active: false }
    }
}

impl Drop for CursorGuard {
    fn drop(&mut self) {
        if self.active {
            let v = match self.previous {
                Some(0) | None => "false",
                Some(1) => "true",
                Some(2) => "2",
                Some(_) => "false",
            };
            let _ = keyword("cursor:no_hardware_cursors", v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_config_expr_nests_on_the_colon() {
        assert_eq!(lua_config_expr("cursor:no_hardware_cursors", "2"), "hl.config({ cursor = { no_hardware_cursors = 2 } })");
        assert_eq!(lua_config_expr("cursor:no_hardware_cursors", "false"), "hl.config({ cursor = { no_hardware_cursors = false } })");
        assert_eq!(lua_config_expr("general:border_size", "3"), "hl.config({ general = { border_size = 3 } })");
        assert_eq!(lua_config_expr("misc:font_family", "Sans"), "hl.config({ misc = { font_family = \"Sans\" } })");
        assert_eq!(lua_config_expr("flat", "1"), "hl.config({ flat = 1 })");
    }

    #[test]
    fn only_ok_counts_as_success() {
        assert!(reply_ok("ok"));
        assert!(reply_ok("ok\n"));
        // The two replies that used to be mistaken for success.
        assert!(!reply_ok("keyword can't work with non-legacy parsers. Use eval."));
        assert!(!reply_ok("error: unknown config key 'nope.a'"));
    }
    const CLIENTS: &str = r#"[
      {"address":"0x1","mapped":true,"hidden":false,"at":[10,10],"size":[800,600],"workspace":{"id":1,"name":"1"},"floating":false,"monitor":0,"class":"foot","title":"t","pid":1,"focusHistoryID":1},
      {"address":"0x2","mapped":true,"hidden":false,"at":[100,100],"size":[200,200],"workspace":{"id":1,"name":"1"},"floating":true,"monitor":0,"class":"x","title":"y","pid":2,"focusHistoryID":0},
      {"address":"0x3","mapped":true,"hidden":false,"at":[0,0],"size":[50,50],"workspace":{"id":2,"name":"2"},"floating":false,"monitor":0,"class":"z","title":"","pid":3,"focusHistoryID":2}
    ]"#;
    const MONITORS: &str = r#"[{"id":0,"name":"eDP-1","width":2560,"height":1600,"x":0,"y":0,"scale":2.0,"transform":0,"focused":true,"activeWorkspace":{"id":1,"name":"1"}}]"#;

    #[test]
    fn parses_and_snaps() {
        let c: Vec<Client> = serde_json::from_str(CLIENTS).unwrap();
        let m: Vec<Monitor> = serde_json::from_str(MONITORS).unwrap();
        assert_eq!(m[0].rect(), Rect::new(0, 0, 1280, 800));
        let rects = snap_rects(&c, &m);
        assert_eq!(rects.len(), 2, "workspace 2 window excluded");
        assert_eq!(rects[0], Rect::new(10, 10, 800, 600));
        let w = window_at(&c, &m, 150, 150).unwrap();
        assert_eq!(w.address, "0x2", "floating window wins");
    }

    #[test]
    fn usable_subtracts_the_bar() {
        let m: Vec<Monitor> = serde_json::from_str(MONITORS).unwrap();
        assert_eq!(m[0].usable(), m[0].rect(), "no reserved field: whole monitor");
        let json = r#"[{"id":0,"name":"DP-1","width":2560,"height":1440,"x":0,"y":0,"scale":1,"reserved":[0,26,0,0]}]"#;
        let m: Vec<Monitor> = serde_json::from_str(json).unwrap();
        assert_eq!(m[0].usable(), Rect::new(0, 26, 2560, 1414));
    }
}
