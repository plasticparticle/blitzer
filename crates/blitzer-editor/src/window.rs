//! Window construction: header bar (tools, colours, stroke width, undo/redo,
//! menu), the scrolled canvas, keyboard shortcuts, dialogs and toasts.

use crate::canvas::{self, View};
use crate::state::{EditorState, Tool};
use adw::prelude::*;
use blitzer_annotate::Color;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Everything the closures need, shared by reference count.
pub struct Ui {
    pub state: Rc<RefCell<EditorState>>,
    pub window: adw::ApplicationWindow,
    pub title: adw::WindowTitle,
    pub toasts: adw::ToastOverlay,
    pub scroller: gtk::ScrolledWindow,
    pub area: gtk::DrawingArea,
    pub tool_buttons: Vec<(Tool, gtk::ToggleButton)>,
    pub swatches: Vec<(Color, gtk::Button)>,
    pub stroke_spin: gtk::SpinButton,
    pub undo_btn: gtk::Button,
    pub redo_btn: gtk::Button,
    pub view: RefCell<View>,
    /// A text popover is open: plain keys belong to it.
    pub popover_open: Cell<bool>,
    /// Set while `refresh` pushes state into widgets, so their change signals
    /// do not echo back into the state.
    pub syncing: Cell<bool>,
    /// The user chose to discard changes; the next close request proceeds.
    pub force_close: Cell<bool>,
}

