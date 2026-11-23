//! OCR through the `tesseract` CLI (feature `ocr`).
//!
//! A subprocess rather than linking leptonica keeps the build free of C++
//! dependencies and lets the user swap engines via `ocr.engine`.

use crate::error::{Error, Result};
use crate::geometry::Rect;
use crate::tools;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub rect: Rect,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OcrResult {
    pub text: String,
    pub words: Vec<Word>,
    pub lang: String,
}

/// Language: explicit → `OMARCHY_OCR_LANGS` → config default.
pub fn resolve_lang(explicit: Option<&str>, configured: &str) -> String {
    explicit.map(str::to_string).or_else(|| std::env::var("OMARCHY_OCR_LANGS").ok().filter(|s| !s.is_empty())).unwrap_or_else(|| configured.to_string())
}

pub fn available(engine: &str) -> bool {
    tools::which(engine).is_some()
}

/// Languages offered for installation, as tesseract codes with their own
/// names. Any other installed code works too; this is only the menu.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("eng", "English"),
    ("deu", "Deutsch"),
    ("fra", "Français"),
    ("spa", "Español"),
    ("ita", "Italiano"),
    ("nld", "Nederlands"),
    ("por", "Português"),
    ("pol", "Polski"),
    ("ces", "Čeština"),
    ("swe", "Svenska"),
    ("dan", "Dansk"),
    ("nor", "Norsk"),
    ("fin", "Suomi"),
    ("tur", "Türkçe"),
    ("ell", "Ελληνικά"),
    ("rus", "Русский"),
    ("ukr", "Українська"),
    ("jpn", "日本語"),
    ("chi_sim", "中文 (简体)"),
    ("kor", "한국어"),
];

/// The language data tesseract has installed (`--list-langs`), without
/// `osd`, which is orientation detection rather than a language. Empty when
/// tesseract is missing or does not answer.
pub fn installed_langs(engine: &str) -> Vec<String> {
    let Ok(out) = Command::new(engine).arg("--list-langs").stdin(std::process::Stdio::null()).output() else { return vec![] };
    // tesseract 4 printed the list to stderr, 5 to stdout.
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    parse_list_langs(&text)
}

fn parse_list_langs(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("List of") && *l != "osd" && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .map(str::to_string)
        .collect()
}

/// The part of `requested` (`deu+eng`) that is installed, and the codes
/// that are not. tesseract would otherwise go on with what it has and
/// silently misread every character it lacks data for (ü as "if"). If none
/// is installed, the first installed language stands in, English if there.
/// An empty `installed` (unknown) leaves the request alone.
pub fn usable_lang(requested: &str, installed: &[String]) -> (String, Vec<String>) {
    if installed.is_empty() {
        return (requested.to_string(), vec![]);
    }
    let (have, missing): (Vec<&str>, Vec<&str>) = requested.split('+').filter(|c| !c.is_empty()).partition(|c| installed.iter().any(|i| i == c));
    let lang = if have.is_empty() { installed.iter().find(|i| *i == "eng").unwrap_or(&installed[0]).clone() } else { have.join("+") };
    (lang, missing.into_iter().map(str::to_string).collect())
}

