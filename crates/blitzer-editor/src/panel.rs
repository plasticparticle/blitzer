//! The tool settings sidebar. It edits the panel target: the selected layer,
//! or the active tool's template when nothing is selected (see
//! `EditorState::target`). Every tool that draws vector shapes gets the same
//! Outline and Shadow sections, so arrows, shapes, text and steps are styled
//! the same way.
//!
//! The panel is rebuilt only when the target changes (another layer, another
//! tool). Edits made through it leave the widgets in place, so a spin button
//! keeps focus while its value is scrolled.

use crate::state::{contrast_text, fit_bubble, Target, Tool};
use crate::templates::LineStyle;
use crate::window::Ui;
use adw::prelude::*;
use blitzer_annotate::{ArrowHead, BubbleStyle, Color, Font, Layer, LensShape, Outline, SampleMode, Shadow, Shape, TextBox, ZOOM_RANGE};
use gtk::glib::translate::IntoGlib;
use gtk::{glib, pango};
use gtk4 as gtk;
use libadwaita as adw;
use std::rc::{Rc, Weak};

/// Rebuilds the panel if its target changed since the last build, or always
/// with `force` (after undo/redo, when values changed under the widgets).
pub fn sync(ui: &Rc<Ui>, force: bool) {
    let key = {
        let st = ui.state.borrow();
        format!("{:?}|{:?}|{}", st.target(), st.tool, st.doc.canvas.crop.is_some())
    };
    if !force && *ui.panel_key.borrow() == key {
        return;
    }
    *ui.panel_key.borrow_mut() = key;
    while let Some(child) = ui.panel.first_child() {
        ui.panel.remove(&child);
    }
    for group in build_groups(ui) {
        ui.panel.append(&group);
    }
}

fn build_groups(ui: &Rc<Ui>) -> Vec<adw::PreferencesGroup> {
    let (target, layer, tool, has_crop) = {
        let st = ui.state.borrow();
        (st.target(), st.target_layer().cloned(), st.tool, st.doc.canvas.crop.is_some())
    };
    let weak = Rc::downgrade(ui);
    let (Some(target), Some(layer)) = (target, layer) else {
        let mut groups = vec![hint_group(&weak, tool, has_crop)];
        if tool == Tool::Ocr {
            groups.push(crate::ocr_tool::languages_group(&weak));
        }
        return groups;
    };
    let Some(kind) = Tool::for_shape(&layer.shape) else {
        let group = adw::PreferencesGroup::new();
        group.set_title(layer.shape.kind_name());
        group.set_description(Some("This layer has no editable settings."));
        return vec![group];
    };
    let main = adw::PreferencesGroup::new();
    main.set_title(kind.label());
    main.set_description(Some(match target {
        Target::Layer(_) => "Selected layer. New shapes keep these settings.",
        Target::Template(_) => "Settings for the next shape.",
    }));
    fill_main(&main, &weak, &layer);
    let mut groups = vec![main];
    if layer.shape.supports_style() {
        groups.push(style_group(&weak, &layer));
    }
    groups
}

// ----- per-tool rows -------------------------------------------------------

