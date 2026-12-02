//! Window construction: header bar (tools, undo/redo, panel toggle, menu),
//! the scrolled canvas with the tool settings sidebar, keyboard shortcuts,
//! dialogs and toasts.

use crate::canvas::{self, View};
use crate::state::{EditorState, Tool};
use adw::prelude::*;
use blitzer_annotate::Color;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

/// gresource prefix of the bundled icons (`resources/icons`, see build.rs).
const ICON_RESOURCE_PATH: &str = "/org/omarchy/Blitzer/Editor/icons";

/// Everything the closures need, shared by reference count.
pub struct Ui {
    pub state: Rc<RefCell<EditorState>>,
    pub window: adw::ApplicationWindow,
    pub title: adw::WindowTitle,
    pub toasts: adw::ToastOverlay,
    pub scroller: gtk::ScrolledWindow,
    pub area: gtk::DrawingArea,
    pub tool_buttons: Vec<(Tool, gtk::ToggleButton)>,
    /// Palette offered as swatches in the settings panel.
    pub swatch_colors: RefCell<Vec<Color>>,
    /// Paints the swatch buttons; reloaded when the palette changes.
    swatch_css: gtk::CssProvider,
    /// Settings sidebar content, rebuilt by `panel::sync`.
    pub panel: gtk::Box,
    /// Identity of what the panel currently shows.
    pub panel_key: RefCell<String>,
    pub undo_btn: gtk::Button,
    pub redo_btn: gtk::Button,
    pub view: RefCell<View>,
    /// Set while `refresh` pushes state into widgets, so their change signals
    /// do not echo back into the state.
    pub syncing: Cell<bool>,
    /// The user chose to discard changes; the next close request proceeds.
    pub force_close: Cell<bool>,
    /// Weak self-reference, so `&Ui` methods can hand an `Rc` to the panel.
    me: OnceCell<Weak<Ui>>,
}

