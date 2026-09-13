//! The capture-history gallery: a grid of thumbnails over
//! `blitzer_core::history`.
//!
//! Reachable from `blitzer-editor --gallery`, from the editor's header bar and
//! from `blitzer-editor` with no file argument. Opening a capture goes through
//! [`crate::open_editor_window`], the same entry point the command line uses.
//!
//! # Threading
//!
//! `glib 0.20` removed `MainContext::channel`, so the worker side is
//! `gio::spawn_blocking` awaited from `glib::spawn_future_local`: the future
//! runs on the main context, the closure on GIO's thread pool, and the value
//! comes back as the future's output with no channel to wire up. Anything sent
//! back must be `Send`, which rules out `gdk::Texture` (GObject wrappers are
//! `!Send`), so the worker reads the SQLite rows *and* the thumbnail files and
//! hands back plain bytes; the texture is decoded from those bytes on the main
//! thread, where it costs a memcpy and a PNG decode of a ~200 px image.

pub mod model;

use crate::window::add_css;
use adw::prelude::*;
use blitzer_core::history::{Entry, HistoryDb};
use blitzer_core::theme::Palette;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use model::{is_video, Filter};
use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// Rows fetched per load. The history can be much longer; the gallery is a
/// recency view, and search narrows it.
const LIMIT: u32 = 200;
/// Tile width, and the height of its thumbnail area.
const TILE_W: i32 = 200;
const TILE_ART_H: i32 = 132;
/// Keystroke-to-query delay, so typing does not hit SQLite per character.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// Widget name used to find an already-open gallery on this application.
const WINDOW_NAME: &str = "blitzer-gallery";
const SELECTED: &str = "blitzer-tile-selected";

/// A history row plus the undecoded bytes of its thumbnail: what crosses back
/// from the worker thread.
struct Row {
    entry: Entry,
    thumb: Option<Vec<u8>>,
}

/// A history row plus its decoded thumbnail: what the grid is built from.
struct Item {
    entry: Entry,
    texture: Option<gdk::Texture>,
}

struct Gallery {
    app: adw::Application,
    window: adw::ApplicationWindow,
    title: adw::WindowTitle,
    search: gtk::SearchEntry,
    filter: gtk::DropDown,
    flow: gtk::FlowBox,
    stack: gtk::Stack,
    status: adw::StatusPage,
    toasts: adw::ToastOverlay,
    /// Everything the last load returned, before the kind filter.
    items: RefCell<Vec<Item>>,
    /// Live tiles, so the selection ring can be moved without a rebuild.
    tiles: RefCell<Vec<(i64, gtk::Widget)>>,
    selected: Cell<Option<i64>>,
    /// The query the last load used (not necessarily what is in the entry).
    query: RefCell<String>,
    /// Pending debounce timeout, cancelled when another keystroke arrives.
    debounce: RefCell<Option<glib::SourceId>>,
    /// Bumped per load; a result from an older generation is dropped.
    generation: Cell<u64>,
}

/// Presents the gallery for this application, reusing the window if one is
/// already open.
pub fn present(app: &adw::Application) {
    if let Some(existing) = app.windows().into_iter().find(|w| w.widget_name() == WINDOW_NAME) {
        existing.present();
        return;
    }
    build(app);
}