fn fill_main(group: &adw::PreferencesGroup, ui: &Weak<Ui>, layer: &Layer) {
    let swatches = ui.upgrade().map(|u| u.swatch_colors.borrow().clone()).unwrap_or_default();
    match &layer.shape {
        Shape::Arrow { stroke, head, head_size, .. } => {
            add_color(group, ui, &swatches, "Color", stroke.color, |l, c| with_stroke(l, |s| s.color = c));
            add_width(group, ui, stroke.width);
            add_line_style(group, ui, LineStyle::of(stroke));
            let heads = [ArrowHead::Filled, ArrowHead::Open, ArrowHead::None];
            let current = heads.iter().position(|h| h == head).unwrap_or(0) as u32;
            group.add(&combo("Head", &["Filled", "Open", "None"], current, ui, "head", move |l, i| {
                if let Shape::Arrow { head, .. } = &mut l.shape {
                    *head = heads[i as usize];
                }
            }));
            group.add(&spin("Head size", Some("Percent of the default for this width"), (25.0, 400.0, 5.0, 0), (*head_size * 100.0) as f64, ui, "head_size", |l, v| {
                if let Shape::Arrow { head_size, .. } = &mut l.shape {
                    *head_size = (v / 100.0) as f32;
                }
            }));
        }
        Shape::Line { stroke, .. } | Shape::Freehand { stroke, .. } => {
            add_color(group, ui, &swatches, "Color", stroke.color, |l, c| with_stroke(l, |s| s.color = c));
            add_width(group, ui, stroke.width);
            if matches!(layer.shape, Shape::Line { .. }) {
                add_line_style(group, ui, LineStyle::of(stroke));
            }
        }
        Shape::Rect { stroke, fill, radius, .. } => {
            add_color(group, ui, &swatches, "Color", stroke.color, |l, c| with_stroke(l, |s| s.color = c));
            add_width(group, ui, stroke.width);
            add_line_style(group, ui, LineStyle::of(stroke));
            group.add(&spin("Corner radius", None, (0.0, 200.0, 1.0, 0), *radius as f64, ui, "radius", |l, v| {
                if let Shape::Rect { radius, .. } = &mut l.shape {
                    *radius = v as f32;
                }
            }));
            add_fill(group, ui, *fill);
        }
        Shape::Ellipse { stroke, fill, .. } => {
            add_color(group, ui, &swatches, "Color", stroke.color, |l, c| with_stroke(l, |s| s.color = c));
            add_width(group, ui, stroke.width);
            add_line_style(group, ui, LineStyle::of(stroke));
            add_fill(group, ui, *fill);
        }
        Shape::Highlighter { color, width, .. } => {
            add_color(group, ui, &swatches, "Color", *color, |l, c| {
                if let Shape::Highlighter { color, .. } = &mut l.shape {
                    // Swatches are opaque; a highlighter must stay see-through.
                    *color = if c.a == 255 { c.with_alpha(0x90) } else { c };
                }
            });
            group.add(&spin("Width", None, (4.0, 120.0, 1.0, 0), *width as f64, ui, "width", |l, v| {
                if let Shape::Highlighter { width, .. } = &mut l.shape {
                    *width = v as f32;
                }
            }));
        }
        Shape::Text { font, color, text_box, .. } => {
            group.add(&font_row(ui, font));
            group.add(&spin("Size", None, (6.0, 400.0, 1.0, 0), font.size as f64, ui, "font_size", |l, v| {
                if let Shape::Text { font, .. } = &mut l.shape {
                    font.size = v as f32;
                }
            }));
            add_color(group, ui, &swatches, "Color", *color, |l, c| {
                if let Shape::Text { color, .. } = &mut l.shape {
                    *color = c;
                }
            });
            add_text_box(group, ui, text_box.as_ref());
        }
        Shape::Step { fill, size, .. } => {
            add_color(group, ui, &swatches, "Color", *fill, |l, c| {
                if let Shape::Step { fill, text, .. } = &mut l.shape {
                    *fill = c;
                    *text = contrast_text(c);
                }
            });
            group.add(&spin("Size", None, (16.0, 200.0, 1.0, 0), *size as f64, ui, "size", |l, v| {
                if let Shape::Step { size, .. } = &mut l.shape {
                    *size = v as f32;
                }
            }));
        }
        Shape::Blur { radius, .. } => {
            group.add(&spin("Strength", Some("Blur radius in pixels"), (1.0, 100.0, 1.0, 0), *radius as f64, ui, "radius", |l, v| {
                if let Shape::Blur { radius, .. } = &mut l.shape {
                    *radius = v as u32;
                }
            }));
        }
        Shape::Pixelate { block, .. } => {
            group.add(&spin("Pixel size", None, (2.0, 100.0, 1.0, 0), *block as f64, ui, "block", |l, v| {
                if let Shape::Pixelate { block, .. } = &mut l.shape {
                    *block = v as u32;
                }
            }));
        }
        Shape::FillRemove { sample, color, .. } => {
            let modes = [SampleMode::Edges, SampleMode::Inside, SampleMode::Color];
            let current = modes.iter().position(|m| m == sample).unwrap_or(0) as u32;
            let row = combo("Fill with", &["Color around the edges", "Average inside", "Fixed color"], current, ui, "sample", move |l, i| {
                if let Shape::FillRemove { sample, color, .. } = &mut l.shape {
                    *sample = modes[i as usize];
                    if *sample == SampleMode::Color && color.is_none() {
                        *color = Some(Color::WHITE);
                    }
                }
            });
            // The colour row only exists for "Fixed color": rebuild once the edit landed.
            let rebuild = ui.clone();
            row.connect_selected_notify(move |_| {
                if let Some(ui) = rebuild.upgrade() {
                    glib::idle_add_local_once(move || ui.sync_panel(true));
                }
            });
            group.add(&row);
            if *sample == SampleMode::Color {
                group.add(&color_row("Color", color.unwrap_or(Color::WHITE), false, ui, "color", |l, c| {
                    if let Shape::FillRemove { color, .. } = &mut l.shape {
                        *color = Some(c);
                    }
                }));
            }
        }
        Shape::Spotlight { dim, radius, .. } => {
            group.add(&color_row("Dim color", *dim, true, ui, "dim", |l, c| {
                if let Shape::Spotlight { dim, .. } = &mut l.shape {
                    *dim = c;
                }
            }));
            group.add(&spin("Corner radius", None, (0.0, 200.0, 1.0, 0), *radius as f64, ui, "radius", |l, v| {
                if let Shape::Spotlight { radius, .. } = &mut l.shape {
                    *radius = v as f32;
                }
            }));
        }
        Shape::Magnify { lens, zoom, border, .. } => {
            let shapes = [LensShape::Square, LensShape::Circle];
            let current = shapes.iter().position(|s| s == lens).unwrap_or(0) as u32;
            group.add(&combo("Shape", &["Square", "Circle"], current, ui, "lens", move |l, i| {
                if let Shape::Magnify { lens, .. } = &mut l.shape {
                    *lens = shapes[i as usize];
                }
            }));
            group.add(&spin("Zoom", Some("Magnification of the marked area"), (ZOOM_RANGE.0 as f64, ZOOM_RANGE.1 as f64, 0.25, 2), *zoom as f64, ui, "zoom", |l, v| {
                if let Shape::Magnify { zoom, .. } = &mut l.shape {
                    *zoom = v as f32;
                }
            }));
            add_color(group, ui, &swatches, "Border color", border.color, |l, c| with_stroke(l, |s| s.color = c));
            group.add(&spin("Border width", None, (0.0, 30.0, 1.0, 0), border.width as f64, ui, "width", |l, v| with_stroke(l, |s| s.width = v as f32)));
        }
        Shape::Callout { style, font, color, fill, stroke, .. } => {
            let styles = BubbleStyle::ALL;
            let current = styles.iter().position(|s| s == style).unwrap_or(0) as u32;
            let labels: Vec<&str> = styles.iter().map(|s| s.label()).collect();
            let row = combo("Shape", &labels, current, ui, "style", move |l, i| {
                if let Shape::Callout { style, .. } = &mut l.shape {
                    *style = styles[i as usize];
                }
                fit_bubble(&mut l.shape, false);
            });
            // Rows differ per shape: rebuild once the edit landed.
            let rebuild = ui.clone();
            row.connect_selected_notify(move |_| {
                if let Some(ui) = rebuild.upgrade() {
                    glib::idle_add_local_once(move || ui.sync_panel(true));
                }
            });
            group.add(&row);
            group.add(&font_row(ui, font));
            group.add(&spin("Size", None, (6.0, 400.0, 1.0, 0), font.size as f64, ui, "font_size", |l, v| {
                if let Shape::Callout { font, .. } = &mut l.shape {
                    font.size = v as f32;
                }
                fit_bubble(&mut l.shape, false);
            }));
            let label = *style == BubbleStyle::Label;
            add_color(group, ui, &swatches, if label { "Color" } else { "Bubble color" }, *fill, |l, c| {
                if let Shape::Callout { fill, color, .. } = &mut l.shape {
                    *fill = c;
                    *color = contrast_text(c);
                }
            });
            if !label {
                add_color(group, ui, &swatches, "Text color", *color, |l, c| {
                    if let Shape::Callout { color, .. } = &mut l.shape {
                        *color = c;
                    }
                });
                group.add(&spin("Border width", None, (0.0, 20.0, 1.0, 0), stroke.width as f64, ui, "width", |l, v| {
                    if let Shape::Callout { stroke, .. } = &mut l.shape {
                        stroke.width = v as f32;
                    }
                }));
                group.add(&color_row("Border color", stroke.color, true, ui, "border_color", |l, c| {
                    if let Shape::Callout { stroke, .. } = &mut l.shape {
                        stroke.color = c;
                    }
                }));
            }
        }
        Shape::Image { .. } => {}
    }
}

