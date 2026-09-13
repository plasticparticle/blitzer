//! Fire-and-forget announcements to the daemon. Never blocks a keybinding on
//! the daemon: a missing daemon is silently ignored.

use std::time::Duration;

fn connect() -> Option<zbus::blocking::Connection> {
    zbus::blocking::Connection::session().ok()
}

pub fn daemon_running() -> bool {
    let Some(conn) = connect() else { return false };
    let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(&conn) else { return false };
    let Ok(name) = zbus::names::BusName::try_from(blitzer_core::DBUS_NAME) else { return false };
    proxy.name_has_owner(name).unwrap_or(false)
}

fn call(interface: &str, method: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
    let Some(conn) = connect() else { return };
    if !daemon_running() {
        return;
    }
    let _ = conn.call_method(Some(blitzer_core::DBUS_NAME), blitzer_core::DBUS_PATH, Some(interface), method, body);
    std::thread::sleep(Duration::from_millis(5));
}

pub fn announce_capture(path: &str, result_json: &str) {
    call("org.omarchy.Blitzer.Capture", "Announce", &(path, result_json));
}

pub fn announce_record(state: &str, path: &str) {
    call("org.omarchy.Blitzer.Record", "Announce", &(state, path));
}