fn build(app: &adw::Application) {
    apply_theme(&Palette::load());

    let window = adw::ApplicationWindow::new(app);
    window.set_widget_name(WINDOW_NAME);
    window.set_title(Some("Captures"));
    window.set_default_size(1000, 700);

    let header = adw::HeaderBar::new();
    let title = adw::WindowTitle::new("Captures", "");
    header.set_title_widget(Some(&title));

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search title, app, tag, text"));
    search.set_width_chars(26);
    search.set_tooltip_text(Some("Search title, app class, tags and extracted text (Ctrl+F)"));
    header.pack_start(&search);

    let filter = gtk::DropDown::from_strings(&Filter::labels());
    filter.set_tooltip_text(Some("Show images, videos or both"));
    header.pack_end(&filter);

    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_column_spacing(12);
    flow.set_row_spacing(12);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(12);
    flow.set_valign(gtk::Align::Start);
    flow.set_margin_top(12);
    flow.set_margin_bottom(12);
    flow.set_margin_start(12);
    flow.set_margin_end(12);

    let scroller = gtk::ScrolledWindow::new();
    scroller.add_css_class("blitzer-gallery");
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_child(Some(&flow));

    let spinner = gtk::Spinner::new();
    spinner.set_size_request(32, 32);
    spinner.set_halign(gtk::Align::Center);
    spinner.set_valign(gtk::Align::Center);
    spinner.start();

    let status = adw::StatusPage::new();
    status.set_icon_name(Some("camera-photo-symbolic"));
    status.set_title("No captures yet");

    let stack = gtk::Stack::new();
    stack.add_named(&spinner, Some("loading"));
    stack.add_named(&scroller, Some("grid"));
    stack.add_named(&status, Some("status"));
    stack.set_visible_child_name("loading");

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&stack));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&toasts));
    window.set_content(Some(&toolbar));

    let gallery = Rc::new(Gallery {
        app: app.clone(),
        window: window.clone(),
        title,
        search,
        filter,
        flow,
        stack,
        status,
        toasts,
        items: RefCell::new(Vec::new()),
        tiles: RefCell::new(Vec::new()),
        selected: Cell::new(None),
        query: RefCell::new(String::new()),
        debounce: RefCell::new(None),
        generation: Cell::new(0),
    });

    install_actions(&gallery);
    connect_header(&gallery);
    connect_keys(&gallery);

    // Every closure above holds a *weak* reference, so one strong reference
    // has to outlive `build`. It lives here, tied to the window, and is
    // dropped when the window closes — which also breaks the reference cycle
    // (window → closure → Gallery → window).
    let keep: RefCell<Option<Rc<Gallery>>> = RefCell::new(Some(gallery.clone()));
    window.connect_close_request(move |_| {
        if let Some(g) = keep.borrow_mut().take() {
            if let Some(id) = g.debounce.borrow_mut().take() {
                id.remove();
            }
        }
        glib::Propagation::Proceed
    });

    gallery.reload();
    window.present();
}

// ----- loading -----------------------------------------------------------

/// Worker body: open the database, fetch the rows, read the thumbnails.
///
/// Runs on GIO's blocking pool, so it may only touch `Send` data and must not
/// return a GObject. Errors come back as strings for the status page.
fn load(query: String) -> Result<Vec<Row>, String> {
    let db = HistoryDb::open_default().map_err(|e| format!("{e}"))?;
    let q = query.trim();
    let entries = if q.is_empty() { db.list(LIMIT) } else { db.search(q, LIMIT) }.map_err(|e| format!("{e}"))?;
    Ok(entries
        .into_iter()
        .map(|entry| {
            let thumb = entry.thumb_path.as_deref().filter(|p| p.is_file()).and_then(|p| std::fs::read(p).ok());
            Row { entry, thumb }
        })
        .collect())
}

