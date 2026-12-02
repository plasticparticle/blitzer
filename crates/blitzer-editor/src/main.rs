//! blitzer-editor: GTK4/libadwaita annotation editor over `blitzer-annotate`.
//!
//! ```text
//! blitzer-editor <FILE.png | FILE.blitz> [--export OUT.png] [--compat] [--draft-target SHOT.png]
//! ```

mod canvas;
mod ocr_tool;
mod panel;
mod settings;
mod sizing;
mod state;
mod swatches;
mod templates;
mod window;

use anyhow::{Context, Result};
use clap::Parser;
use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

const APP_ID: &str = "org.omarchy.Blitzer.Editor";

#[derive(Parser, Debug)]
#[command(name = "blitzer-editor", version, about = "Annotate a screenshot; layers are saved to a .blitz sidecar")]
struct Args {
    /// PNG to annotate, or a .blitz project.
    file: PathBuf,
    /// Render the flattened PNG to this path and exit without opening a window.
    #[arg(long, value_name = "OUT.png")]
    export: Option<PathBuf>,
    /// Omarchy compatibility: Enter exports over the original (keeping
    /// `<stem>.source.png`), copies and closes.
    #[arg(long)]
    compat: bool,
    /// FILE is a temporary capture nobody has saved: delete it on close, and
    /// save to this path when asked to.
    #[arg(long, value_name = "SHOT.png")]
    draft_target: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let opened = state::open_document(&args.file)?;

    if let Some(out) = &args.export {
        blitzer_annotate::render_to_png(&opened.doc, &opened.blitz_path, out).with_context(|| format!("cannot export {}", out.display()))?;
        println!("{}", out.display());
        return Ok(());
    }

    let config = blitzer_core::config::Config::load_default().unwrap_or_default();
    let palette = blitzer_core::theme::Palette::load();
    let source_changed = opened.source_matches == Some(false);
    let mut state = state::EditorState::new(opened, config, palette, args.compat)?;
    state.draft = args.draft_target.map(state::Draft::new);

    gtk::gio::resources_register_include!("blitzer-editor.gresource").context("cannot register bundled icons")?;
    let app = adw::Application::builder().application_id(APP_ID).flags(gtk::gio::ApplicationFlags::NON_UNIQUE).build();
    let pending: Rc<RefCell<Option<state::EditorState>>> = Rc::new(RefCell::new(Some(state)));
    // Owns the window's UI state for the application's lifetime.
    let ui: Rc<RefCell<Option<Rc<window::Ui>>>> = Rc::new(RefCell::new(None));
    let holder = ui.clone();
    app.connect_activate(move |app| {
        if let Some(state) = pending.borrow_mut().take() {
            *holder.borrow_mut() = Some(window::build(app, state, source_changed));
        }
    });
    app.connect_shutdown(move |_| {
        if let Some(ui) = ui.borrow().as_ref() {
            let mut st = ui.state.borrow_mut();
            st.save_templates();
            st.drop_draft();
        }
    });
    // Arguments were parsed by clap; keep GTK from re-parsing them.
    let code = app.run_with_args::<String>(&[]);
    if code.value() != 0 {
        std::process::exit(code.value());
    }
    Ok(())
}
