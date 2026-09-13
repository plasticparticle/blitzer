//! Pluggable sharing: a user-configured upload command.

use crate::error::{Error, Result};
use std::path::Path;
use std::process::Command;

/// Runs `command` with `{file}` substituted. The command must print a URL on
/// stdout; the first non-empty line is returned.
pub fn share(command: &str, file: &Path) -> Result<String> {
    let cmd = command.replace("{file}", &shell_quote(&file.to_string_lossy()));
    let out = crate::tools::run_cmd("share-command", Command::new("sh").arg("-c").arg(&cmd), None)?;
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("share command printed no URL")))
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