/// Builds and presents the editor window. Every signal handler holds only a
/// weak reference to the returned `Ui`, so the caller must keep it alive for
/// as long as the window is open; dropping it silently disconnects the canvas,
/// the tools and the shortcuts.
pub fn build(app: &adw::Application, state: EditorState, source_changed: bool) -> Rc<Ui> {
    apply_theme(&state);
    let state = Rc::new(RefCell::new(state));

    let window = adw::ApplicationWindow::new(app);
    let image = {
        let st = state.borrow();
        (st.doc.source.width, st.doc.source.height)
    };
    let screen = crate::sizing::current_screen();
    let (w, h) = crate::sizing::initial_size(image, screen);
    window.set_default_size(w, h);

    let header = adw::HeaderBar::new();
    let title = adw::WindowTitle::new("blitzer", "");
    header.set_title_widget(Some(&title));

    // ----- left: tools ------------------------------------------------
    let tools_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tools_box.add_css_class("linked");
    tools_box.add_css_class("blitzer-tools");
    let icons = gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
    if let Some(theme) = &icons {
        theme.add_resource_path(ICON_RESOURCE_PATH);
    }
    let has_icon = |name: &str| icons.as_ref().map(|t| t.has_icon(name)).unwrap_or(false);

    // ----- far left: copy, set apart from the tools ----------------------
    let copy_btn = if has_icon("edit-copy-symbolic") { gtk::Button::from_icon_name("edit-copy-symbolic") } else { gtk::Button::with_label("Copy") };
    copy_btn.set_tooltip_text(Some("Copy to clipboard (Ctrl+C)"));
    copy_btn.set_action_name(Some("win.copy"));
    header.pack_start(&copy_btn);
    let copy_sep = gtk::Separator::new(gtk::Orientation::Vertical);
    copy_sep.set_margin_start(4);
    copy_sep.set_margin_end(4);
    copy_sep.set_margin_top(8);
    copy_sep.set_margin_bottom(8);
    header.pack_start(&copy_sep);

    let mut tool_buttons = Vec::new();
    let mut group: Option<gtk::ToggleButton> = None;
    for tool in Tool::ALL {
        let icon = Some(tool.icon()).filter(|name| has_icon(name));
        let btn = match icon {
            Some(name) => {
                let b = gtk::ToggleButton::new();
                b.set_icon_name(name);
                b
            }
            None => gtk::ToggleButton::with_label(&tool.short()),
        };
        btn.set_tooltip_text(Some(&format!("{} ({})", tool.label(), tool.short())));
        if let Some(g) = &group {
            btn.set_group(Some(g));
        } else {
            group = Some(btn.clone());
        }
        tools_box.append(&btn);
        tool_buttons.push((tool, btn));
    }
    header.pack_start(&tools_box);

    // ----- right: menu, panel toggle, undo/redo ------------------------
    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.set_menu_model(Some(&build_menu()));
    menu_btn.set_primary(true);
    header.pack_end(&menu_btn);

    let redo_btn = gtk::Button::from_icon_name("edit-redo-symbolic");
    redo_btn.set_tooltip_text(Some("Redo (Ctrl+Shift+Z)"));
    let undo_btn = gtk::Button::from_icon_name("edit-undo-symbolic");
    undo_btn.set_tooltip_text(Some("Undo (Ctrl+Z)"));
    let history_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    history_box.add_css_class("linked");
    history_box.append(&undo_btn);
    history_box.append(&redo_btn);
    header.pack_end(&history_box);

    let panel_btn = gtk::ToggleButton::new();
    if has_icon("blitzer-sidebar-symbolic") {
        panel_btn.set_icon_name("blitzer-sidebar-symbolic");
    } else {
        panel_btn.set_label("Settings");
    }
    panel_btn.set_tooltip_text(Some("Tool settings (F9)"));
    panel_btn.set_active(true);
    header.pack_end(&panel_btn);

    // Swatch colours are CSS classes the panel's buttons reuse.
    let swatch_colors = state.borrow().swatches();
    let swatch_css = gtk::CssProvider::new();
    swatch_css.load_from_string(&swatch_rules(&swatch_colors));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &swatch_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    // ----- canvas -------------------------------------------------------
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    let scroller = gtk::ScrolledWindow::new();
    scroller.add_css_class("blitzer-canvas");
    scroller.set_hexpand(true);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&area));

    let panel = gtk::Box::new(gtk::Orientation::Vertical, 18);
    panel.set_margin_top(12);
    panel.set_margin_bottom(12);
    panel.set_margin_start(12);
    panel.set_margin_end(12);
    let panel_scroller = gtk::ScrolledWindow::new();
    panel_scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    panel_scroller.set_child(Some(&panel));
    panel_scroller.add_css_class("blitzer-panel");

    let split = adw::OverlaySplitView::new();
    split.set_content(Some(&scroller));
    split.set_sidebar(Some(&panel_scroller));
    split.set_sidebar_position(gtk::PackType::End);
    split.set_min_sidebar_width(crate::sizing::SIDEBAR_MIN_W as f64);
    split.set_max_sidebar_width(340.0);
    split.bind_property("show-sidebar", &panel_btn, "active").bidirectional().sync_create().build();

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&split));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&toasts));
    window.set_content(Some(&toolbar));

    let ui = Rc::new(Ui {
        state,
        window: window.clone(),
        title,
        toasts,
        scroller,
        area,
        tool_buttons,
        swatch_colors: RefCell::new(swatch_colors),
        swatch_css,
        panel,
        panel_key: RefCell::new(String::new()),
        undo_btn,
        redo_btn,
        view: RefCell::new(View::default()),
        syncing: Cell::new(false),
        force_close: Cell::new(false),
        me: OnceCell::new(),
    });
    let _ = ui.me.set(Rc::downgrade(&ui));

    canvas::install(&ui);
    connect_header(&ui);
    connect_actions(&ui);
    connect_keys(&ui);
    connect_close(&ui);

    ui.refresh();
    // Tall enough that no tool's settings need scrolling. Only the opening
    // size: the window can still be made smaller afterwards.
    let (w, h) = window.default_size();
    window.set_default_size(w, crate::sizing::fit_panel(h, ui.tallest_panel(), screen));
    window.present();
    if source_changed {
        ui.toast("Source image changed since this project was saved");
    }
    ui
}

impl Ui {
    /// Pushes state into the widgets: title, undo/redo, tool, swatch, width.
    pub fn refresh(&self) {
        self.syncing.set(true);
        {
            let st = self.state.borrow();
            let title = st.title();
            self.window.set_title(Some(&title));
            self.title.set_title(&title);
            self.title.set_subtitle(if st.dirty { "unsaved changes" } else { "" });
            self.undo_btn.set_sensitive(st.can_undo());
            self.redo_btn.set_sensitive(st.can_redo());
            for (tool, btn) in &self.tool_buttons {
                if *tool == st.tool && !btn.is_active() {
                    btn.set_active(true);
                }
            }
        }
        self.syncing.set(false);
        self.sync_panel(false);
        self.area.queue_draw();
    }