/// Outline and drop shadow: identical for every vector layer.
fn style_group(ui: &Weak<Ui>, layer: &Layer) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Style");

    let outline = layer.outline.clone().unwrap_or_default();
    let row = expander("Outline", "Contour around the shape", layer.outline.is_some(), ui, "outline", |l, on| l.outline = on.then(Outline::default));
    row.add_row(&color_row("Color", outline.color, true, ui, "outline_color", |l, c| {
        if let Some(o) = &mut l.outline {
            o.color = c;
        }
    }));
    row.add_row(&spin("Width", None, (1.0, 30.0, 0.5, 1), outline.width as f64, ui, "outline_width", |l, v| {
        if let Some(o) = &mut l.outline {
            o.width = v as f32;
        }
    }));
    group.add(&row);

    let shadow = layer.shadow.clone().unwrap_or_else(layer_shadow);
    let row = expander("Drop shadow", "Soft shadow beneath the shape", layer.shadow.is_some(), ui, "shadow", |l, on| l.shadow = on.then(layer_shadow));
    row.add_row(&color_row("Color", shadow.color, true, ui, "shadow_color", |l, c| {
        if let Some(s) = &mut l.shadow {
            s.color = c;
        }
    }));
    row.add_row(&spin("Blur", None, (0.0, 64.0, 1.0, 0), shadow.blur as f64, ui, "shadow_blur", |l, v| {
        if let Some(s) = &mut l.shadow {
            s.blur = v as u32;
        }
    }));
    row.add_row(&spin("Offset X", None, (-100.0, 100.0, 1.0, 0), shadow.offset[0] as f64, ui, "shadow_x", |l, v| {
        if let Some(s) = &mut l.shadow {
            s.offset[0] = v as f32;
        }
    }));
    row.add_row(&spin("Offset Y", None, (-100.0, 100.0, 1.0, 0), shadow.offset[1] as f64, ui, "shadow_y", |l, v| {
        if let Some(s) = &mut l.shadow {
            s.offset[1] = v as f32;
        }
    }));
    group.add(&row);
    group
}

