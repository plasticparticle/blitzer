//! Desktop notifications in Omarchy's style.
//!
//! Omarchy's own capture scripts call `notify-send` with a Nerd Font glyph
//! followed by four spaces in the summary. `omarchy-notification-send` wraps
//! the same convention, but Omarchy 4 rewrote the tool and changed its
//! argument shape; [`Style`] covers both.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Camera glyph (nf-md-camera). Falls back gracefully on fonts without it.
pub const GLYPH_CAMERA: &str = "\u{f0100}";
/// Record glyph (nf-md-record-rec).
pub const GLYPH_RECORD: &str = "\u{f0efc}";
/// Text glyph (nf-md-text-recognition).
pub const GLYPH_TEXT: &str = "\u{f0d11}";

const BIN: &str = "omarchy-notification-send";

/// Argument shape of the installed `omarchy-notification-send`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// Omarchy 4 and later: the glyph moved to `-g`, `-a` became
    /// `--app-name`, and a preview image is `--image` rather than `-i`.
    /// Unrecognised options are a hard error there, so the legacy form does
    /// not merely degrade — every notification exits 1.
    Modern,
    /// Pre-4: `<glyph> <headline> [description]` followed by notify-send
    /// options, which it forwarded.
    Legacy,
}

/// Probes the installed tool once per process. Running it with no arguments
/// prints its usage and exits without notifying, so the probe is free of side
/// effects. `--help` is not an option on either version.
fn style() -> Style {
    static STYLE: OnceLock<Style> = OnceLock::new();
    *STYLE.get_or_init(|| {
        let usage = match Command::new(BIN).output() {
            Ok(o) => String::from_utf8_lossy(&o.stderr).into_owned() + &String::from_utf8_lossy(&o.stdout),
            Err(_) => return Style::Legacy,
        };
        if usage.contains("--app-name") || usage.contains("-g <glyph>") {
            Style::Modern
        } else {
            Style::Legacy
        }
    })
}

/// A button on the notification. Clicking the card runs it too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub label: String,
    /// The program and its fixed words.
    pub argv: Vec<String>,
    /// Data appended to `argv` (a file path). Omarchy 4 keeps it apart from
    /// the words so it can never be read as an option of its own.
    pub with: Vec<String>,
}

impl Action {
    /// "Edit": `blitzer edit --editor <editor> <file>`.
    pub fn edit(editor: &str, file: &Path) -> Action {
        let blitzer = std::env::current_exe().ok().filter(|p| p.file_name().is_some_and(|n| n == "blitzer")).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "blitzer".into());
        Action { label: "Edit".into(), argv: vec![blitzer, "edit".into(), "--editor".into(), editor.to_string()], with: vec![file.to_string_lossy().into_owned()] }
    }
}

fn omarchy_args(style: Style, glyph: &str, headline: &str, body: Option<&str>, image: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    match style {
        Style::Modern => {
            a.extend(["-g".into(), glyph.to_string(), "--app-name".into(), "blitzer".into(), "-t".into(), "5000".into()]);
            if let Some(img) = image {
                a.push("--image".into());
                a.push(img.to_string_lossy().into_owned());
            }
            // Positionals last, and never an empty description: the parser
            // treats a third positional as an option and fails.
            a.push(headline.to_string());
            if let Some(b) = body.filter(|b| !b.is_empty()) {
                a.push(b.to_string());
            }
        }
        Style::Legacy => {
            a.extend([glyph.to_string(), headline.to_string(), body.unwrap_or("").to_string(), "-a".into(), "blitzer".into(), "-t".into(), "5000".into()]);
            if let Some(img) = image {
                a.push("-i".into());
                a.push(img.to_string_lossy().into_owned());
            }
        }
    }
    a
}

fn notify_send_args(glyph: &str, headline: &str, body: Option<&str>, image: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = vec!["-a".into(), "blitzer".into(), "-t".into(), "5000".into()];
    if let Some(img) = image {
        a.push("-i".into());
        a.push(img.to_string_lossy().into_owned());
    }
    a.push(format!("{glyph}    {headline}"));
    if let Some(b) = body {
        a.push(b.to_string());
    }
    a
}

/// Fire-and-forget notification.
pub fn notify(summary: &str, body: Option<&str>, image: Option<&Path>) {
    notify_glyph(GLYPH_CAMERA, summary, body, image)
}