/// The command that installs tesseract with the language data for `codes`,
/// through the system package manager and `pkexec` (which asks for the
/// password in a graphical dialog). `None` when the package manager is not
/// one blitzer knows the package names for.
pub fn install_command(codes: &[&str]) -> Option<Vec<String>> {
    let (pm, base, pkg): (&[&str], &str, fn(&str) -> String) = if tools::which("pacman").is_some() {
        (&["pacman", "-S", "--needed", "--noconfirm"], "tesseract", |c| format!("tesseract-data-{c}"))
    } else if tools::which("apt-get").is_some() {
        (&["apt-get", "install", "-y"], "tesseract-ocr", |c| format!("tesseract-ocr-{}", c.replace('_', "-")))
    } else if tools::which("dnf").is_some() {
        (&["dnf", "install", "-y"], "tesseract", |c| format!("tesseract-langpack-{c}"))
    } else {
        return None;
    };
    tools::which("pkexec")?;
    let mut argv: Vec<String> = std::iter::once("pkexec").chain(pm.iter().copied()).map(str::to_string).collect();
    argv.push(base.to_string());
    argv.extend(codes.iter().filter(|c| c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')).map(|c| pkg(c)));
    Some(argv)
}

/// Runs tesseract on `image`, returning plain text and word boxes (TSV).
/// Languages in `lang` that are not installed are left out (see
/// [`usable_lang`]); the result's `lang` says what was used.
pub fn recognize(engine: &str, image: &Path, lang: &str) -> Result<OcrResult> {
    tools::require(engine, "pacman -S tesseract tesseract-data-deu tesseract-data-eng")?;
    let (lang, missing) = usable_lang(lang, &installed_langs(engine));
    if !missing.is_empty() {
        log::warn!("OCR language data not installed, left out: {} (install it from the editor's text recognition tool)", missing.join(", "));
    }
    let lang = lang.as_str();
    let mut cmd = Command::new(engine);
    // Same engine flags as Omarchy's omarchy-capture-text-extraction.
    cmd.arg(image).arg("stdout").args(["--oem", "1", "--psm", "6", "-l", lang, "--dpi", "300", "-c", "preserve_interword_spaces=1", "tsv"]);
    let out = tools::run_cmd(engine, &mut cmd, None)?;
    let tsv = String::from_utf8_lossy(&out.stdout);
    Ok(parse_tsv(&tsv, lang))
}

/// Parses tesseract's TSV output into words and reconstructs line breaks.
pub fn parse_tsv(tsv: &str, lang: &str) -> OcrResult {
    let mut words = vec![];
    let mut text = String::new();
    let mut last_line: Option<(u32, u32, u32)> = None;
    for line in tsv.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 12 {
            continue;
        }
        let level: u32 = f[0].parse().unwrap_or(0);
        if level != 5 {
            continue;
        }
        let key = (f[2].parse().unwrap_or(0), f[3].parse().unwrap_or(0), f[4].parse().unwrap_or(0));
        let word = f[11].trim();
        if word.is_empty() {
            continue;
        }
        let conf: f32 = f[10].parse().unwrap_or(0.0);
        if conf < 0.0 {
            continue;
        }
        let rect = Rect::new(f[6].parse().unwrap_or(0), f[7].parse().unwrap_or(0), f[8].parse().unwrap_or(0), f[9].parse().unwrap_or(0));
        match last_line {
            Some(k) if k == key => text.push(' '),
            Some(_) => text.push('\n'),
            None => {}
        }
        last_line = Some(key);
        text.push_str(word);
        words.push(Word { text: word.to_string(), rect, confidence: conf });
    }
    OcrResult { text, words, lang: lang.into() }
}

pub fn ensure_ocr_feature() -> Result<()> {
    Ok(())
}

impl OcrResult {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

#[allow(dead_code)]
fn _unused(_: Error) {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_languages_are_left_out() {
        let have = vec!["eng".to_string(), "fra".to_string()];
        assert_eq!(usable_lang("deu+eng", &have), ("eng".into(), vec!["deu".into()]));
        assert_eq!(usable_lang("deu", &have), ("eng".into(), vec!["deu".into()]));
        assert_eq!(usable_lang("fra+eng", &have), ("fra+eng".into(), vec![]));
        assert_eq!(usable_lang("deu", &["fra".to_string()]), ("fra".into(), vec!["deu".into()]));
        assert_eq!(usable_lang("deu+eng", &[]), ("deu+eng".into(), vec![]));
    }

    #[test]
    fn list_langs_of_tesseract_4_and_5() {
        let v5 = "List of available languages in \"/usr/share/tessdata/\" (3):\neng\nosd\nchi_sim\n";
        assert_eq!(parse_list_langs(v5), vec!["eng", "chi_sim"]);
        assert_eq!(parse_list_langs(""), Vec::<String>::new());
    }

    #[test]
    fn tsv_parsing_reconstructs_lines() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t10\t40\t12\t95.0\tHello\n\
                   5\t1\t1\t1\t1\t2\t60\t10\t50\t12\t93.0\tworld\n\
                   5\t1\t1\t1\t2\t1\t10\t30\t70\t12\t91.0\tsecond\n\
                   5\t1\t1\t1\t2\t2\t90\t30\t20\t12\t-1\t\n";
        let r = parse_tsv(tsv, "eng");
        assert_eq!(r.text, "Hello world\nsecond");
        assert_eq!(r.words.len(), 3);
        assert_eq!(r.words[1].rect, Rect::new(60, 10, 50, 12));
    }
}