impl Gallery {
    fn reload(self: &Rc<Self>) {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        if self.items.borrow().is_empty() {
            self.stack.set_visible_child_name("loading");
        }
        let query = self.query.borrow().clone();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let result = match gio::spawn_blocking(move || load(query)).await {
                Ok(r) => r,
                Err(_) => Err("loading the capture history panicked".to_string()),
            };
            this.apply(generation, result);
        });
    }

    fn apply(self: &Rc<Self>, generation: u64, result: Result<Vec<Row>, String>) {
        if generation != self.generation.get() {
            return; // a newer load is already on its way
        }
        match result {
            Ok(rows) => {
                let items = rows.into_iter().map(|r| Item { texture: r.thumb.and_then(|bytes| gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()), entry: r.entry }).collect();
                *self.items.borrow_mut() = items;
                self.rebuild();
            }
            Err(e) => {
                self.items.borrow_mut().clear();
                self.clear_tiles();
                self.show_status("dialog-warning-symbolic", "Cannot read the capture history", &e);
            }
        }
    }

    fn clear_tiles(&self) {
        while let Some(child) = self.flow.first_child() {
            self.flow.remove(&child);
        }
        self.tiles.borrow_mut().clear();
    }

    /// Re-tiles from `items` for the current kind filter. Cheap: no database
    /// and no decoding, so the filter dropdown can call it directly.
    fn rebuild(self: &Rc<Self>) {
        self.clear_tiles();
        let filter = Filter::from_index(self.filter.selected());
        let now = model::now_unix();
        let items = self.items.borrow();
        let mut count = 0;
        for item in items.iter().filter(|i| filter.accepts(&i.entry.kind)) {
            let tile = self.build_tile(item, now);
            self.flow.insert(&tile, -1);
            self.tiles.borrow_mut().push((item.entry.id, tile));
            count += 1;
        }
        drop(items);
        self.update_subtitle(count);
        if count == 0 {
            let query = self.query.borrow().clone();
            if query.trim().is_empty() {
                self.show_status("camera-photo-symbolic", "No captures yet", "Press PRINT to take a screenshot — it shows up here.");
            } else {
                self.show_status("system-search-symbolic", &format!("No matches for “{}”", query.trim()), "Search covers the window title, the app class, tags and extracted text.");
            }
            return;
        }
        // Selection may have been removed or filtered out.
        let still_there = self.selected.get().map(|id| self.tiles.borrow().iter().any(|(tid, _)| *tid == id)).unwrap_or(false);
        self.set_selected(if still_there { self.selected.get() } else { None });
        self.stack.set_visible_child_name("grid");
    }

    /// Header subtitle: how many tiles are on screen and how old the newest
    /// capture in the loaded set is.
    fn update_subtitle(&self, shown: usize) {
        let newest = self.items.borrow().iter().map(|i| i.entry.created_at).max();
        let subtitle = match (shown, newest) {
            (0, _) => String::new(),
            (n, Some(ts)) => format!("{n} shown · newest {}", model::humanise(ts)),
            (n, None) => format!("{n} shown"),
        };
        self.title.set_subtitle(&subtitle);
    }

    fn show_status(&self, icon: &str, title: &str, description: &str) {
        self.title.set_subtitle("");
        self.status.set_icon_name(Some(icon));
        self.status.set_title(title);
        self.status.set_description(Some(description));
        self.stack.set_visible_child_name("status");
    }

    fn toast(&self, msg: &str) {
        let t = adw::Toast::new(msg);
        t.set_timeout(3);
        self.toasts.add_toast(t);
    }

    // ----- tiles ---------------------------------------------------------

    fn build_tile(self: &Rc<Self>, item: &Item, now: i64) -> gtk::Widget {
        let e = &item.entry;
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 4);
        tile.add_css_class("blitzer-tile");
        tile.set_size_request(TILE_W, -1);
        if !e.exists {
            tile.add_css_class("blitzer-tile-missing");
        }

        let art: gtk::Widget = match &item.texture {
            Some(texture) => {
                let picture = gtk::Picture::for_paintable(texture);
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_can_shrink(true);
                picture.upcast()
            }
            None => {
                let icon = if !e.exists {
                    "image-missing-symbolic"
                } else if is_video(&e.kind) {
                    "video-x-generic-symbolic"
                } else {
                    "image-x-generic-symbolic"
                };
                let image = gtk::Image::from_icon_name(icon);
                image.set_pixel_size(48);
                image.upcast()
            }
        };
        art.add_css_class("blitzer-tile-art");
        art.set_size_request(TILE_W, TILE_ART_H);
        art.set_overflow(gtk::Overflow::Hidden);
        tile.append(&art);

        let name = gtk::Label::new(Some(&model::tile_name(e)));
        name.add_css_class("blitzer-tile-name");
        name.set_xalign(0.0);
        name.set_single_line_mode(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_max_width_chars(20);
        name.set_tooltip_text(Some(&e.path.to_string_lossy()));
        tile.append(&name);

        let meta = gtk::Label::new(Some(&model::meta_label(e, now)));
        meta.add_css_class("blitzer-tile-meta");
        meta.set_xalign(0.0);
        meta.set_single_line_mode(true);
        meta.set_ellipsize(gtk::pango::EllipsizeMode::End);
        meta.set_max_width_chars(20);
        tile.append(&meta);

        if !e.tags.is_empty() {
            let chips = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            for tag in e.tags.iter().take(4) {
                let chip = gtk::Label::new(Some(tag));
                chip.add_css_class("blitzer-tag");
                chip.set_ellipsize(gtk::pango::EllipsizeMode::End);
                chip.set_max_width_chars(10);
                chips.append(&chip);
            }
            tile.append(&chips);
        }

        let id = e.id;
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |_, n_press, _, _| {
            let Some(g) = weak.upgrade() else { return };
            g.set_selected(Some(id));
            if n_press >= 2 {
                g.open(id);
            }
        });
        tile.add_controller(click);

        let secondary = gtk::GestureClick::new();
        secondary.set_button(gdk::BUTTON_SECONDARY);
        let weak = Rc::downgrade(self);
        // Weak, or the controller on the tile would keep the tile alive.
        let tile_weak = tile.downgrade();
        secondary.connect_pressed(move |_, _, x, y| {
            let Some(g) = weak.upgrade() else { return };
            let Some(tile) = tile_weak.upgrade() else { return };
            g.set_selected(Some(id));
            g.popup_menu(tile.upcast_ref(), x, y);
        });
        tile.add_controller(secondary);

        tile.upcast()
    }

    fn set_selected(&self, id: Option<i64>) {
        self.selected.set(id);
        for (tile_id, widget) in self.tiles.borrow().iter() {
            if Some(*tile_id) == id {
                widget.add_css_class(SELECTED);
            } else {
                widget.remove_css_class(SELECTED);
            }
        }
    }

    fn entry(&self, id: i64) -> Option<Entry> {
        self.items.borrow().iter().find(|i| i.entry.id == id).map(|i| i.entry.clone())
    }

    fn selected_entry(&self) -> Option<Entry> {
        self.selected.get().and_then(|id| self.entry(id))
    }

    fn popup_menu(self: &Rc<Self>, tile: &gtk::Widget, x: f64, y: f64) {
        let menu = gtk::PopoverMenu::from_model(Some(&menu_model()));
        menu.set_parent(tile);
        menu.set_has_arrow(false);
        menu.set_halign(gtk::Align::Start);
        menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        menu.connect_closed(|menu| {
            let menu = menu.clone();
            // Unparenting from inside `closed` upsets GTK; do it next idle.
            glib::idle_add_local_once(move || menu.unparent());
        });
        menu.popup();
    }

    // ----- operations ----------------------------------------------------

    /// Runs a blocking side effect off the main thread, then toasts and
    /// optionally reloads. `Ok(())` with an empty message toasts nothing.
    fn run_task<F>(self: &Rc<Self>, ok_msg: String, reload: bool, task: F)
    where
        F: FnOnce() -> Result<(), String> + Send + 'static,
    {
        let this = self.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(task).await {
                Ok(Ok(())) => {
                    if !ok_msg.is_empty() {
                        this.toast(&ok_msg);
                    }
                    if reload {
                        this.reload();
                    }
                }
                Ok(Err(e)) => this.toast(&e),
                Err(_) => this.toast("That operation panicked; nothing was changed"),
            }
        });
    }

    fn open(self: &Rc<Self>, id: i64) {
        if let Some(e) = self.entry(id) {
            self.open_entry(&e);
        }
    }

    fn open_entry(self: &Rc<Self>, e: &Entry) {
        if !e.path.exists() {
            self.toast(&format!("{} is no longer on disk", model::tile_name(e)));
            return;
        }
        // The editor cannot edit video; hand recordings to the system player.
        if is_video(&e.kind) {
            self.open_external(e);
            return;
        }
        if let Err(err) = crate::open_editor_window(&self.app, &editor_target(e), false) {
            self.toast(&format!("Cannot open {}: {err:#}", model::tile_name(e)));
        }
    }

    fn open_external(&self, e: &Entry) {
        if blitzer_core::tools::which("xdg-open").is_none() {
            self.toast("xdg-open is not installed");
            return;
        }
        match spawn_detached(Path::new("xdg-open"), &[e.path.as_os_str()]) {
            Ok(()) => self.toast("Opened in the system viewer"),
            Err(err) => self.toast(&format!("xdg-open failed: {err}")),
        }
    }

    fn pin(&self, e: &Entry) {
        let Some(bin) = blitzer_core::tools::sibling_binary("blitzer-pin") else {
            self.toast("blitzer-pin was not found next to blitzer-editor");
            return;
        };
        match spawn_detached(&bin, &[e.path.as_os_str()]) {
            Ok(()) => self.toast("Pinned to screen"),
            Err(err) => self.toast(&format!("blitzer-pin failed: {err}")),
        }
    }

    fn ask_tag(self: &Rc<Self>, e: &Entry) {
        let dialog = adw::MessageDialog::new(Some(&self.window), Some("Add tag"), Some(&format!("Tag “{}”", model::tile_name(e))));
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("tag"));
        entry.set_activates_default(true);
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "Cancel"), ("add", "Add")]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        let this = self.clone();
        let id = e.id;
        dialog.connect_response(None, move |_, response| {
            if response != "add" {
                return;
            }
            let tag = entry.text().trim().to_string();
            if tag.is_empty() {
                return;
            }
            let msg = format!("Tagged “{tag}”");
            this.run_task(msg, true, move || HistoryDb::open_default().and_then(|db| db.tag(id, &tag)).map_err(|e| format!("Tagging failed: {e}")));
        });
        dialog.present();
    }

    fn confirm_delete(self: &Rc<Self>, e: &Entry) {
        let dialog =
            adw::MessageDialog::new(Some(&self.window), Some("Delete this file?"), Some(&format!("{} is deleted from disk along with its .blitz sidecar. This cannot be undone.", e.path.display())));
        dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let this = self.clone();
        let id = e.id;
        dialog.connect_response(None, move |_, response| {
            if response != "delete" {
                return;
            }
            this.run_task("Deleted".to_string(), true, move || HistoryDb::open_default().and_then(|db| db.remove(id, true)).map(|_| ()).map_err(|e| format!("Delete failed: {e}")));
        });
        dialog.present();
    }

    fn remove_from_history(self: &Rc<Self>, e: &Entry) {
        let id = e.id;
        self.run_task("Removed from history".to_string(), true, move || HistoryDb::open_default().and_then(|db| db.remove(id, false)).map(|_| ()).map_err(|e| format!("Remove failed: {e}")));
    }

    fn copy_image(self: &Rc<Self>, e: &Entry) {
        if !e.path.exists() {
            self.toast("That file is no longer on disk");
            return;
        }
        let path = e.path.clone();
        self.run_task("Copied to clipboard".to_string(), false, move || {
            let mime = blitzer_core::clipboard::mime_for(&path);
            blitzer_core::clipboard::copy_file(&path, mime).map_err(|e| format!("Copy failed: {e}"))
        });
    }

    fn copy_path(self: &Rc<Self>, e: &Entry) {
        let path = e.path.to_string_lossy().into_owned();
        self.run_task("Path copied".to_string(), false, move || blitzer_core::clipboard::copy_text(&path).map_err(|e| format!("Copy failed: {e}")));
    }

    /// True while the text cursor is in the search entry, so that Enter and
    /// Delete belong to the entry rather than to the selected tile.
    fn editing_search(&self) -> bool {
        gtk::prelude::GtkWindowExt::focus(&self.window).map(|f: gtk::Widget| f.is::<gtk::SearchEntry>() || f.ancestor(gtk::SearchEntry::static_type()).is_some()).unwrap_or(false)
    }
}

