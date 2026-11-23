//! The "Copy text" tool: drag over text in the screenshot (or click for all
//! of it), tesseract reads it in the background, and the text goes to the
//! clipboard. The sidebar picks the languages and installs missing ones.

use crate::window::Ui;
use adw::prelude::*;
use blitzer_annotate::RectF;
use blitzer_core::ocr;
use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use std::rc::{Rc, Weak};

/// What a finished recognition hands back to the main thread.
struct Outcome {
    text: String,
    words: Vec<RectF>,
    /// Requested languages whose data is not installed.
    missing: Vec<String>,
    copied: Result<(), String>,
}

/// Recognises the text under `area` (`None`: the whole image) and copies it.
pub fn run(ui: &Rc<Ui>, area: Option<RectF>) {
    if ui.view.borrow().ocr_busy {
        return;
    }
    let (input, engine, lang) = {
        let st = ui.state.borrow();
        (st.ocr_input(area), st.config.ocr.engine.clone(), st.config.ocr.lang.clone())
    };
    let input = match input {
        Ok(i) => i,
        Err(e) => {
            ui.view.borrow_mut().ocr_preview = None;
            ui.toast(&format!("Cannot read text: {e}"));
            ui.area.queue_draw();
            return;
        }
    };
    {
        let mut view = ui.view.borrow_mut();
        view.ocr_busy = true;
        view.ocr_words.clear();
    }
    ui.area.queue_draw();
    let weak = Rc::downgrade(ui);
    glib::spawn_future_local(async move {
        let job = input.clone();
        let result = gio::spawn_blocking(move || -> Result<Outcome, String> {
            let (_, missing) = ocr::usable_lang(&lang, &ocr::installed_langs(&engine));
            let res = ocr::recognize(&engine, &job.path, &lang);
            let _ = std::fs::remove_file(&job.path);
            let res = res.map_err(|e| e.to_string())?;
            let words = res.words.iter().map(|w| job.to_source(w.rect)).collect();
            let copied = if res.is_empty() { Ok(()) } else { blitzer_core::clipboard::copy_text(&res.text).map_err(|e| e.to_string()) };
            Ok(Outcome { text: res.text, words, missing, copied })
        })
        .await;
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut view = ui.view.borrow_mut();
            view.ocr_busy = false;
            view.ocr_preview = None;
        }
        match result {
            Ok(Ok(out)) => {
                let hint = if out.missing.is_empty() { String::new() } else { format!(" ({} not installed: switch it on in the sidebar)", names(&out.missing)) };
                if out.text.trim().is_empty() {
                    ui.toast(&format!("No text found{hint}"));
                } else if let Err(e) = out.copied {
                    ui.toast(&format!("Text found, but not copied: {e}"));
                } else {
                    ui.toast(&format!("Copied “{}”{hint}", preview(&out.text)));
                }
                ui.view.borrow_mut().ocr_words = out.words;
            }
            Ok(Err(e)) => ui.toast(&format!("Text recognition failed: {e}")),
            Err(_) => ui.toast("Text recognition failed"),
        }
        ui.area.queue_draw();
    });
}

/// The first line of `text`, shortened for a toast.
fn preview(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let short: String = first.chars().take(40).collect();
    let more = first.chars().count() > 40 || text.trim().lines().count() > 1;
    if more {
        format!("{short}…")
    } else {
        short
    }
}

/// The expander's subtitle: the languages in use, and any configured one
/// that is missing.
fn summary(lang: &str, installed: &[String]) -> String {
    let (used, missing) = ocr::usable_lang(lang, installed);
    let mut s = names(&used.split('+').collect::<Vec<_>>());
    if !missing.is_empty() {
        s.push_str(&format!(" · not installed: {}", names(&missing)));
    }
    s
}

/// Display names for tesseract codes.
fn names(codes: &[impl AsRef<str>]) -> String {
    codes.iter().map(|c| name(c.as_ref())).collect::<Vec<_>>().join(", ")
}

fn name(code: &str) -> String {
    ocr::LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, n)| n.to_string()).unwrap_or_else(|| code.to_string())
}

// ----- sidebar -------------------------------------------------------------