/// Shadow defaults sized for annotations (the canvas shadow is much larger).
fn layer_shadow() -> Shadow {
    Shadow { blur: 8, offset: [2.0, 3.0], color: Color::rgba(0, 0, 0, 0xa0) }
}

fn hint_group(ui: &Weak<Ui>, tool: Tool, has_crop: bool) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(tool.label());
    match tool {
        Tool::Crop => {
            group.set_description(Some("Drag over the image to crop. Click without dragging to remove the crop."));
            if has_crop {
                let row = adw::ActionRow::new();
                row.set_title("Current crop");
                let reset = gtk::Button::with_label("Remove");
                reset.set_valign(gtk::Align::Center);
                let ui = ui.clone();
                reset.connect_clicked(move |_| {
                    let Some(ui) = ui.upgrade() else { return };
                    ui.state.borrow_mut().set_crop(None);
                    // The button belongs to the panel this rebuilds; let the
                    // click handler return first.
                    glib::idle_add_local_once(move || ui.refresh());
                });
                row.add_suffix(&reset);
                group.add(&row);
            }
        }
        Tool::Ocr => group.set_description(Some("Drag over text in the screenshot to copy it. Click without dragging to copy all of it. The words found are highlighted.")),
        _ => group.set_description(Some("Click a layer to edit its settings. Double-click text to change it.")),
    }
    group
}

// ----- shared sections -----------------------------------------------------

fn add_width(group: &adw::PreferencesGroup, ui: &Weak<Ui>, width: f32) {
    group.add(&spin("Width", None, (1.0, 60.0, 1.0, 0), width as f64, ui, "width", |l, v| {
        with_stroke(l, |s| {
            let style = LineStyle::of(s);
            s.width = v as f32;
            style.apply(s);
        })
    }));
}

fn add_line_style(group: &adw::PreferencesGroup, ui: &Weak<Ui>, style: LineStyle) {
    let labels: Vec<&str> = LineStyle::ALL.iter().map(|s| s.label()).collect();
    let current = LineStyle::ALL.iter().position(|s| *s == style).unwrap_or(0) as u32;
    group.add(&combo("Line style", &labels, current, ui, "dash", |l, i| with_stroke(l, |s| LineStyle::ALL[i as usize].apply(s))));
}