/// Fire-and-forget notification whose click (and button) runs `action`.
///
/// Omarchy 4's notifier stores the action in the notification and runs it
/// itself, so this returns at once. `notify-send` (and the pre-4 wrapper,
/// which forwarded its options) only reports the click to a process that
/// waits for it, so that case waits in a detached `sh`, as Omarchy's own
/// pre-4 screenshot script did.
pub fn notify_action(headline: &str, body: Option<&str>, image: Option<&Path>, action: &Action) {
    let Some((bin, args)) = command_for(GLYPH_CAMERA, headline, body, image) else { return };
    let mut cmd = if bin == BIN && style() == Style::Modern {
        let mut c = Command::new(bin);
        c.args(&args).args(modern_action_args(action));
        c
    } else {
        waiting_command(bin, &args, action)
    };
    log::debug!("notify: {cmd:?}");
    let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// `--action <label> <words…> --with <data…>`; it has to come last.
fn modern_action_args(action: &Action) -> Vec<String> {
    let mut a = vec!["--action".to_string(), action.label.clone()];
    a.extend(action.argv.iter().cloned());
    if !action.with.is_empty() {
        a.push("--with".into());
        a.extend(action.with.iter().cloned());
    }
    a
}

/// The `sh` that shows the notification with a default action, waits for it,
/// and runs the action when it was clicked. Every value travels as an
/// argument: `$1` is the number of action words, then the action, then the
/// notifier's argv. `eval` only ever sees `"${N}"` references built here,
/// never the values themselves.
const WAIT_SCRIPT: &str = r#"k=$1; shift
act=""; i=1; while [ "$i" -le "$k" ]; do act="$act \"\${$i}\""; i=$((i+1)); done
cmd=""; while [ "$i" -le "$#" ]; do cmd="$cmd \"\${$i}\""; i=$((i+1)); done
r=$(eval "$cmd -A default=Edit") || exit 0
[ "$r" = default ] || exit 0
eval "exec $act""#;

fn waiting_args(bin: &str, args: &[String], action: &Action) -> Vec<String> {
    let words: Vec<String> = action.argv.iter().chain(&action.with).cloned().collect();
    let mut a = vec!["-c".to_string(), WAIT_SCRIPT.to_string(), "sh".into(), words.len().to_string()];
    a.extend(words);
    a.push(bin.to_string());
    a.extend(args.iter().cloned());
    a
}

fn waiting_command(bin: &str, args: &[String], action: &Action) -> Command {
    let mut c = Command::new("sh");
    c.args(waiting_args(bin, args, action));
    c
}

pub fn notify_glyph(glyph: &str, headline: &str, body: Option<&str>, image: Option<&Path>) {
    let (bin, args) = match command_for(glyph, headline, body, image) {
        Some(v) => v,
        None => return,
    };
    log::debug!("notify: {bin} {args:?}");
    let _ = Command::new(bin).args(&args).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// The notification command that would be run, or `None` when neither tool is
/// installed. `doctor` uses this to check the call for real.
pub fn command_for(glyph: &str, headline: &str, body: Option<&str>, image: Option<&Path>) -> Option<(&'static str, Vec<String>)> {
    if crate::tools::which(BIN).is_some() {
        Some((BIN, omarchy_args(style(), glyph, headline, body, image)))
    } else if crate::tools::which("notify-send").is_some() {
        Some(("notify-send", notify_send_args(glyph, headline, body, image)))
    } else {
        None
    }
}

/// Name of the detected interface, for diagnostics.
pub fn style_name() -> &'static str {
    match style() {
        Style::Modern => "omarchy 4 style",
        Style::Legacy => "legacy style",
    }
}

/// Sends a real notification and waits for the result, so `doctor` can tell a
/// working notifier from one that rejects our arguments. This is the check
/// that was missing: the tool was present, on PATH, and failing every call.
pub fn self_test() -> std::result::Result<String, String> {
    let Some((bin, args)) = command_for(GLYPH_CAMERA, "blitzer", Some("notifications are working"), None) else {
        return Err("neither omarchy-notification-send nor notify-send is installed".into());
    };
    let out = Command::new(bin).args(&args).output().map_err(|e| format!("{bin}: {e}"))?;
    if out.status.success() {
        Ok(if bin == BIN { format!("{bin}, {}", style_name()) } else { bin.to_string() })
    } else {
        let why = String::from_utf8_lossy(&out.stderr);
        Err(format!("{bin} exited {}: {}", out.status.code().unwrap_or(-1), why.lines().next().unwrap_or("").trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_puts_the_glyph_in_an_option_and_positionals_last() {
        let a = omarchy_args(Style::Modern, "G", "Geblitzt.", Some("shot.png"), Some(Path::new("/tmp/shot.png")));
        assert_eq!(a, ["-g", "G", "--app-name", "blitzer", "-t", "5000", "--image", "/tmp/shot.png", "Geblitzt.", "shot.png"]);
        // An empty description would be read as an option and rejected.
        let a = omarchy_args(Style::Modern, "G", "Geblitzt.", Some(""), None);
        assert_eq!(a, ["-g", "G", "--app-name", "blitzer", "-t", "5000", "Geblitzt."]);
        assert_eq!(omarchy_args(Style::Modern, "G", "H", None, None).last().unwrap(), "H");
    }

    #[test]
    fn legacy_keeps_the_old_positional_shape() {
        let a = omarchy_args(Style::Legacy, "G", "Geblitzt.", Some("shot.png"), Some(Path::new("/tmp/shot.png")));
        assert_eq!(a, ["G", "Geblitzt.", "shot.png", "-a", "blitzer", "-t", "5000", "-i", "/tmp/shot.png"]);
    }

    #[test]
    fn notify_send_folds_the_glyph_into_the_summary() {
        let a = notify_send_args("G", "Geblitzt.", None, None);
        assert_eq!(a, ["-a", "blitzer", "-t", "5000", "G    Geblitzt."]);
    }

    fn action() -> Action {
        Action { label: "Edit".into(), argv: vec!["printf".into(), "%s|".into(), "a b".into(), "$(echo no)".into()], with: vec!["/tmp/it's here.png".into()] }
    }

    #[test]
    fn modern_action_goes_last_with_the_file_after_with() {
        let a = modern_action_args(&Action::edit("internal", Path::new("/p/shot.png")));
        assert_eq!(a[..2], ["--action", "Edit"]);
        assert_eq!(a[3..], ["edit", "--editor", "internal", "--with", "/p/shot.png"]);
    }

    /// The legacy path really waits, runs the action only on "default", and
    /// passes every value through untouched.
    #[test]
    fn waiting_script_runs_the_action_when_clicked() {
        let run = |reply: &str| {
            let notifier = ["-c".to_string(), format!("echo {reply}"), "n".into()];
            let out = Command::new("sh").args(waiting_args("sh", &notifier, &action())).output().unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(run("default"), "a b|$(echo no)|/tmp/it's here.png|");
        assert_eq!(run("dismissed"), "");
    }
}
