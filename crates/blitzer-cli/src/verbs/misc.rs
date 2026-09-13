use crate::Ctx;
use blitzer_core::theme::Palette;
use blitzer_core::{Error, Result};
use clap::CommandFactory;
use std::path::{Path, PathBuf};

pub fn theme(ctx: &Ctx) -> Result<()> {
    let p = Palette::load();
    ctx.ok("theme", serde_json::to_value(&p)?, |v| {
        let mut s = format!("source: {}  light: {}\n", v["source"].as_str().unwrap_or(""), v["is_light"]);
        for k in ["background", "foreground", "accent", "selection", "red", "green", "yellow", "blue", "magenta", "cyan"] {
            let c = &v[k];
            s.push_str(&format!("{k:<11} #{:02x}{:02x}{:02x}\n", c["r"].as_u64().unwrap_or(0), c["g"].as_u64().unwrap_or(0), c["b"].as_u64().unwrap_or(0)));
        }
        s.trim_end().to_string()
    });
    Ok(())
}

pub fn doctor(ctx: &Ctx) -> Result<()> {
    let d = blitzer_core::tools::doctor();
    let features = serde_json::json!({
        "ocr": cfg!(feature = "ocr"),
        "redact": cfg!(feature = "redact"),
        "scroll": cfg!(feature = "scroll"),
    });
    let mut v = serde_json::to_value(&d)?;
    v["features"] = features;
    v["version"] = env!("CARGO_PKG_VERSION").into();
    ctx.ok("doctor", v, |v| {
        let mut s = format!(
            "blitzer {}  wayland: {}  hyprland: {}  theme: {}\nfeatures: ocr={} redact={} scroll={}\n",
            v["version"].as_str().unwrap_or(""),
            v["wayland"],
            v["hyprland"],
            v["theme_dir"].as_str().unwrap_or("(none)"),
            v["features"]["ocr"],
            v["features"]["redact"],
            v["features"]["scroll"]
        );
        for t in v["tools"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let found = t["found"].as_bool() == Some(true);
            s.push_str(&format!(
                "  [{}] {:<26} {}{}\n",
                if found {
                    "ok"
                } else if t["required"].as_bool() == Some(true) {
                    "!!"
                } else {
                    "--"
                },
                t["name"].as_str().unwrap_or(""),
                t["role"].as_str().unwrap_or(""),
                if found { String::new() } else { String::from("  (missing)") }
            ));
        }
        s.push_str(&format!("  [{}] ydotoold socket (experimental scrolling capture)", if v["ydotoold_socket"].as_bool() == Some(true) { "ok" } else { "--" }));
        s
    });
    Ok(())
}

/// Entries for walker / omarchy-menu. Text is intentionally terse.
pub fn menu_entries(ctx: &Ctx) -> Result<()> {
    let entries = vec![
        ("Screenshot region", "blitzer capture region"),
        ("Screenshot window", "blitzer capture window"),
        ("Screenshot output", "blitzer capture output"),
        ("Screenshot → edit", "blitzer capture region --edit"),
        ("Screenshot → pin", "blitzer capture region --pin"),
        ("Grab text (OCR)", "blitzer ocr region --copy"),
        ("Record region", "blitzer record start region"),
        ("Record output", "blitzer record start output"),
        ("Record region + audio", "blitzer record start region --audio both"),
        ("Record GIF", "blitzer record start region --gif"),
        ("Stop recording", "blitzer record stop"),
        ("Pause/resume recording", "blitzer record pause"),
        ("Edit last capture", "blitzer edit"),
        ("History", "blitzer history --gui"),
    ];
    let v: Vec<serde_json::Value> = entries.iter().map(|(l, c)| serde_json::json!({"label": l, "exec": c})).collect();
    ctx.ok("menu-entries", serde_json::json!({"entries": v}), |v| {
        v["entries"].as_array().unwrap().iter().map(|e| format!("{}\t{}", e["label"].as_str().unwrap_or(""), e["exec"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")
    });
    Ok(())
}

/// Shell completion script on stdout: `blitzer completions zsh > _blitzer`.
pub fn completions(shell: clap_complete::Shell) -> Result<()> {
    let mut cmd = crate::Cli::command();
    clap_complete::generate(shell, &mut cmd, "blitzer", &mut std::io::stdout());
    Ok(())
}

/// Writes `blitzer.1` plus `blitzer-<verb>.1` for every subcommand.
pub fn man(ctx: &Ctx, dir: PathBuf) -> Result<()> {
    let cmd = crate::Cli::command();
    let mut written = vec![];
    if ctx.dry_run {
        let mut names = vec!["blitzer.1".to_string()];
        names.extend(cmd.get_subcommands().map(|s| format!("blitzer-{}.1", s.get_name())));
        ctx.plan("man", serde_json::json!({ "dir": dir, "pages": names }), &[format!("write {} man pages to {}", names.len(), dir.display())]);
        return Ok(());
    }
    blitzer_core::paths::ensure_dir(&dir)?;
    write_page(&dir, "blitzer.1", &cmd, &mut written)?;
    for sub in cmd.get_subcommands() {
        let name = format!("blitzer-{}.1", sub.get_name());
        // A subcommand page needs the binary name in its header, or man shows
        // just the verb (`capture(1)`), which collides with unrelated pages.
        // clap wants a 'static name; this runs once per process, so leaking a
        // handful of short strings is cheaper than threading lifetimes through.
        let page = sub.clone().name(&*format!("blitzer-{}", sub.get_name()).leak());
        write_page(&dir, &name, &page, &mut written)?;
    }
    ctx.ok("man", serde_json::json!({ "dir": dir, "pages": written }), |v| format!("wrote {} man pages to {}", v["pages"].as_array().map(|a| a.len()).unwrap_or(0), v["dir"].as_str().unwrap_or("")));
    Ok(())
}

fn write_page(dir: &Path, name: &str, cmd: &clap::Command, written: &mut Vec<String>) -> Result<()> {
    let mut buf = vec![];
    clap_mangen::Man::new(cmd.clone()).section("1").manual("blitzer manual").render(&mut buf).map_err(|e| Error::Other(anyhow::anyhow!("render {name}: {e}")))?;
    let path = dir.join(name);
    std::fs::write(&path, buf).map_err(|e| Error::io(&path, e))?;
    written.push(name.to_string());
    Ok(())
}