fn add_fill(group: &adw::PreferencesGroup, ui: &Weak<Ui>, fill: Option<Color>) {
    let color = fill.unwrap_or(Color::rgba(0xff, 0x55, 0x55, 0x60));
    let row = expander("Fill", "Paint the inside", fill.is_some(), ui, "fill", move |l, on| {
        if let Shape::Rect { fill, .. } | Shape::Ellipse { fill, .. } = &mut l.shape {
            *fill = on.then_some(color);
        }
    });
    row.add_row(&color_row("Color", color, true, ui, "fill_color", |l, c| {
        if let Shape::Rect { fill: Some(f), .. } | Shape::Ellipse { fill: Some(f), .. } = &mut l.shape {
            *f = c;
        }
    }));
    group.add(&row);
}

fn add_text_box(group: &adw::PreferencesGroup, ui: &Weak<Ui>, text_box: Option<&TextBox>) {
    let current = text_box.cloned().unwrap_or_default();
    let row = expander("Background", "Box behind the text", text_box.is_some(), ui, "box", |l, on| {
        if let Shape::Text { text_box, .. } = &mut l.shape {
            *text_box = on.then(TextBox::default);
        }
    });
    let with_box = |apply: fn(&mut TextBox, f64)| {
        move |l: &mut Layer, v: f64| {
            if let Shape::Text { text_box: Some(b), .. } = &mut l.shape {
                apply(b, v);
            }
        }
    };
    row.add_row(&color_row("Color", current.fill, true, ui, "box_fill", |l, c| {
        if let Shape::Text { text_box: Some(b), .. } = &mut l.shape {
            b.fill = c;
        }
    }));
    row.add_row(&spin("Padding", None, (0.0, 80.0, 1.0, 0), current.padding as f64, ui, "box_padding", with_box(|b, v| b.padding = v as f32)));
    row.add_row(&spin("Corner radius", None, (0.0, 80.0, 1.0, 0), current.radius as f64, ui, "box_radius", with_box(|b, v| b.radius = v as f32)));
    group.add(&row);
}

/// Colour row plus a line of palette swatches underneath.
fn add_color(group: &adw::PreferencesGroup, ui: &Weak<Ui>, swatches: &[Color], title: &str, color: Color, apply: impl Fn(&mut Layer, Color) + 'static) {
    let row = adw::ActionRow::new();
    row.set_title(title);
    let button = color_button(color, true, ui, "color", apply);
    row.add_suffix(&button);
    group.add(&row);

    // A list row of its own, so the swatches sit inside the boxed list
    // directly under the colour they set. It wraps when a palette is long.
    let strip = gtk::FlowBox::new();
    strip.set_selection_mode(gtk::SelectionMode::None);
    strip.add_css_class("blitzer-swatches");
    strip.set_homogeneous(true);
    strip.set_min_children_per_line(4);
    strip.set_max_children_per_line(9);
    strip.set_column_spacing(6);
    strip.set_row_spacing(6);
    strip.set_margin_top(8);
    strip.set_margin_bottom(8);
    strip.set_margin_start(10);
    strip.set_margin_end(10);
    let mut buttons = Vec::with_capacity(swatches.len());
    for (i, swatch) in swatches.iter().enumerate() {
        let b = gtk::Button::new();
        b.set_css_classes(&["circular", "blitzer-swatch", &format!("blitzer-swatch-{i}")]);
        b.set_valign(gtk::Align::Center);
        b.set_halign(gtk::Align::Center);
        b.set_tooltip_text(Some(&swatch.to_hex()));
        let target = button.clone();
        let swatch = *swatch;
        // Setting the button's colour commits the edit through its notify handler.
        b.connect_clicked(move |_| target.set_rgba(&to_rgba(swatch)));
        strip.insert(&b, -1);
        buttons.push((swatch, b));
    }
    mark_swatch(&buttons, color);
    // The panel is not rebuilt on a colour change, so the mark follows here.
    button.connect_rgba_notify(move |b| mark_swatch(&buttons, from_rgba(&b.rgba())));

    let add = gtk::Button::from_icon_name("list-add-symbolic");
    add.set_css_classes(&["circular", "flat", "blitzer-swatch-tool"]);
    add.set_valign(gtk::Align::Center);
    add.set_halign(gtk::Align::Center);
    add.set_tooltip_text(Some("Add this color to My colors"));
    let (weak, current) = (ui.clone(), button.clone());
    add.connect_clicked(move |_| {
        let c = from_rgba(&current.rgba());
        if let Some(ui) = weak.upgrade() {
            // Rebuilding the panel from inside its own click handler would
            // drop the button mid-signal.
            glib::idle_add_local_once(move || ui.swatches_changed(|s| s.add_mine(c)));
        }
    });
    strip.insert(&add, -1);
    strip.insert(&palette_menu(ui, &button), -1);
    let strip_row = gtk::ListBoxRow::new();
    strip_row.set_activatable(false);
    strip_row.set_selectable(false);
    strip_row.set_child(Some(&strip));
    group.add(&strip_row);
}