/// The `.blitz` sidecar when there is one, else the image itself.
fn editor_target(e: &Entry) -> PathBuf {
    if let Some(blitz) = e.blitz_path.as_ref().filter(|p| p.is_file()) {
        return blitz.clone();
    }
    let sidecar = blitzer_core::paths::blitz_sidecar(&e.path);
    if sidecar.is_file() {
        sidecar
    } else {
        e.path.clone()
    }
}

/// Starts a viewer and forgets about it: no pipes, no wait, no zombie reaping
/// beyond what the process exit does.
fn spawn_detached(bin: &Path, args: &[&OsStr]) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    Command::new(bin).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
}

// ----- menu and wiring ---------------------------------------------------

fn menu_model() -> gio::Menu {
    let open = gio::Menu::new();
    open.append(Some("Open"), Some("gallery.open"));
    open.append(Some("Open in external viewer"), Some("gallery.external"));
    let copy = gio::Menu::new();
    copy.append(Some("Copy image to clipboard"), Some("gallery.copy-image"));
    copy.append(Some("Copy path"), Some("gallery.copy-path"));
    copy.append(Some("Pin to screen"), Some("gallery.pin"));
    copy.append(Some("Add tag…"), Some("gallery.tag"));
    let danger = gio::Menu::new();
    danger.append(Some("Remove from history"), Some("gallery.remove"));
    danger.append(Some("Delete file…"), Some("gallery.delete"));
    let menu = gio::Menu::new();
    menu.append_section(None, &open);
    menu.append_section(None, &copy);
    menu.append_section(None, &danger);
    menu
}