/// The language switches: one per offered language plus any other one that
/// is installed. Switching on a language that is not installed installs it
/// through the package manager (pkexec asks for the password).
pub fn languages_group(ui: &Weak<Ui>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("Languages");
    let Some(strong) = ui.upgrade() else { return group };
    let (engine, lang) = {
        let st = strong.state.borrow();
        (st.config.ocr.engine.clone(), st.config.ocr.lang.clone())
    };
    let installed = ocr::installed_langs(&engine);
    group.set_description(Some(if installed.is_empty() {
        "Text recognition (tesseract) is not installed. Switching a language on installs it."
    } else {
        "Text is read in every language switched on. Switching on one that is not installed installs it."
    }));

    let expander = adw::ExpanderRow::new();
    expander.set_title("Recognise");
    expander.set_subtitle(&summary(&lang, &installed));
    let mut codes: Vec<String> = ocr::LANGUAGES.iter().map(|(c, _)| c.to_string()).collect();
    codes.extend(installed.iter().filter(|c| !codes.contains(c)).cloned().collect::<Vec<_>>());
    for code in codes {
        let row = adw::SwitchRow::new();
        row.set_title(&name(&code));
        if !installed.contains(&code) {
            row.set_subtitle("Not installed");
        }
        // A language asked for but not installed shows off: switching it on
        // is what installs it.
        let usable = installed.is_empty() || installed.contains(&code);
        row.set_active(usable && lang.split('+').any(|c| c == code));
        let (ui, expander_ref) = (ui.clone(), expander.downgrade());
        row.connect_active_notify(move |row| {
            let (Some(ui), Some(expander)) = (ui.upgrade(), expander_ref.upgrade()) else { return };
            if ui.syncing.get() {
                return;
            }
            toggled(&ui, &expander, row, &code);
        });
        expander.add_row(&row);
    }
    group.add(&expander);
    group
}

fn toggled(ui: &Rc<Ui>, expander: &adw::ExpanderRow, row: &adw::SwitchRow, code: &str) {
    let (engine, lang) = {
        let st = ui.state.borrow();
        (st.config.ocr.engine.clone(), st.config.ocr.lang.clone())
    };
    let mut codes: Vec<String> = lang.split('+').filter(|c| !c.is_empty()).map(str::to_string).collect();
    if !row.is_active() {
        codes.retain(|c| c != code);
        let installed = ocr::installed_langs(&engine);
        if codes.is_empty() || (!installed.is_empty() && !codes.iter().any(|c| installed.contains(c))) {
            revert(ui, row, true);
            ui.toast("At least one language stays on");
            return;
        }
        save(ui, expander, &codes);
        return;
    }
    if ocr::installed_langs(&engine).iter().any(|c| c == code) {
        codes.push(code.to_string());
        save(ui, expander, &codes);
        return;
    }
    let Some(argv) = ocr::install_command(&[code]) else {
        revert(ui, row, false);
        ui.toast(&format!("Install the tesseract data for {} with your package manager", name(code)));
        return;
    };
    row.set_sensitive(false);
    row.set_subtitle("Installing…");
    let (weak, row_ref, exp_ref, code) = (Rc::downgrade(ui), row.downgrade(), expander.downgrade(), code.to_string());
    glib::spawn_future_local(async move {
        let probe = engine.clone();
        let code_job = code.clone();
        let ok = gio::spawn_blocking(move || {
            let ran = std::process::Command::new(&argv[0]).args(&argv[1..]).stdin(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
            ran && ocr::installed_langs(&probe).contains(&code_job)
        })
        .await
        .unwrap_or(false);
        let (Some(ui), Some(row), Some(expander)) = (weak.upgrade(), row_ref.upgrade(), exp_ref.upgrade()) else { return };
        row.set_sensitive(true);
        if ok {
            row.set_subtitle("");
            let lang = ui.state.borrow().config.ocr.lang.clone();
            let mut codes: Vec<String> = lang.split('+').filter(|c| !c.is_empty()).map(str::to_string).collect();
            if !codes.contains(&code) {
                codes.push(code.clone());
            }
            save(&ui, &expander, &codes);
            ui.toast(&format!("{} installed", name(&code)));
        } else {
            row.set_subtitle("Not installed");
            revert(&ui, &row, false);
            ui.toast(&format!("{} was not installed", name(&code)));
        }
    });
}

/// Puts a switch back without running its handler again.
fn revert(ui: &Ui, row: &adw::SwitchRow, active: bool) {
    ui.syncing.set(true);
    row.set_active(active);
    ui.syncing.set(false);
}

/// Writes `[ocr] lang` to the config file, which the `blitzer ocr` key
/// binding reads too, and keeps the editor's copy in step.
fn save(ui: &Ui, expander: &adw::ExpanderRow, codes: &[String]) {
    let lang = codes.join("+");
    match blitzer_core::config::Config::set_ocr_lang(&blitzer_core::paths::config_file(), &lang) {
        Ok(()) => {
            let installed = ocr::installed_langs(&ui.state.borrow().config.ocr.engine);
            expander.set_subtitle(&summary(&lang, &installed));
            ui.state.borrow_mut().config.ocr.lang = lang;
        }
        Err(e) => ui.toast(&format!("Could not save the languages: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_show_the_start_of_the_text() {
        assert_eq!(preview("Hello"), "Hello");
        assert_eq!(preview("\n  Hello  \nworld"), "Hello…");
        assert_eq!(preview(&"x".repeat(50)), format!("{}…", "x".repeat(40)));
    }

    #[test]
    fn languages_are_named_in_their_own_language() {
        assert_eq!(names(&["deu", "eng"]), "Deutsch, English");
        assert_eq!(summary("deu+eng", &["eng".to_string()]), "English · not installed: Deutsch");
        assert_eq!(summary("deu+eng", &["eng".to_string(), "deu".to_string()]), "Deutsch, English");
        assert_eq!(name("xyz"), "xyz");
    }
}