fn font_row(ui: &Weak<Ui>, font: &Font) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_title("Font");
    let button = gtk::FontDialogButton::new(Some(gtk::FontDialog::new()));
    button.set_level(gtk::FontLevel::Face);
    button.set_use_size(false);
    button.set_valign(gtk::Align::Center);
    let mut desc = pango::FontDescription::new();
    desc.set_family(if font.family == "sans-serif" { "Sans" } else { &font.family });
    desc.set_weight(pango_weight(font.weight));
    desc.set_style(if font.italic { pango::Style::Italic } else { pango::Style::Normal });
    button.set_font_desc(&desc);
    let ui = ui.clone();
    button.connect_font_desc_notify(move |b| {
        let Some(desc) = b.font_desc() else { return };
        let family = desc.family().map(|f| f.to_string());
        let weight = desc.weight().into_glib().clamp(100, 1000) as u16;
        let italic = desc.style() != pango::Style::Normal;
        commit(&ui, "font", move |l| {
            if let Shape::Text { font, .. } | Shape::Callout { font, .. } = &mut l.shape {
                if let Some(f) = &family {
                    font.family = f.clone();
                }
                font.weight = weight;
                font.italic = italic;
            }
            fit_bubble(&mut l.shape, false);
        });
    });
    row.add_suffix(&button);
    row
}

fn pango_weight(w: u16) -> pango::Weight {
    use pango::Weight::*;
    match w {
        0..=150 => Thin,
        151..=250 => Ultralight,
        251..=325 => Light,
        326..=375 => Semilight,
        376..=450 => Normal,
        451..=550 => Medium,
        551..=650 => Semibold,
        651..=750 => Bold,
        751..=850 => Ultrabold,
        851..=950 => Heavy,
        _ => Ultraheavy,
    }
}

// ----- widgets bound to edits ----------------------------------------------

/// Applies an edit to the panel target and redraws.
fn commit(ui: &Weak<Ui>, field: &'static str, apply: impl Fn(&mut Layer)) {
    let Some(ui) = ui.upgrade() else { return };
    ui.state.borrow_mut().edit(field, apply);
    ui.refresh();
}

fn with_stroke(l: &mut Layer, f: impl FnOnce(&mut blitzer_annotate::Stroke)) {
    if let Shape::Arrow { stroke, .. }
    | Shape::Line { stroke, .. }
    | Shape::Rect { stroke, .. }
    | Shape::Ellipse { stroke, .. }
    | Shape::Freehand { stroke, .. }
    | Shape::Magnify { border: stroke, .. } = &mut l.shape
    {
        f(stroke);
    }
}

fn spin(
    title: &str,
    subtitle: Option<&str>,
    (min, max, step, digits): (f64, f64, f64, u32),
    value: f64,
    ui: &Weak<Ui>,
    field: &'static str,
    apply: impl Fn(&mut Layer, f64) + 'static,
) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min, max, step);
    row.set_title(title);
    if let Some(s) = subtitle {
        row.set_subtitle(s);
    }
    row.set_digits(digits);
    row.set_value(value);
    let ui = ui.clone();
    row.connect_value_notify(move |r| {
        let v = r.value();
        commit(&ui, field, |l| apply(l, v));
    });
    row
}

fn combo(title: &str, items: &[&str], selected: u32, ui: &Weak<Ui>, field: &'static str, apply: impl Fn(&mut Layer, u32) + 'static) -> adw::ComboRow {
    let row = adw::ComboRow::new();
    row.set_title(title);
    row.set_model(Some(&gtk::StringList::new(items)));
    row.set_selected(selected);
    let ui = ui.clone();
    row.connect_selected_notify(move |r| {
        let i = r.selected();
        commit(&ui, field, |l| apply(l, i));
    });
    row
}