    /// The natural height of the settings panel, over every tool's settings
    /// at the narrowest sidebar width. Builds each tool's panel once, then
    /// restores the active one.
    fn tallest_panel(&self) -> i32 {
        let current = self.state.borrow().tool;
        let mut tallest = 0;
        for tool in Tool::ALL {
            self.state.borrow_mut().tool = tool;
            self.sync_panel(true);
            let (_, natural, _, _) = self.panel.measure(gtk::Orientation::Vertical, crate::sizing::SIDEBAR_MIN_W);
            tallest = tallest.max(natural);
        }
        self.state.borrow_mut().tool = current;
        self.sync_panel(true);
        tallest
    }

    /// Rebuilds the settings panel if its target changed (or always, `force`).
    pub fn sync_panel(&self, force: bool) {
        if let Some(ui) = self.me.get().and_then(Weak::upgrade) {
            crate::panel::sync(&ui, force);
        }
    }

    pub fn toast(&self, msg: &str) {
        let t = adw::Toast::new(msg);
        t.set_timeout(3);
        self.toasts.add_toast(t);
    }

    /// Applies `change` to the swatch palettes (which one shows, "My
    /// colors"), saves it, repaints the swatches and rebuilds the panel.
    pub fn swatches_changed(&self, change: impl FnOnce(&mut crate::swatches::Swatches)) {
        let colors = {
            let mut st = self.state.borrow_mut();
            change(&mut st.swatch_sets);
            let saved = st.swatch_sets.save();
            (st.swatches(), saved)
        };
        let (colors, saved) = colors;
        if let Err(e) = saved {
            self.toast(&format!("Cannot save swatches: {e}"));
        }
        self.swatch_css.load_from_string(&swatch_rules(&colors));
        *self.swatch_colors.borrow_mut() = colors;
        self.sync_panel(true);
    }

    /// Ends typing on the canvas, if any, before another command runs.
    pub fn finish_text(&self) {
        self.state.borrow_mut().end_text_edit();
    }

    pub fn set_tool(&self, tool: Tool) {
        self.finish_text();
        {
            let mut st = self.state.borrow_mut();
            st.tool = tool;
            self.view.borrow_mut().ocr_words.clear();
            if tool != Tool::Select {
                st.selected = None;
            }
        }
        self.refresh();
    }

    pub fn undo(&self) {
        self.finish_text();
        let done = self.state.borrow_mut().undo();
        if done {
            self.refresh();
            self.sync_panel(true);
        }
    }

    pub fn redo(&self) {
        self.finish_text();
        let done = self.state.borrow_mut().redo();
        if done {
            self.refresh();
            self.sync_panel(true);
        }
    }

    pub fn delete_selected(&self) {
        self.finish_text();
        let done = self.state.borrow_mut().delete_selected();
        if done {
            self.refresh();
        }
    }

    pub fn clear_all(&self) {
        self.finish_text();
        self.state.borrow_mut().clear_all();
        self.refresh();
    }

    pub fn toggle_shadow(&self) {
        let on = self.state.borrow_mut().toggle_shadow();
        self.refresh();
        self.toast(if on { "Shadow and padding on" } else { "Shadow and padding off" });
    }

    /// Saves the `.blitz`; returns whether it succeeded.
    pub fn save(&self) -> bool {
        self.finish_text();
        let res = self.state.borrow_mut().save();
        self.refresh();
        match res {
            Ok(()) => {
                self.toast("Saved");
                true
            }
            Err(e) => {
                self.toast(&format!("Save failed: {e:#}"));
                false
            }
        }
    }

    /// Exports the flattened PNG; returns whether it succeeded.
    pub fn export(&self) -> bool {
        self.finish_text();
        let res = self.state.borrow_mut().export();
        self.refresh();
        match res {
            Ok(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.toast(&format!("Exported to {name}"));
                true
            }
            Err(e) => {
                self.toast(&format!("Export failed: {e:#}"));
                false
            }
        }
    }

    pub fn copy(&self) {
        self.finish_text();
        let res = self.state.borrow().copy_to_clipboard();
        match res {
            Ok(()) => self.toast("Copied to clipboard"),
            Err(e) => self.toast(&format!("Copy failed: {e:#}")),
        }
    }

