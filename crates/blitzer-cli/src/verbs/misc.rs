use crate::Ctx;
use blitzer_core::theme::Palette;
use blitzer_core::Result;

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
        s.push_str(&format!("  [{}] ydotoold socket (experimental scrolling capture)\n", if v["ydotoold_socket"].as_bool() == Some(true) { "ok" } else { "--" }));
        // Tools above are only located; these were exercised.
        s.push_str("integrations:\n");
        for c in v["checks"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let mark = match (c["ok"].as_bool() == Some(true), c["skipped"].as_bool() == Some(true)) {
                (_, true) => "--",
                (true, _) => "ok",
                (false, _) => "!!",
            };
            s.push_str(&format!("  [{}] {:<26} {}\n", mark, c["name"].as_str().unwrap_or(""), c["detail"].as_str().unwrap_or("")));
        }
        let failed = v["checks"].as_array().map(|a| a.iter().filter(|c| c["ok"].as_bool() == Some(false)).count()).unwrap_or(0);
        if failed > 0 {
            let total = v["checks"].as_array().map(|a| a.len()).unwrap_or(0);
            s.push_str(&format!("\n{failed} of {total} integrations failed. blitzer keeps working without them, and nothing else reports it."));
        }
        s.trim_end().to_string()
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
        ("History", "blitzer history"),
    ];
    let v: Vec<serde_json::Value> = entries.iter().map(|(l, c)| serde_json::json!({"label": l, "exec": c})).collect();
    ctx.ok("menu-entries", serde_json::json!({"entries": v}), |v| {
        v["entries"].as_array().unwrap().iter().map(|e| format!("{}\t{}", e["label"].as_str().unwrap_or(""), e["exec"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")
    });
    Ok(())
}
