//! blitzer-editor: GTK4/libadwaita annotation editor over `blitzer-annotate`.
//!
//! ```text
//! blitzer-editor [FILE.png | FILE.blitz] [--export OUT.png] [--compat]
//! blitzer-editor --gallery
//! ```
//!
//! With no file the capture-history gallery opens instead of a document.

mod canvas;
mod gallery;
mod state;
mod window;

use anyhow::{bail, Context, Result};
use clap::Parser;
use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const APP_ID: &str = "org.omarchy.Blitzer.Editor";

#[derive(Parser, Debug)]
#[command(name = "blitzer-editor", version, about = "Annotate a screenshot; layers are saved to a .blitz sidecar")]
struct Args {
    /// PNG to annotate, or a .blitz project. Omit it to browse the capture history.
    file: Option<PathBuf>,
    /// Render the flattened PNG to this path and exit without opening a window.
    #[arg(long, value_name = "OUT.png", requires = "file")]
    export: Option<PathBuf>,
    /// Omarchy compatibility: Enter exports over the original (keeping
    /// `<stem>.source.png`), copies and closes.
    #[arg(long)]
    compat: bool,
    /// Browse the capture history instead of opening a document.
    #[arg(long, conflicts_with_all = ["file", "export"])]
    gallery: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();

    // Headless export: no GTK, no window, unchanged behaviour.
    if let (Some(out), Some(file)) = (&args.export, &args.file) {
        let opened = state::open_document(file)?;
        blitzer_annotate::render_to_png(&opened.doc, &opened.blitz_path, out).with_context(|| format!("cannot export {}", out.display()))?;
        println!("{}", out.display());
        return Ok(());
    }

    // No file (with or without `--gallery`, which clap keeps exclusive with it)
    // means the gallery.
    let document = args.file;
    if let Some(file) = &document {
        // Cheap pre-flight so a typo still fails on the command line rather
        // than inside a dialog. Everything else is reported from `activate`.
        if !file.exists() {
            bail!("{} does not exist", file.display());
        }
    }

    let compat = args.compat;
    let failure: Rc<RefCell<Option<anyhow::Error>>> = Rc::new(RefCell::new(None));
    let app = adw::Application::builder().application_id(APP_ID).flags(gtk::gio::ApplicationFlags::NON_UNIQUE).build();
    let slot = failure.clone();
    app.connect_activate(move |app| match &document {
        Some(file) => {
            if let Err(e) = open_editor_window(app, file, compat) {
                *slot.borrow_mut() = Some(e);
                app.quit();
            }
        }
        None => gallery::present(app),
    });
    // Arguments were parsed by clap; keep GTK from re-parsing them.
    let code = app.run_with_args::<String>(&[]);
    if let Some(e) = failure.borrow_mut().take() {
        return Err(e);
    }
    if code.value() != 0 {
        std::process::exit(code.value());
    }
    Ok(())
}

/// Opens `path` (a PNG or a `.blitz` project) in a new editor window.
///
/// The single document-opening path: the command line and the gallery both go
/// through here, so the sidecar resolution, the config and palette load and the
/// "source changed" toast behave identically either way.
pub fn open_editor_window(app: &adw::Application, path: &Path, compat: bool) -> Result<()> {
    let opened = state::open_document(path)?;
    let source_changed = opened.source_matches == Some(false);
    let config = blitzer_core::config::Config::load_default().unwrap_or_default();
    let palette = blitzer_core::theme::Palette::load();
    let state = state::EditorState::new(opened, config, palette, compat)?;
    window::build(app, state, source_changed);
    Ok(())
}
