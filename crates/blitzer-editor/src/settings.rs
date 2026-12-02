//! The settings window (`Ctrl+,`): where screenshots are kept, and what
//! happens to each one. It writes `config.toml`, which the capture key
//! bindings read, so a change holds from the next screenshot on.

use crate::window::Ui;
use adw::prelude::*;
use blitzer_core::config::{Config, PostAction};
use blitzer_core::paths;
use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

pub fn show(ui: &Rc<Ui>) {
    let window = adw::PreferencesWindow::new();
    window.set_transient_for(Some(&ui.window));
    window.set_modal(true);
    window.set_title(Some("Settings"));
    window.set_search_enabled(false);
    window.set_default_size(520, 480);
    let page = adw::PreferencesPage::new();
    page.add(&capture_group(ui, &window));
    page.add(&folder_group(ui, &window));
    window.add(&page);
    window.present();
}

fn failed(window: &adw::PreferencesWindow, e: impl std::fmt::Display) {
    window.add_toast(adw::Toast::new(&format!("Could not save the setting: {e}")));
}

// ----- after a screenshot --------------------------------------------------

fn capture_group(ui: &Rc<Ui>, window: &adw::PreferencesWindow) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("After a screenshot");
    group.set_description(Some("With saving and copying off, the screenshot only opens in the editor, and closing the editor without saving discards it."));
    let switches: [(PostAction, &str, &str); 3] = [
        (PostAction::Save, "Save automatically", "Keep every screenshot as a file"),
        (PostAction::Copy, "Copy automatically", "Put every screenshot on the clipboard"),
        (PostAction::Edit, "Open the editor", "Off, with only copying on: clipboard only"),
    ];
    let rows: Rc<Vec<(PostAction, adw::SwitchRow)>> = Rc::new(
        switches
            .into_iter()
            .map(|(action, title, subtitle)| {
                let row = adw::SwitchRow::new();
                row.set_title(title);
                row.set_subtitle(subtitle);
                group.add(&row);
                (action, row)
            })
            .collect(),
    );
    reflect(ui, &rows);
    for (action, row) in rows.iter() {
        let (action, weak, weak_rows, win) = (*action, Rc::downgrade(ui), Rc::downgrade(&rows), window.downgrade());
        row.connect_active_notify(move |row| {
            let (Some(ui), Some(rows), Some(win)) = (weak.upgrade(), weak_rows.upgrade(), win.upgrade()) else { return };
            if ui.syncing.get() {
                return;
            }
            let actions = PostAction::switched(&ui.state.borrow().config.capture.actions, action, row.is_active());
            match Config::set_capture_actions(&paths::config_file(), &actions) {
                Ok(()) => ui.state.borrow_mut().config.capture.actions = actions,
                Err(e) => failed(&win, e),
            }
            reflect(&ui, &rows);
        });
    }
    // The rows' handlers hold it weakly; the window keeps it alive.
    window.connect_destroy(move |_| {
        let _ = &rows;
    });
    group
}

/// Shows the switches as the config has them. The editor cannot be switched
/// off while nothing else would happen to a screenshot.
fn reflect(ui: &Ui, rows: &[(PostAction, adw::SwitchRow)]) {
    let actions = ui.state.borrow().config.capture.actions.clone();
    let kept = actions.contains(&PostAction::Save) || actions.contains(&PostAction::Copy);
    ui.syncing.set(true);
    for (action, row) in rows {
        row.set_active(actions.contains(action) || (*action == PostAction::Edit && !kept));
        row.set_sensitive(*action != PostAction::Edit || kept);
    }
    ui.syncing.set(false);
}

// ----- folder --------------------------------------------------------------

fn folder_group(ui: &Rc<Ui>, window: &adw::PreferencesWindow) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Saving");
    let row = adw::ActionRow::new();
    row.set_title("Screenshot folder");
    let reset = gtk::Button::from_icon_name("edit-undo-symbolic");
    reset.set_tooltip_text(Some("Back to the default folder"));
    reset.set_valign(gtk::Align::Center);
    reset.add_css_class("flat");
    let choose = gtk::Button::with_label("Choose…");
    choose.set_valign(gtk::Align::Center);
    row.add_suffix(&reset);
    row.add_suffix(&choose);
    group.add(&row);
    show_folder(ui, &row, &reset);

    let set = {
        let (weak, row, reset, win) = (Rc::downgrade(ui), row.downgrade(), reset.downgrade(), window.downgrade());
        Rc::new(move |dir: Option<PathBuf>| set_folder(&weak, &row, &reset, &win, dir))
    };
    let set_default = set.clone();
    reset.connect_clicked(move |_| set_default(None));
    let (weak, win) = (Rc::downgrade(ui), window.downgrade());
    choose.connect_clicked(move |_| {
        let (Some(ui), Some(win)) = (weak.upgrade(), win.upgrade()) else { return };
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Screenshot folder");
        let current = paths::screenshot_dir(ui.state.borrow().config.paths.screenshots.as_deref());
        if current.is_dir() {
            dialog.set_initial_folder(Some(&gio::File::for_path(&current)));
        }
        let set = set.clone();
        dialog.select_folder(Some(&win), gio::Cancellable::NONE, move |res| {
            // Cancelling is an error here, and nothing to report.
            if let Some(dir) = res.ok().and_then(|f| f.path()) {
                set(Some(dir));
            }
        });
    });
    group
}

fn set_folder(ui: &Weak<Ui>, row: &glib::WeakRef<adw::ActionRow>, reset: &glib::WeakRef<gtk::Button>, win: &glib::WeakRef<adw::PreferencesWindow>, dir: Option<PathBuf>) {
    let (Some(ui), Some(row), Some(reset), Some(win)) = (ui.upgrade(), row.upgrade(), reset.upgrade(), win.upgrade()) else { return };
    match Config::set_screenshot_dir(&paths::config_file(), dir.as_deref()) {
        Ok(()) => ui.state.borrow_mut().set_screenshot_dir(dir),
        Err(e) => failed(&win, e),
    }
    show_folder(&ui, &row, &reset);
}

fn show_folder(ui: &Ui, row: &adw::ActionRow, reset: &gtk::Button) {
    let configured = ui.state.borrow().config.paths.screenshots.clone();
    let dir = paths::collapse_tilde(&paths::screenshot_dir(configured.as_deref()));
    row.set_use_markup(false);
    row.set_subtitle(&if configured.is_some() { dir } else { format!("{dir} (default)") });
    reset.set_sensitive(configured.is_some());
}