    /// Enter: export, make sure the clipboard has it, close.
    pub fn quick_export_and_close(&self) {
        if !self.export() {
            return;
        }
        let copied = self.state.borrow().config.editor.copy_on_export;
        if !copied {
            self.copy();
        }
        // An unsaved capture is kept as the exported image alone.
        let draft = self.state.borrow().draft.is_some();
        if !draft && self.state.borrow().config.editor.autosave_blitz {
            let _ = self.state.borrow_mut().save();
        }
        self.force_close.set(true);
        self.window.close();
    }

    /// Escape / window close: ask when there are unsaved changes.
    pub fn request_close(self: &Rc<Self>) {
        if !self.state.borrow().dirty || self.force_close.get() {
            self.force_close.set(true);
            self.window.close();
            return;
        }
        let dialog = adw::MessageDialog::new(Some(&self.window), Some("Discard changes?"), Some("The project has unsaved annotations."));
        dialog.add_responses(&[("cancel", "Cancel"), ("discard", "Discard"), ("save", "Save")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let ui = self.clone();
        dialog.connect_response(None, move |_, response| match response {
            "discard" => {
                ui.force_close.set(true);
                ui.window.close();
            }
            // Only close once the save actually succeeded; the toast explains why not.
            "save" if ui.save() => {
                ui.force_close.set(true);
                ui.window.close();
            }
            _ => {}
        });
        dialog.present();
    }

    pub fn about(&self) {
        let about = adw::AboutWindow::builder()
            .transient_for(&self.window)
            .application_name("Blitzer Editor")
            .application_icon("org.omarchy.Blitzer")
            .developer_name("blitzer")
            .version(env!("CARGO_PKG_VERSION"))
            .comments("Non-destructive screenshot annotation. Layers live in a .blitz sidecar next to the image.")
            .license_type(gtk::License::MitX11)
            .build();
        about.present();
    }
}

// ----- wiring ------------------------------------------------------------

fn connect_header(ui: &Rc<Ui>) {
    for (tool, btn) in &ui.tool_buttons {
        let weak = Rc::downgrade(ui);
        let tool = *tool;
        btn.connect_toggled(move |b| {
            let Some(ui) = weak.upgrade() else { return };
            if b.is_active() && !ui.syncing.get() {
                ui.set_tool(tool);
                ui.area.grab_focus();
            }
        });
    }
    let weak = Rc::downgrade(ui);
    ui.undo_btn.connect_clicked(move |_| {
        if let Some(ui) = weak.upgrade() {
            ui.undo();
        }
    });
    let weak = Rc::downgrade(ui);
    ui.redo_btn.connect_clicked(move |_| {
        if let Some(ui) = weak.upgrade() {
            ui.redo();
        }
    });
}

/// Menu model for the header menu button. Shortcuts are handled by the key
/// controller (so text entry keeps its own bindings) and shown in the labels.
fn build_menu() -> gio::Menu {
    let file = gio::Menu::new();
    file.append(Some("Save project\tCtrl+S"), Some("win.save"));
    file.append(Some("Export PNG\tCtrl+E"), Some("win.export"));
    file.append(Some("Copy to clipboard\tCtrl+C"), Some("win.copy"));
    let edit = gio::Menu::new();
    edit.append(Some("Toggle shadow / padding"), Some("win.shadow"));
    edit.append(Some("Delete layer\tDelete"), Some("win.delete"));
    edit.append(Some("Clear all"), Some("win.clear"));
    let misc = gio::Menu::new();
    misc.append(Some("Settings\tCtrl+,"), Some("win.settings"));
    misc.append(Some("About"), Some("win.about"));
    let menu = gio::Menu::new();
    menu.append_section(None, &file);
    menu.append_section(None, &edit);
    menu.append_section(None, &misc);
    menu
}

type ActionFn = fn(&Rc<Ui>);

fn connect_actions(ui: &Rc<Ui>) {
    let actions: [(&str, ActionFn); 10] = [
        ("save", |ui| {
            ui.save();
        }),
        ("export", |ui| {
            ui.export();
        }),
        ("copy", |ui| ui.copy()),
        ("shadow", |ui| ui.toggle_shadow()),
        ("delete", |ui| ui.delete_selected()),
        ("clear", |ui| ui.clear_all()),
        ("settings", crate::settings::show),
        ("about", |ui| ui.about()),
        ("undo", |ui| ui.undo()),
        ("redo", |ui| ui.redo()),
    ];
    for (name, f) in actions {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(ui);
        action.connect_activate(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                f(&ui);
            }
        });
        ui.window.add_action(&action);
    }
}