type ActionFn = fn(&Rc<Gallery>, &Entry);

/// Context-menu actions, installed once on the window under the `gallery`
/// prefix. They all act on the selected tile — a right click selects before it
/// pops the menu up.
fn install_actions(gallery: &Rc<Gallery>) {
    let actions: [(&str, ActionFn); 8] = [
        ("open", |g, e| g.open_entry(e)),
        ("external", |g, e| g.open_external(e)),
        ("copy-image", |g, e| g.copy_image(e)),
        ("copy-path", |g, e| g.copy_path(e)),
        ("pin", |g, e| g.pin(e)),
        ("tag", |g, e| g.ask_tag(e)),
        ("remove", |g, e| g.remove_from_history(e)),
        ("delete", |g, e| g.confirm_delete(e)),
    ];
    let group = gio::SimpleActionGroup::new();
    for (name, f) in actions {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(gallery);
        action.connect_activate(move |_, _| {
            let Some(g) = weak.upgrade() else { return };
            if let Some(e) = g.selected_entry() {
                f(&g, &e);
            }
        });
        group.add_action(&action);
    }
    gallery.window.insert_action_group("gallery", Some(&group));
}

fn connect_header(gallery: &Rc<Gallery>) {
    let weak = Rc::downgrade(gallery);
    gallery.search.connect_search_changed(move |entry| {
        let Some(g) = weak.upgrade() else { return };
        if let Some(id) = g.debounce.borrow_mut().take() {
            id.remove();
        }
        if entry.text().trim() == g.query.borrow().trim() {
            return;
        }
        let weak = Rc::downgrade(&g);
        let id = glib::timeout_add_local_once(DEBOUNCE, move || {
            let Some(g) = weak.upgrade() else { return };
            // Drop our own source id: it has fired and must not be removed.
            g.debounce.borrow_mut().take();
            *g.query.borrow_mut() = g.search.text().to_string();
            g.reload();
        });
        *g.debounce.borrow_mut() = Some(id);
    });

    let weak = Rc::downgrade(gallery);
    gallery.filter.connect_selected_notify(move |_| {
        if let Some(g) = weak.upgrade() {
            g.rebuild();
        }
    });
}

