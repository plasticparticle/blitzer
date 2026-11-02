//! Pluggable sharing: a user-configured upload command.

use crate::error::{Error, Result};
use std::path::Path;
use std::process::Command;

/// Builds the `sh -c` invocation for a `{file}` template.
///
/// The path is passed as a positional parameter and the placeholder becomes a
/// reference to it, rather than the quoted path being pasted into the
/// template. Substituting the text cannot be made safe, because only the
/// template knows the quoting context the placeholder sits in, and the
/// example shipped in config/default.toml puts it inside single quotes:
///
/// ```text
/// curl -s -F 'file=@{file}' https://0x0.st
/// ```
///
/// A quoted path dropped in there pairs its quotes off against the
/// template's own and leaves the path bare, so a filename containing `;`
/// ran as a command.
pub fn shell_command(template: &str, file: &Path) -> Command {
    let mut c = Command::new("sh");
    // $0 is a label for error messages; $1 is the file.
    c.arg("-c").arg(substitute(template)).arg("blitzer-share").arg(file);
    c
}

/// Replaces `{file}` with a reference to `$1` that is correct for the quoting
/// context it appears in: inside single quotes the quoting has to be closed
/// and reopened around it, inside double quotes `$1` already expands.
fn substitute(template: &str) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut rest = template;
    let (mut single, mut double) = (false, false);
    while let Some(i) = rest.find("{file}") {
        let (before, after) = rest.split_at(i);
        for ch in before.chars() {
            match ch {
                '\'' if !double => single = !single,
                '"' if !single => double = !double,
                _ => {}
            }
        }
        out.push_str(before);
        out.push_str(match (single, double) {
            (true, _) => "'\"$1\"'",
            (_, true) => "$1",
            _ => "\"$1\"",
        });
        rest = &after["{file}".len()..];
    }
    out.push_str(rest);
    out
}

/// Runs `command` with `{file}` substituted. The command must print a URL on
/// stdout; the first non-empty line is returned.
pub fn share(command: &str, file: &Path) -> Result<String> {
    let out = crate::tools::run_cmd("share-command", &mut shell_command(command, file), None)?;
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string).ok_or_else(|| Error::Other(anyhow::anyhow!("share command printed no URL")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_is_quoted_for_its_context() {
        assert_eq!(substitute("upload {file}"), r#"upload "$1""#);
        // The example in config/default.toml.
        assert_eq!(substitute("curl -s -F 'file=@{file}' https://0x0.st"), r#"curl -s -F 'file=@'"$1"'' https://0x0.st"#);
        // Already inside double quotes: $1 expands there.
        assert_eq!(substitute(r#"cmd "{file}""#), r#"cmd "$1""#);
        assert_eq!(substitute("a {file} b {file}"), r#"a "$1" b "$1""#);
        assert_eq!(substitute("no placeholder"), "no placeholder");
        // A single quote inside double quotes is literal, not a quote.
        assert_eq!(substitute(r#"echo "it's {file}""#), r#"echo "it's $1""#);
    }

    /// The whole point: a filename must never become a command.
    #[test]
    fn a_hostile_filename_stays_an_argument() {
        let hostile = Path::new("/tmp/a;echo PWNED;b.png");
        for template in ["printf %s {file}", "printf %s '{file}'", r#"printf %s "{file}""#] {
            let out = shell_command(template, hostile).output().expect("run");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert_eq!(stdout, "/tmp/a;echo PWNED;b.png", "template: {template}");
            assert!(!stdout.contains("PWNED\n"), "template: {template}");
        }
    }

    #[test]
    fn share_returns_the_first_non_empty_line() {
        let url = share("printf '\\n  https://example.test/x \\nnoise\\n'", Path::new("/tmp/x.png")).unwrap();
        assert_eq!(url, "https://example.test/x");
        assert!(share("true", Path::new("/tmp/x.png")).is_err(), "no URL printed");
    }
}