/// A section with an on/off switch; its rows show while it is on.
fn expander(title: &str, subtitle: &str, enabled: bool, ui: &Weak<Ui>, field: &'static str, toggle: impl Fn(&mut Layer, bool) + 'static) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::new();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_show_enable_switch(true);
    row.set_enable_expansion(enabled);
    row.set_expanded(false);
    let ui = ui.clone();
    row.connect_enable_expansion_notify(move |r| {
        let on = r.enables_expansion();
        r.set_expanded(on);
        commit(&ui, field, |l| toggle(l, on));
    });
    row
}

fn color_row(title: &str, color: Color, alpha: bool, ui: &Weak<Ui>, field: &'static str, apply: impl Fn(&mut Layer, Color) + 'static) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_title(title);
    row.add_suffix(&color_button(color, alpha, ui, field, apply));
    row
}

/// The palette chooser at the end of a swatch row: every palette, plus
/// removing the current colour from "My colors".
fn palette_menu(ui: &Weak<Ui>, current: &gtk::ColorDialogButton) -> gtk::MenuButton {
    let menu = gtk::MenuButton::new();
    menu.set_icon_name("view-more-symbolic");
    menu.set_css_classes(&["circular", "flat", "blitzer-swatch-tool"]);
    menu.set_valign(gtk::Align::Center);
    menu.set_halign(gtk::Align::Center);
    menu.set_tooltip_text(Some("Swatch palette"));
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let pop = gtk::Popover::new();
    let active = ui.upgrade().map(|u| u.state.borrow().swatch_sets.active_name().to_string()).unwrap_or_default();
    let has_mine = ui.upgrade().map(|u| !u.state.borrow().swatch_sets.mine.is_empty()).unwrap_or(false);
    for name in crate::swatches::Swatches::names() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let tick = gtk::Image::from_icon_name("object-select-symbolic");
        tick.set_opacity(if name == active { 1.0 } else { 0.0 });
        row.append(&tick);
        row.append(&gtk::Label::new(Some(name)));
        let b = gtk::Button::new();
        b.set_child(Some(&row));
        b.add_css_class("flat");
        let (weak, pop2) = (ui.clone(), pop.clone());
        b.connect_clicked(move |_| {
            pop2.popdown();
            if let Some(ui) = weak.upgrade() {
                glib::idle_add_local_once(move || ui.swatches_changed(|s| s.active = name.to_string()));
            }
        });
        list.append(&b);
    }
    if active == crate::swatches::MINE && has_mine {
        list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let b = gtk::Button::with_label("Remove this color from My colors");
        b.add_css_class("flat");
        let (weak, pop2, current) = (ui.clone(), pop.clone(), current.clone());
        b.connect_clicked(move |_| {
            pop2.popdown();
            let c = from_rgba(&current.rgba());
            if let Some(ui) = weak.upgrade() {
                glib::idle_add_local_once(move || ui.swatches_changed(|s| s.remove_mine(c)));
            }
        });
        list.append(&b);
    }
    pop.set_child(Some(&list));
    menu.set_popover(Some(&pop));
    menu
}

/// Rings and ticks the swatch matching `color`, clearing the others.
fn mark_swatch(buttons: &[(Color, gtk::Button)], color: Color) {
    for (swatch, b) in buttons {
        if *swatch == color.with_alpha(255) {
            b.add_css_class("blitzer-swatch-active");
            b.set_icon_name("object-select-symbolic");
        } else {
            b.remove_css_class("blitzer-swatch-active");
            b.set_child(None::<&gtk::Widget>);
        }
    }
}

fn color_button(color: Color, alpha: bool, ui: &Weak<Ui>, field: &'static str, apply: impl Fn(&mut Layer, Color) + 'static) -> gtk::ColorDialogButton {
    let dialog = gtk::ColorDialog::new();
    dialog.set_with_alpha(alpha);
    let button = gtk::ColorDialogButton::new(Some(dialog));
    button.set_rgba(&to_rgba(color));
    button.set_valign(gtk::Align::Center);
    let ui = ui.clone();
    button.connect_rgba_notify(move |b| {
        let c = from_rgba(&b.rgba());
        commit(&ui, field, |l| apply(l, c));
    });
    button
}

fn to_rgba(c: Color) -> gtk::gdk::RGBA {
    gtk::gdk::RGBA::new(c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, c.a as f32 / 255.0)
}

fn from_rgba(c: &gtk::gdk::RGBA) -> Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(q(c.red()), q(c.green()), q(c.blue()), q(c.alpha()))
}
