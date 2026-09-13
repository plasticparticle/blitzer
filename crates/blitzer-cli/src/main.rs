//! `blitzer` — the thin CLI. Every verb supports `--json` and `--dry-run`.
//!
//! The CLI executes verbs in-process (so keybindings never depend on the
//! daemon) and, when the daemon is running, announces results to it over
//! D-Bus so third parties receive `CaptureDone` / `StateChanged` signals.

mod dbus_client;
mod verbs;

use blitzer_core::config::Config;
use blitzer_core::Error;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser, Debug)]
#[command(name = "blitzer", version, about = "Screenshot, annotation and screen recording for Omarchy/Hyprland", long_about = None)]
pub struct Cli {
    /// Machine-readable output on stdout (nothing else is printed there).
    #[arg(long, global = true)]
    pub json: bool,
    /// Print the plan and execute nothing with side effects.
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Config file (default: ~/.config/blitzer/config.toml).
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Apply a named `[[profile]]` from the config.
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,
    /// Suppress notifications and human output.
    #[arg(short, long, global = true)]
    pub quiet: bool,
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Take a screenshot (smart | region | pick | window | output | screen).
    Capture(verbs::capture::Args),
    /// Record the screen (start | stop | pause | resume | toggle | status).
    Record(verbs::record::Args),
    /// Open a capture or .blitz project in the editor (or export headless).
    Edit(verbs::edit::Args),
    /// Recognise text in a file or a fresh region capture.
    Ocr(verbs::ocr::Args),
    /// Browse the capture history.
    History(verbs::history::Args),
    /// Pin an image to the screen as a floating preview.
    Pin(verbs::pin::Args),
    /// Webcam picture-in-picture overlay (start | stop | toggle).
    Cam(verbs::cam::Args),
    /// Lossless video trim.
    Trim(verbs::trim::Args),
    /// Scrolling / full-page capture (experimental).
    Scroll(verbs::scroll::Args),
    /// Control the D-Bus daemon (run | status | stop).
    Daemon(verbs::daemon::Args),
    /// Print the palette derived from the active Omarchy theme.
    Theme,
    /// Check external tools and environment.
    Doctor,
    /// Config helpers (init | path | show).
    Config(verbs::config::Args),
    /// Emit menu entries for walker / omarchy-menu.
    MenuEntries,
    /// Print a shell completion script (bash | zsh | fish | elvish | powershell).
    Completions { shell: clap_complete::Shell },
    /// Write roff man pages for every verb into a directory (default: current).
    Man { dir: Option<PathBuf> },
}

pub struct Ctx {
    pub cfg: Config,
    pub json: bool,
    pub dry_run: bool,
    pub quiet: bool,
}

impl Ctx {
    /// Prints a success payload: JSON when requested, else a short human line.
    pub fn ok(&self, verb: &str, mut value: serde_json::Value, human: impl FnOnce(&serde_json::Value) -> String) {
        if self.json {
            if let serde_json::Value::Object(m) = &mut value {
                m.insert("ok".into(), true.into());
                m.insert("verb".into(), verb.into());
            }
            println!("{}", serde_json::to_string(&value).unwrap_or_default());
        } else if !self.quiet {
            let h = human(&value);
            if !h.is_empty() {
                println!("{h}");
            }
        }
    }

    pub fn plan(&self, verb: &str, plan: serde_json::Value, steps: &[String]) {
        if self.json {
            println!("{}", serde_json::json!({"ok": true, "verb": verb, "dry_run": true, "plan": plan}));
        } else {
            println!("dry-run: {verb}");
            for s in steps {
                println!("  - {s}");
            }
        }
    }
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().filter_or("BLITZER_LOG", "warn")).format_timestamp(None).init();
    let cli = Cli::parse();
    let verb = verb_name(&cli.cmd);
    let cfg = match load_config(&cli) {
        Ok(c) => c,
        Err(e) => return fail(cli.json, verb, &e),
    };
    let ctx = Ctx { cfg, json: cli.json, dry_run: cli.dry_run, quiet: cli.quiet };
    let r = match cli.cmd {
        Cmd::Capture(a) => verbs::capture::run(&ctx, a),
        Cmd::Record(a) => verbs::record::run(&ctx, a),
        Cmd::Edit(a) => verbs::edit::run(&ctx, a),
        Cmd::Ocr(a) => verbs::ocr::run(&ctx, a),
        Cmd::History(a) => verbs::history::run(&ctx, a),
        Cmd::Pin(a) => verbs::pin::run(&ctx, a),
        Cmd::Cam(a) => verbs::cam::run(&ctx, a),
        Cmd::Trim(a) => verbs::trim::run(&ctx, a),
        Cmd::Scroll(a) => verbs::scroll::run(&ctx, a),
        Cmd::Daemon(a) => verbs::daemon::run(&ctx, a),
        Cmd::Theme => verbs::misc::theme(&ctx),
        Cmd::Doctor => verbs::misc::doctor(&ctx),
        Cmd::Config(a) => verbs::config::run(&ctx, a),
        Cmd::MenuEntries => verbs::misc::menu_entries(&ctx),
        Cmd::Completions { shell } => verbs::misc::completions(shell),
        Cmd::Man { dir } => verbs::misc::man(&ctx, dir.unwrap_or_else(|| PathBuf::from("."))),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(cli.json, verb, &e),
    }
}

fn verb_name(c: &Cmd) -> &'static str {
    match c {
        Cmd::Capture(_) => "capture",
        Cmd::Record(_) => "record",
        Cmd::Edit(_) => "edit",
        Cmd::Ocr(_) => "ocr",
        Cmd::History(_) => "history",
        Cmd::Pin(_) => "pin",
        Cmd::Cam(_) => "cam",
        Cmd::Trim(_) => "trim",
        Cmd::Scroll(_) => "scroll",
        Cmd::Daemon(_) => "daemon",
        Cmd::Theme => "theme",
        Cmd::Doctor => "doctor",
        Cmd::Config(_) => "config",
        Cmd::MenuEntries => "menu-entries",
        Cmd::Completions { .. } => "completions",
        Cmd::Man { .. } => "man",
    }
}

fn load_config(cli: &Cli) -> blitzer_core::Result<Config> {
    let cfg = match &cli.config {
        Some(p) => Config::load(p)?,
        None => Config::load_default()?,
    };
    match &cli.profile {
        Some(name) => cfg.profile(name).ok_or_else(|| Error::Config(format!("no profile `{name}` in config"))),
        None => Ok(cfg),
    }
}

fn fail(json: bool, verb: &str, e: &Error) -> ExitCode {
    if json {
        println!("{}", serde_json::json!({"ok": false, "verb": verb, "error": e.to_json()}));
    } else {
        eprintln!("blitzer {verb}: {e}");
    }
    ExitCode::from(e.exit_code() as u8)
}
