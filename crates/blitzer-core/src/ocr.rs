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

/// Runs tesseract on `image`, returning plain text and word boxes (TSV).
pub fn recognize(engine: &str, image: &Path, lang: &str) -> Result<OcrResult> {
    tools::require(engine, "pacman -S tesseract tesseract-data-deu tesseract-data-eng")?;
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
