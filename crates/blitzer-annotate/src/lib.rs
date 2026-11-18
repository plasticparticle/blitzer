//! blitzer-annotate: the non-destructive layer model behind `.blitz` files
//! and a deterministic, toolkit-free renderer (tiny-skia).
//!
//! The editor is a *view* over [`Document`]; everything that changes pixels
//! lives here so it can be golden-tested without a display.

mod bubble;
pub mod effects;
pub mod model;
pub mod render;
pub mod text;

pub use model::*;
pub use render::{render, render_to_png, RenderError, RenderOptions};
pub use tiny_skia;

/// Current `.blitz` format version.
pub const BLITZ_VERSION: u32 = 1;