fn connect_keys(gallery: &Rc<Gallery>) {
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Bubble);
    let weak = Rc::downgrade(gallery);
    key.connect_key_pressed(move |_, key, _code, mods| {
        let Some(g) = weak.upgrade() else { return glib::Propagation::Proceed };
        if mods.contains(gdk::ModifierType::CONTROL_MASK) {
            return match key.to_lower() {
                gdk::Key::f => {
                    g.search.grab_focus();
                    glib::Propagation::Stop
                }
                gdk::Key::r => {
                    g.reload();
                    glib::Propagation::Stop
                }
                gdk::Key::w => {
                    g.window.close();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            };
        }
        if g.editing_search() {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::Escape => {
                g.window.close();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if let Some(e) = g.selected_entry() {
                    g.open_entry(&e);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Delete => {
                if let Some(e) = g.selected_entry() {
                    g.remove_from_history(&e);
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    gallery.window.add_controller(key);
}

// ----- theme -------------------------------------------------------------

thread_local! {
    /// CSS providers are per display, not per window: adding the gallery's
    /// stylesheet again on every reopen would just pile up identical rules.
    static THEMED: Cell<bool> = const { Cell::new(false) };
}

/// Same treatment as the editor window: Omarchy's palette as GTK colours, the
/// matching libadwaita colour scheme, and the tile styling on top.
fn apply_theme(palette: &Palette) {
    if THEMED.with(|t| t.replace(true)) {
        return;
    }
    adw::StyleManager::default().set_color_scheme(if palette.is_light { adw::ColorScheme::ForceLight } else { adw::ColorScheme::ForceDark });
    let mut css = palette.to_gtk_css();
    css.push_str(
        "
.blitzer-gallery { background-color: @blitzer_bg; }
.blitzer-gallery > viewport { background-color: @blitzer_bg; }
.blitzer-tile { padding: 6px; border-radius: 10px; background-color: alpha(@blitzer_fg, 0.06); }
.blitzer-tile:hover { background-color: alpha(@blitzer_fg, 0.12); }
.blitzer-tile-selected { box-shadow: inset 0 0 0 2px @blitzer_accent; background-color: alpha(@blitzer_accent, 0.18); }
.blitzer-tile-missing { opacity: 0.5; }
.blitzer-tile-art { border-radius: 6px; background-color: alpha(@blitzer_fg, 0.08); }
.blitzer-tile-name { font-weight: bold; }
.blitzer-tile-meta { font-size: 0.85em; opacity: 0.7; }
.blitzer-tag { font-size: 0.75em; padding: 1px 6px; border-radius: 6px; background-color: alpha(@blitzer_accent, 0.30); }
",
    );
    add_css(&css);
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitzer_core::history::NewEntry;

    /// [`load`] is the whole display-free half of the gallery: it opens the
    /// default database, applies the query and must never panic. Pointing the
    /// XDG directories at a scratch dir is enough to exercise it without GTK.
    #[test]
    fn load_lists_and_searches_the_history() {
        let dir = std::env::temp_dir().join(format!("blitzer-gallery-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        std::env::set_var("XDG_DATA_HOME", dir.join("data"));
        std::env::set_var("XDG_CACHE_HOME", dir.join("cache"));

        let db = HistoryDb::open_default().expect("open the scratch history database");
        let shot = dir.join("shot.png");
        std::fs::write(&shot, b"stand-in for a png").expect("write the capture");
        let image = NewEntry { path: shot.clone(), kind: "image".to_string(), width: 96, height: 96, title: Some("Terminal".to_string()), app_class: Some("foot".to_string()), ..Default::default() };
        let video = NewEntry { path: dir.join("clip.mp4"), kind: "video".to_string(), width: 1920, height: 1080, duration_ms: 95_000, ..Default::default() };
        db.add(&image, false, 64).expect("add the image");
        db.add(&video, false, 64).expect("add the video");
        drop(db);

        let rows = load(String::new()).expect("an empty query lists the history");
        assert_eq!(rows.len(), 2);
        let image = rows.iter().find(|r| r.entry.kind == "image").expect("the image row");
        assert!(image.entry.exists, "the file is on disk");
        assert!(image.thumb.is_none(), "no thumbnail was written, so there are no bytes to decode");
        let video = rows.iter().find(|r| r.entry.kind == "video").expect("the video row");
        assert!(!video.entry.exists, "clip.mp4 was never created");

        let hits = load("terminal".to_string()).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.title.as_deref(), Some("Terminal"));
        assert!(load("nothingmatchesthis".to_string()).expect("search").is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