/// One key controller on the window, bubble phase: widgets that consume keys
/// (the text popover, the spin button) win; everything else reaches us.
fn connect_keys(ui: &Rc<Ui>) {
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Bubble);
    let weak = Rc::downgrade(ui);
    key.connect_key_pressed(move |_, key, _code, mods| {
        let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
        if ui.state.borrow().editing.is_some() {
            return glib::Propagation::Proceed;
        }
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        if ctrl {
            let handled = match key.to_lower() {
                gdk::Key::s => {
                    ui.save();
                    true
                }
                gdk::Key::e => {
                    ui.export();
                    true
                }
                gdk::Key::c => {
                    ui.copy();
                    true
                }
                gdk::Key::z if shift => {
                    ui.redo();
                    true
                }
                gdk::Key::z => {
                    ui.undo();
                    true
                }
                gdk::Key::y => {
                    ui.redo();
                    true
                }
                gdk::Key::comma => {
                    crate::settings::show(&ui);
                    true
                }
                gdk::Key::_0 => {
                    canvas::set_zoom(&ui, 1.0);
                    true
                }
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                    canvas::zoom_by(&ui, 1.25);
                    true
                }
                gdk::Key::minus | gdk::Key::KP_Subtract => {
                    canvas::zoom_by(&ui, 0.8);
                    true
                }
                _ => false,
            };
            return if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed };
        }
        match key {
            gdk::Key::Return | gdk::Key::KP_Enter => {
                ui.quick_export_and_close();
                glib::Propagation::Stop
            }
            gdk::Key::Escape => {
                ui.request_close();
                glib::Propagation::Stop
            }
            gdk::Key::F9 => {
                if let Some(split) = ui.scroller.ancestor(adw::OverlaySplitView::static_type()).and_downcast::<adw::OverlaySplitView>() {
                    split.set_show_sidebar(!split.shows_sidebar());
                }
                glib::Propagation::Stop
            }
            gdk::Key::Delete | gdk::Key::BackSpace => {
                ui.delete_selected();
                glib::Propagation::Stop
            }
            _ => match key.to_unicode().and_then(Tool::from_key) {
                Some(tool) => {
                    ui.set_tool(tool);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            },
        }
    });
    ui.window.add_controller(key);
}

fn connect_close(ui: &Rc<Ui>) {
    let weak = Rc::downgrade(ui);
    ui.window.connect_close_request(move |_| {
        let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
        if ui.force_close.get() || !ui.state.borrow().dirty {
            return glib::Propagation::Proceed;
        }
        ui.request_close();
        glib::Propagation::Stop
    });
}

// ----- theme -------------------------------------------------------------

fn apply_theme(state: &EditorState) {
    let palette = &state.palette;
    adw::StyleManager::default().set_color_scheme(if palette.is_light { adw::ColorScheme::ForceLight } else { adw::ColorScheme::ForceDark });
    let mut css = palette.to_gtk_css();
    css.push_str(
        "
.blitzer-canvas { background-color: @blitzer_bg; }
.blitzer-canvas > viewport { background-color: @blitzer_bg; }
.blitzer-tools button:checked { background-color: alpha(@blitzer_accent, 0.35); color: @blitzer_fg; }
.blitzer-swatch { min-width: 20px; min-height: 20px; padding: 2px; border: 1px solid alpha(@blitzer_fg, 0.35); }
.blitzer-swatch-active { border-color: transparent; box-shadow: 0 0 0 2px @blitzer_bg, 0 0 0 4px @blitzer_fg; }
.blitzer-swatch-tool { min-width: 24px; min-height: 24px; padding: 0; }
.blitzer-swatches > flowboxchild { padding: 2px; }
.blitzer-text-entry { padding: 6px; }
.blitzer-panel { background-color: @blitzer_bg; }
",
    );
    add_css(&css);
}

/// One class per swatch: its colour, and a contrasting `color` that tints
/// the tick on the selected one.
fn swatch_rules(colors: &[Color]) -> String {
    colors.iter().enumerate().map(|(i, c)| format!(".blitzer-swatch-{i} {{ background-color: {}; color: {}; }}\n", c.to_hex(), crate::state::contrast_text(*c).to_hex())).collect()
}

fn add_css(css: &str) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}
