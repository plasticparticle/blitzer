use crate::Ctx;
use blitzer_core::history::HistoryDb;
use blitzer_core::{Error, Result};
use clap::Args as ClapArgs;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// list | last | show ID | search QUERY… | tag ID TAG | untag ID TAG | rm ID | open ID | prune
    pub words: Vec<String>,
    #[arg(long, short = 'n', default_value_t = 20)]
    pub limit: u32,
    /// With `rm`: also delete the file(s) from disk.
    #[arg(long)]
    pub delete_file: bool,
    /// Open the thumbnail gallery instead of printing to stdout.
    #[arg(long)]
    pub gui: bool,
}

fn id_arg(words: &[String], i: usize) -> Result<i64> {
    words.get(i).and_then(|s| s.parse().ok()).ok_or_else(|| Error::Usage("expected a numeric history id".into()))
}

fn fmt_entry(e: &serde_json::Value) -> String {
    let ts = e["created_at"].as_i64().unwrap_or(0);
    let when = chrono::DateTime::from_timestamp(ts, 0).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
    let tags = e["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str()).collect::<Vec<_>>().join(",")).unwrap_or_default();
    format!(
        "{:>5}  {}  {:<5} {}x{}  {}{}{}",
        e["id"],
        when,
        e["kind"].as_str().unwrap_or(""),
        e["width"],
        e["height"],
        e["path"].as_str().unwrap_or(""),
        if tags.is_empty() { String::new() } else { format!("  [{tags}]") },
        if e["exists"].as_bool() == Some(false) { "  (missing)" } else { "" }
    )
}

pub fn run(ctx: &Ctx, a: Args) -> Result<()> {
    if a.gui {
        return gallery(ctx);
    }
    let sub = a.words.first().map(String::as_str).unwrap_or("list");
    if ctx.dry_run {
        ctx.plan("history", serde_json::json!({"subcommand": sub, "args": a.words}), &[format!("open {}", blitzer_core::paths::history_db().display())]);
        return Ok(());
    }
    let db = HistoryDb::open_default()?;
    match sub {
        "list" => {
            let v = db.list(a.limit)?;
            ctx.ok("history", serde_json::json!({"entries": v}), |v| v["entries"].as_array().unwrap().iter().map(fmt_entry).collect::<Vec<_>>().join("\n"));
        }
        "last" => {
            let e = db.last()?.ok_or_else(|| Error::Usage("history is empty".into()))?;
            ctx.ok("history", serde_json::to_value(&e)?, |v| v["path"].as_str().unwrap_or("").to_string());
        }
        "show" => {
            let e = db.get(id_arg(&a.words, 1)?)?.ok_or_else(|| Error::Usage("no such id".into()))?;
            ctx.ok("history", serde_json::to_value(&e)?, |v| serde_json::to_string_pretty(v).unwrap_or_default());
        }
        "search" => {
            let q = a.words[1..].join(" ");
            if q.is_empty() {
                return Err(Error::Usage("search needs a query".into()));
            }
            let v = db.search(&q, a.limit)?;
            ctx.ok("history", serde_json::json!({"query": q, "entries": v}), |v| v["entries"].as_array().unwrap().iter().map(fmt_entry).collect::<Vec<_>>().join("\n"));
        }
        "tag" | "untag" => {
            let id = id_arg(&a.words, 1)?;
            let tag = a.words.get(2).ok_or_else(|| Error::Usage("expected: tag ID TAG".into()))?;
            if sub == "tag" {
                db.tag(id, tag)?
            } else {
                db.untag(id, tag)?
            }
            ctx.ok("history", serde_json::json!({"id": id, "tag": tag, "action": sub}), |_| String::new());
        }
        "rm" | "remove" | "delete" => {
            let id = id_arg(&a.words, 1)?;
            let removed = db.remove(id, a.delete_file)?;
            ctx.ok("history", serde_json::json!({"id": id, "removed": removed, "file_deleted": a.delete_file && removed}), |v| {
                if v["removed"].as_bool() == Some(true) {
                    "removed".into()
                } else {
                    "no such id".into()
                }
            });
        }
        "open" | "edit" => {
            let e = db.get(id_arg(&a.words, 1)?)?.ok_or_else(|| Error::Usage("no such id".into()))?;
            let target = e.blitz_path.clone().filter(|p| p.exists()).unwrap_or(e.path.clone());
            blitzer_core::capture::open_editor(&ctx.cfg.capture.editor, &target)?;
            ctx.ok("history", serde_json::json!({"id": e.id, "opened": target}), |_| String::new());
        }
        "prune" => {
            let n = db.prune(ctx.cfg.history.max_entries)?;
            ctx.ok("history", serde_json::json!({"pruned": n}), |v| format!("pruned {}", v["pruned"]));
        }
        other => return Err(Error::Usage(format!("unknown history subcommand `{other}`"))),
    }
    Ok(())
}

/// Opens the editor's thumbnail gallery.
fn gallery(ctx: &Ctx) -> Result<()> {
    let bin = blitzer_core::tools::require_sibling("blitzer-editor", "build the workspace, or install the blitzer package")?;
    if ctx.dry_run {
        ctx.plan("history", serde_json::json!({ "bin": bin, "args": ["--gallery"] }), &[format!("{} --gallery", bin.display())]);
        return Ok(());
    }
    let child = std::process::Command::new(&bin)
        .arg("--gallery")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| Error::Other(anyhow::anyhow!("spawn gallery: {e}")))?;
    ctx.ok("history", serde_json::json!({ "gallery": true, "pid": child.id() }), |_| String::new());
    Ok(())
}
