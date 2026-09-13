//! blitzer-core: everything that is neither UI nor process lifetime.
//!
//! The library is toolkit-free on purpose: it is used by the CLI, the daemon,
//! the overlay and the editor alike, and it must be testable without a
//! compositor.

pub mod capture;
pub mod clipboard;
pub mod compat;
pub mod config;
pub mod error;
pub mod geometry;
pub mod history;
pub mod hypr;
pub mod notify;
pub mod paths;
pub mod record;
pub mod share;
pub mod theme;
pub mod tools;
pub mod trim;

#[cfg(feature = "ocr")]
pub mod ocr;
#[cfg(feature = "redact")]
pub mod redact;
#[cfg(feature = "scroll")]
pub mod scroll;

pub use error::{Error, Result};
pub use geometry::Rect;

/// Post-capture notification text. Dry, minimal, no mascots.
pub const NOTIFY_CAPTURED: &str = "Geblitzt.";
/// D-Bus well-known name of the daemon.
pub const DBUS_NAME: &str = "org.omarchy.Blitzer";
/// D-Bus object path of the daemon.
pub const DBUS_PATH: &str = "/org/omarchy/Blitzer";