/// Builds and presents the editor window.
pub fn build(app: &adw::Application, state: EditorState, source_changed: bool) {
    apply_theme(&state);
    let state = Rc::new(RefCell::new(state));

    let window = adw::ApplicationWindow::new(app);
    window.set_default_size(1200, 800);

    let header = adw::HeaderBar::new();
    let title = adw::WindowTitle::new("blitzer", "");
    header.set_title_widget(Some(&title));

    // ----- left: tools ------------------------------------------------
    let tools_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tools_box.add_css_class("linked");
    tools_box.add_css_class("blitzer-tools");
    let icons = gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
    let mut tool_buttons = Vec::new();
    let mut group: Option<gtk::ToggleButton> = None;
    for tool in Tool::ALL {
        let icon = tool.icon().filter(|name| icons.as_ref().map(|t| t.has_icon(name)).unwrap_or(false));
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

    // ----- right: menu, undo/redo, stroke, colours ---------------------
    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.set_menu_model(Some(&build_menu()));
    menu_btn.set_primary(true);
    header.pack_end(&menu_btn);

    // Capture history. The icon is not in every theme, so fall back to a label.
    let gallery_btn = match icons.as_ref().map(|t| t.has_icon("view-grid-symbolic")).unwrap_or(false) {
        true => gtk::Button::from_icon_name("view-grid-symbolic"),
        false => gtk::Button::with_label("Captures"),
    };
    gallery_btn.set_tooltip_text(Some("Capture history"));
    let gallery_app = app.clone();
    gallery_btn.connect_clicked(move |_| crate::gallery::present(&gallery_app));
    header.pack_end(&gallery_btn);

    let redo_btn = gtk::Button::from_icon_name("edit-redo-symbolic");
    redo_btn.set_tooltip_text(Some("Redo (Ctrl+Shift+Z)"));
    let undo_btn = gtk::Button::from_icon_name("edit-undo-symbolic");
    undo_btn.set_tooltip_text(Some("Undo (Ctrl+Z)"));
    let history_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    history_box.add_css_class("linked");
    history_box.append(&undo_btn);
    history_box.append(&redo_btn);
    header.pack_end(&history_box);

    let stroke_spin = gtk::SpinButton::with_range(1.0, 40.0, 1.0);
    stroke_spin.set_digits(0);
    stroke_spin.set_tooltip_text(Some("Stroke width"));
    stroke_spin.set_value(state.borrow().stroke_width as f64);
    header.pack_end(&stroke_spin);

    let swatch_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    swatch_box.add_css_class("blitzer-swatches");
    let mut swatches = Vec::new();
    let mut swatch_css = String::new();
    for (i, color) in state.borrow().swatches().into_iter().enumerate() {
        let b = gtk::Button::new();
        b.set_css_classes(&["circular", "blitzer-swatch", &format!("blitzer-swatch-{i}")]);
        b.set_tooltip_text(Some(&color.to_hex()));
        b.set_valign(gtk::Align::Center);
        swatch_css.push_str(&format!(".blitzer-swatch-{i} {{ background-color: {}; }}\n", color.to_hex()));
        swatch_box.append(&b);
        swatches.push((color, b));
    }
    header.pack_end(&swatch_box);
    if !swatch_css.is_empty() {
        add_css(&swatch_css);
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

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&scroller));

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
        swatches,
        stroke_spin,
        undo_btn,
        redo_btn,
        view: RefCell::new(View::default()),
        popover_open: Cell::new(false),
        syncing: Cell::new(false),
        force_close: Cell::new(false),
    });

    canvas::install(&ui);
    connect_header(&ui);
    connect_actions(&ui);
    connect_keys(&ui);
    connect_close(&ui);

    ui.refresh();
    window.present();
    if source_changed {
        ui.toast("Source image changed since this project was saved");
    }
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
            for (color, btn) in &self.swatches {
                if *color == st.color {
                    btn.add_css_class("blitzer-swatch-active");
                } else {
                    btn.remove_css_class("blitzer-swatch-active");
                }
            }
            if (self.stroke_spin.value() - st.stroke_width as f64).abs() > 0.01 {
                self.stroke_spin.set_value(st.stroke_width as f64);
            }
        }
        self.syncing.set(false);
        self.area.queue_draw();
    }

    pub fn toast(&self, msg: &str) {
        let t = adw::Toast::new(msg);
        t.set_timeout(3);
        self.toasts.add_toast(t);
    }

    pub fn set_tool(&self, tool: Tool) {
        {
            let mut st = self.state.borrow_mut();
            st.tool = tool;
            if tool != Tool::Select {
                st.selected = None;
            }
        }
        self.refresh();
    }

    pub fn undo(&self) {
        let done = self.state.borrow_mut().undo();
        if done {
            self.refresh();
        }
    }

    pub fn redo(&self) {
        let done = self.state.borrow_mut().redo();
        if done {
            self.refresh();
        }
    }

    pub fn delete_selected(&self) {
        let done = self.state.borrow_mut().delete_selected();
        if done {
            self.refresh();
        }
    }

    pub fn clear_all(&self) {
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
        if self.state.borrow().config.editor.autosave_blitz {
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
            "save" => {
                if ui.save() {
                    ui.force_close.set(true);
                    ui.window.close();
                }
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
    for (color, btn) in &ui.swatches {
        let weak = Rc::downgrade(ui);
        let color = *color;
        btn.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.state.borrow_mut().set_color(color);
            ui.refresh();
            ui.area.grab_focus();
        });
    }
    let weak = Rc::downgrade(ui);
    ui.stroke_spin.connect_value_changed(move |spin| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.syncing.get() {
            return;
        }
        ui.state.borrow_mut().set_stroke_width(spin.value() as f32);
        ui.refresh();
    });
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
    misc.append(Some("About"), Some("win.about"));
    let menu = gio::Menu::new();
    menu.append_section(None, &file);
    menu.append_section(None, &edit);
    menu.append_section(None, &misc);
    menu
}

type ActionFn = fn(&Rc<Ui>);

fn connect_actions(ui: &Rc<Ui>) {
    let actions: [(&str, ActionFn); 9] = [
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
        if ui.popover_open.get() {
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
.blitzer-swatch { min-width: 14px; min-height: 14px; padding: 5px; border: 1px solid alpha(@blitzer_fg, 0.35); }
.blitzer-swatch-active { box-shadow: 0 0 0 2px @blitzer_accent; }
.blitzer-text-entry { padding: 6px; }
",
    );
    add_css(&css);
}

pub(crate) fn add_css(css: &str) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}
