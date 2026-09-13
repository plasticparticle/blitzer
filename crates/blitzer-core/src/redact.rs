//! Redaction assist (feature `redact`): finds PII-looking tokens in OCR word
//! boxes and proposes rectangles to pixelate. Faces are deliberately not
//! handled (would need an ONNX model + runtime; see ARCHITECTURE.md §0).

use crate::geometry::Rect;
use crate::ocr::Word;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Email,
    Url,
    Token,
    Iban,
    CreditCard,
    Phone,
    IpAddress,
    PrivateKey,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub kind: Kind,
    pub text: String,
    pub rect: Rect,
}

struct Patterns {
    email: Regex,
    url: Regex,
    token: Regex,
    iban: Regex,
    card: Regex,
    phone: Regex,
    ip: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        email: Regex::new(r"^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$").unwrap(),
        url: Regex::new(r"^(https?://|www\.)\S+$").unwrap(),
        // API keys, JWTs, hex secrets, GitHub/Slack/AWS prefixes.
        token: Regex::new(r"^(ghp_[A-Za-z0-9]{20,}|gho_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[abp]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|sk-[A-Za-z0-9_-]{20,}|sk-ant-[A-Za-z0-9_-]{20,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}|[A-Fa-f0-9]{32,}|[A-Za-z0-9+/]{40,}={0,2})$").unwrap(),
        iban: Regex::new(r"^[A-Z]{2}[0-9]{2}[A-Z0-9]{11,30}$").unwrap(),
        card: Regex::new(r"^(?:\d{4}[ -]?){3}\d{4}$").unwrap(),
        phone: Regex::new(r"^\+?[0-9][0-9 ()/-]{7,}[0-9]$").unwrap(),
        ip: Regex::new(r"^(?:\d{1,3}\.){3}\d{1,3}$").unwrap(),
    })
}

fn luhn(s: &str) -> bool {
    let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() < 12 {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, d)| {
            if i % 2 == 1 {
                let x = d * 2;
                if x > 9 {
                    x - 9
                } else {
                    x
                }
            } else {
                *d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

pub fn classify(word: &str) -> Option<Kind> {
    let p = patterns();
    let w = word.trim_matches(|c: char| ",.;:()[]{}<>\"'".contains(c));
    if w.is_empty() {
        return None;
    }
    if p.email.is_match(w) {
        return Some(Kind::Email);
    }
    if w.contains("PRIVATE") && w.contains("KEY") {
        return Some(Kind::PrivateKey);
    }
    if p.token.is_match(w) {
        return Some(Kind::Token);
    }
    if p.iban.is_match(w) {
        return Some(Kind::Iban);
    }
    if p.card.is_match(w) && luhn(w) {
        return Some(Kind::CreditCard);
    }
    if p.ip.is_match(w) {
        return Some(Kind::IpAddress);
    }
    if p.url.is_match(w) {
        return Some(Kind::Url);
    }
    let digits = w.chars().filter(|c| c.is_ascii_digit()).count();
    if p.phone.is_match(w) && (8..=15).contains(&digits) {
        return Some(Kind::Phone);
    }
    None
}

/// Scans OCR words; adjacent words that together form a card number or
/// phone number are merged.
pub fn scan(words: &[Word]) -> Vec<Finding> {
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        if let Some(k) = classify(&words[i].text) {
            out.push(Finding { kind: k, text: words[i].text.clone(), rect: pad(words[i].rect) });
            i += 1;
            continue;
        }
        // Try joining up to 4 consecutive words (e.g. "4111 1111 1111 1111").
        let mut matched = false;
        for n in (2..=4).rev() {
            if i + n <= words.len() {
                let joined: String = words[i..i + n].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                if let Some(k) = classify(&joined) {
                    let rect = words[i..i + n].iter().map(|w| w.rect).reduce(|a, b| a.union(&b)).unwrap();
                    out.push(Finding { kind: k, text: joined, rect: pad(rect) });
                    i += n;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            i += 1;
        }
    }
    out
}

fn pad(r: Rect) -> Rect {
    Rect::new(r.x - 4, r.y - 4, r.w + 8, r.h + 8)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(t: &str, x: i32) -> Word {
        Word { text: t.into(), rect: Rect::new(x, 0, 50, 10), confidence: 90.0 }
    }
    #[test]
    fn classifies() {
        assert_eq!(classify("lars@example.com"), Some(Kind::Email));
        assert_eq!(classify("ghp_abcdefghijklmnopqrstuvwxyz0123"), Some(Kind::Token));
        assert_eq!(classify("DE89370400440532013000"), Some(Kind::Iban));
        assert_eq!(classify("192.168.1.10"), Some(Kind::IpAddress));
        assert_eq!(classify("hello"), None);
        assert_eq!(classify("4111111111111111"), Some(Kind::CreditCard));
        assert_eq!(classify("4111111111111112"), None, "luhn fails");
    }
    #[test]
    fn merges_split_card_numbers() {
        let words = vec![w("Karte:", 0), w("4111", 60), w("1111", 120), w("1111", 180), w("1111", 240), w("ok", 300)];
        let f = scan(&words);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, Kind::CreditCard);
        assert_eq!(f[0].rect, Rect::new(56, -4, 238, 18));
    }
}
