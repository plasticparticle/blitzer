//! Derives blitzer's palette from the active Omarchy theme.
//!
//! Omarchy keeps the active theme at `~/.config/omarchy/current/theme/`
//! (a symlink). Themes are a directory of per-app config files, so there is
//! no single canonical palette file. We try, in order:
//!
//! 1. `colors.toml` — newer themes ship a flat colour table (keys vary, so
//!    we look for well-known names anywhere in the document);
//! 2. `alacritty.toml` — present in every theme; `[colors.primary]` and
//!    `[colors.normal]`;
//! 3. `waybar.css` — `@define-color name #hex;` lines.
//!
//! A `light.mode` marker file in the theme dir means a light theme.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }
    /// Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `0xrrggbb`, `rgb(...)`, `rgba(...)`.
    pub fn parse(s: &str) -> Option<Color> {
        let s = s.trim().trim_matches('"').trim_matches('\'');
        if let Some(inner) = s.strip_prefix("rgba(").or_else(|| s.strip_prefix("rgb(")) {
            let inner = inner.trim_end_matches(')');
            let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
            if parts.len() < 3 {
                return None;
            }
            let ch = |p: &str| -> Option<u8> {
                if let Some(pct) = p.strip_suffix('%') {
                    Some((pct.parse::<f32>().ok()? * 2.55).round() as u8)
                } else {
                    p.parse::<f32>().ok().map(|v| v.round().clamp(0.0, 255.0) as u8)
                }
            };
            let a = if parts.len() > 3 {
                let p = parts[3];
                if let Some(pct) = p.strip_suffix('%') {
                    (pct.parse::<f32>().ok()? * 2.55).round() as u8
                } else {
                    let f = p.parse::<f32>().ok()?;
                    if f <= 1.0 {
                        (f * 255.0).round() as u8
                    } else {
                        f.round() as u8
                    }
                }
            } else {
                255
            };
            return Some(Color::rgba(ch(parts[0])?, ch(parts[1])?, ch(parts[2])?, a));
        }
        let hex = s.strip_prefix('#').or_else(|| s.strip_prefix("0x")).unwrap_or(s);
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let v = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        match hex.len() {
            3 => {
                let d = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|x| x * 17);
                Some(Color::rgb(d(0)?, d(1)?, d(2)?))
            }
            6 => Some(Color::rgb(v(0)?, v(2)?, v(4)?)),
            8 => Some(Color::rgba(v(0)?, v(2)?, v(4)?, v(6)?)),
            _ => None,
        }
    }
    pub fn to_hex(&self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
    pub fn with_alpha(self, a: u8) -> Color {
        Color { a, ..self }
    }
    /// Relative luminance, 0..1.
    pub fn luminance(&self) -> f32 {
        let f = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(self.r) + 0.7152 * f(self.g) + 0.0722 * f(self.b)
    }
    pub fn is_light(&self) -> bool {
        self.luminance() > 0.5
    }
    /// CSS `rgba()` string.
    pub fn to_css(&self) -> String {
        format!("rgba({}, {}, {}, {:.3})", self.r, self.g, self.b, self.a as f32 / 255.0)
    }
    pub fn mix(self, other: Color, t: f32) -> Color {
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Color::rgba(l(self.r, other.r), l(self.g, other.g), l(self.b, other.b), l(self.a, other.a))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Palette {
    pub background: Color,
    pub foreground: Color,
    pub accent: Color,
    pub selection: Color,
    pub red: Color,
    pub green: Color,
    pub yellow: Color,
    pub blue: Color,
    pub magenta: Color,
    pub cyan: Color,
    pub is_light: bool,
    /// Where the palette came from: `colors.toml`, `alacritty.toml`, `waybar.css`, `builtin`.
    pub source: String,
}

impl Default for Palette {
    /// Neutral dark palette used when no Omarchy theme is found (e.g. CI).
    fn default() -> Self {
        Palette {
            background: Color::rgb(0x1e, 0x1e, 0x2e),
            foreground: Color::rgb(0xcd, 0xd6, 0xf4),
            accent: Color::rgb(0x89, 0xb4, 0xfa),
            selection: Color::rgb(0x45, 0x47, 0x5a),
            red: Color::rgb(0xf3, 0x8b, 0xa8),
            green: Color::rgb(0xa6, 0xe3, 0xa1),
            yellow: Color::rgb(0xf9, 0xe2, 0xaf),
            blue: Color::rgb(0x89, 0xb4, 0xfa),
            magenta: Color::rgb(0xcb, 0xa6, 0xf7),
            cyan: Color::rgb(0x94, 0xe2, 0xd5),
            is_light: false,
            source: "builtin".into(),
        }
    }
}

impl Palette {
    /// Loads the palette from Omarchy's current theme directory.
    pub fn load() -> Palette {
        Self::from_theme_dir(&crate::paths::omarchy_theme_dir())
    }

    pub fn from_theme_dir(dir: &Path) -> Palette {
        let colors = std::fs::read_to_string(dir.join("colors.toml")).ok();
        let mut p = colors
            .as_deref()
            .and_then(Self::from_colors_toml)
            .or_else(|| std::fs::read_to_string(dir.join("alacritty.toml")).ok().and_then(|t| Self::from_alacritty(&t)))
            .or_else(|| std::fs::read_to_string(dir.join("waybar.css")).ok().and_then(|t| Self::from_waybar_css(&t)))
            .unwrap_or_default();
        // Omarchy 4 states the mode in colors.toml. Older themes used a
        // `light.mode` marker file; failing both, judge by the background.
        p.is_light = match colors.as_deref().and_then(mode_is_light) {
            Some(light) => light,
            None => dir.join("light.mode").exists() || (p.source != "builtin" && p.background.is_light()),
        };
        p
    }

    /// Overlay dim colour: background at ~55 % alpha.
    pub fn dim(&self) -> Color {
        self.background.with_alpha(140)
    }

    /// Named colour lookup for config strings like `theme:accent`.
    pub fn named(&self, name: &str) -> Option<Color> {
        Some(match name {
            "background" | "bg" => self.background,
            "foreground" | "fg" => self.foreground,
            "accent" => self.accent,
            "selection" => self.selection,
            "red" => self.red,
            "green" => self.green,
            "yellow" => self.yellow,
            "blue" => self.blue,
            "magenta" | "purple" => self.magenta,
            "cyan" => self.cyan,
            _ => return None,
        })
    }

    /// Resolves `theme:<name>` or any colour literal.
    pub fn resolve(&self, s: &str) -> Option<Color> {
        if let Some(n) = s.strip_prefix("theme:") {
            self.named(n)
        } else {
            Color::parse(s)
        }
    }

    fn from_colors_toml(text: &str) -> Option<Palette> {
        let doc: toml::Value = toml::from_str(text).ok()?;
        let mut flat = Vec::new();
        flatten(&doc, "", &mut flat);
        let get = |names: &[&str]| -> Option<Color> {
            for n in names {
                if let Some((_, v)) = flat.iter().find(|(k, _)| k.eq_ignore_ascii_case(n) || k.ends_with(&format!(".{n}"))) {
                    if let Some(c) = Color::parse(v) {
                        return Some(c);
                    }
                }
            }
            None
        };
        let background = get(&["background", "bg", "base"])?;
        let foreground = get(&["foreground", "fg", "text"])?;
        let d = Palette::default();
        let accent = get(&["accent", "primary", "blue", "color4"]).unwrap_or(d.accent);
        Some(Palette {
            background,
            foreground,
            accent,
            selection: get(&["selection", "selection_background", "surface"]).unwrap_or(background.mix(foreground, 0.2)),
            red: get(&["red", "color1"]).unwrap_or(d.red),
            green: get(&["green", "color2"]).unwrap_or(d.green),
            yellow: get(&["yellow", "color3"]).unwrap_or(d.yellow),
            blue: get(&["blue", "color4"]).unwrap_or(accent),
            magenta: get(&["magenta", "purple", "color5"]).unwrap_or(d.magenta),
            cyan: get(&["cyan", "color6"]).unwrap_or(d.cyan),
            is_light: false,
            source: "colors.toml".into(),
        })
    }

    fn from_alacritty(text: &str) -> Option<Palette> {
        let doc: toml::Value = toml::from_str(text).ok()?;
        let colors = doc.get("colors")?;
        let c = |sec: &str, key: &str| colors.get(sec)?.get(key)?.as_str().and_then(Color::parse);
        let background = c("primary", "background")?;
        let foreground = c("primary", "foreground")?;
        let d = Palette::default();
        let blue = c("normal", "blue").unwrap_or(d.blue);
        Some(Palette {
            background,
            foreground,
            accent: blue,
            selection: c("selection", "background").unwrap_or(background.mix(foreground, 0.2)),
            red: c("normal", "red").unwrap_or(d.red),
            green: c("normal", "green").unwrap_or(d.green),
            yellow: c("normal", "yellow").unwrap_or(d.yellow),
            blue,
            magenta: c("normal", "magenta").unwrap_or(d.magenta),
            cyan: c("normal", "cyan").unwrap_or(d.cyan),
            is_light: false,
            source: "alacritty.toml".into(),
        })
    }

    fn from_waybar_css(text: &str) -> Option<Palette> {
        let mut map = std::collections::HashMap::new();
        for line in text.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("@define-color") {
                let rest = rest.trim().trim_end_matches(';');
                if let Some((k, v)) = rest.split_once(char::is_whitespace) {
                    if let Some(c) = Color::parse(v.trim()) {
                        map.insert(k.trim().to_string(), c);
                    }
                }
            }
        }
        let background = *map.get("background")?;
        let foreground = *map.get("foreground")?;
        let d = Palette::default();
        let accent = map.get("accent").or_else(|| map.get("blue")).copied().unwrap_or(d.accent);
        Some(Palette {
            background,
            foreground,
            accent,
            selection: background.mix(foreground, 0.2),
            red: map.get("red").copied().unwrap_or(d.red),
            green: map.get("green").copied().unwrap_or(d.green),
            yellow: map.get("yellow").copied().unwrap_or(d.yellow),
            blue: accent,
            magenta: map.get("magenta").copied().unwrap_or(d.magenta),
            cyan: map.get("cyan").copied().unwrap_or(d.cyan),
            is_light: false,
            source: "waybar.css".into(),
        })
    }

    /// GTK CSS custom properties for the editor.
    pub fn to_gtk_css(&self) -> String {
        format!(
            "@define-color blitzer_bg {};\n@define-color blitzer_fg {};\n@define-color blitzer_accent {};\n@define-color blitzer_selection {};\n",
            self.background.to_hex(),
            self.foreground.to_hex(),
            self.accent.to_hex(),
            self.selection.to_hex()
        )
    }
}

fn flatten(v: &toml::Value, prefix: &str, out: &mut Vec<(String, String)>) {
    match v {
        toml::Value::Table(t) => {
            for (k, v) in t {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(v, &key, out);
            }
        }
        toml::Value::String(s) => out.push((prefix.to_string(), s.clone())),
        _ => {}
    }
}

/// `mode = "light"` / `"dark"` at the top of a theme's `colors.toml`, which
/// is how Omarchy 4 marks a light theme. `None` when the key is absent.
fn mode_is_light(colors_toml: &str) -> Option<bool> {
    let doc: toml::Value = toml::from_str(colors_toml).ok()?;
    let mode = doc.get("mode")?.as_str()?;
    Some(mode.eq_ignore_ascii_case("light"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_colors() {
        assert_eq!(Color::parse("#fff"), Some(Color::rgb(255, 255, 255)));
        assert_eq!(Color::parse("0x1e1e2e"), Some(Color::rgb(0x1e, 0x1e, 0x2e)));
        assert_eq!(Color::parse("#11223344"), Some(Color::rgba(0x11, 0x22, 0x33, 0x44)));
        assert_eq!(Color::parse("rgba(1, 2, 3, 0.5)"), Some(Color::rgba(1, 2, 3, 128)));
        assert_eq!(Color::parse("nope"), None);
    }
    #[test]
    fn real_omarchy_colors_toml() {
        let p = Palette::from_colors_toml(include_str!("../../../compat/omarchy-reference/theme-tokyo-night-colors.toml")).unwrap();
        assert_eq!(p.background, Color::rgb(0x1a, 0x1b, 0x26));
        assert_eq!(p.foreground, Color::rgb(0xa9, 0xb1, 0xd6));
        assert_eq!(p.accent, Color::rgb(0x7a, 0xa2, 0xf7));
        assert_eq!(p.selection, Color::rgb(0x29, 0x2e, 0x42));
        assert_eq!(p.red, Color::rgb(0xf7, 0x76, 0x8e));
        assert_eq!(p.green, Color::rgb(0x9e, 0xce, 0x6a));
        let l = Palette::from_colors_toml(include_str!("../../../compat/omarchy-reference/theme-catppuccin-latte-colors.toml")).unwrap();
        assert!(l.background.is_light());
    }

    /// Omarchy 4 states the mode in colors.toml and ships no `light.mode`
    /// file, so a light theme with a mid-tone background must still be read
    /// as light.
    #[test]
    fn mode_key_decides_light_and_dark() {
        let dark = include_str!("../../../compat/omarchy-reference/theme-tokyo-night-colors.toml");
        let light = include_str!("../../../compat/omarchy-reference/theme-catppuccin-latte-colors.toml");
        assert_eq!(mode_is_light(dark), Some(false));
        assert_eq!(mode_is_light(light), Some(true));
        assert_eq!(mode_is_light("background = \"#000000\"\n"), None, "absent key falls through to the marker file and the heuristic");

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("colors.toml"), light).unwrap();
        assert!(Palette::from_theme_dir(dir.path()).is_light);
        // An explicit mode wins over a stale marker file left by an older theme.
        std::fs::write(dir.path().join("colors.toml"), dark).unwrap();
        std::fs::write(dir.path().join("light.mode"), "").unwrap();
        let p = Palette::from_theme_dir(dir.path());
        assert!(!p.is_light);
        assert_eq!(p.accent, Color::rgb(0x7a, 0xa2, 0xf7));
    }
    #[test]
    fn alacritty_theme() {
        let t = "[colors.primary]\nbackground = \"#282a36\"\nforeground = \"#f8f8f2\"\n[colors.normal]\nblue = \"#bd93f9\"\nred = \"#ff5555\"\n";
        let p = Palette::from_alacritty(t).unwrap();
        assert_eq!(p.background, Color::rgb(0x28, 0x2a, 0x36));
        assert_eq!(p.accent, Color::rgb(0xbd, 0x93, 0xf9));
        assert_eq!(p.red, Color::rgb(0xff, 0x55, 0x55));
    }
    #[test]
    fn theme_dir_precedence_and_light_marker() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("waybar.css"), "@define-color foreground #000000;\n@define-color background #ffffff;\n").unwrap();
        let p = Palette::from_theme_dir(dir.path());
        assert_eq!(p.source, "waybar.css");
        assert!(p.is_light, "light background inferred");
        std::fs::write(dir.path().join("alacritty.toml"), "[colors.primary]\nbackground = \"#111111\"\nforeground = \"#eeeeee\"\n").unwrap();
        let p = Palette::from_theme_dir(dir.path());
        assert_eq!(p.source, "alacritty.toml");
        assert!(!p.is_light);
        std::fs::write(dir.path().join("light.mode"), "").unwrap();
        assert!(Palette::from_theme_dir(dir.path()).is_light);
        std::fs::write(dir.path().join("colors.toml"), "background = \"#222222\"\nforeground = \"#dddddd\"\naccent = \"#ff00ff\"\n").unwrap();
        let p = Palette::from_theme_dir(dir.path());
        assert_eq!(p.source, "colors.toml");
        assert_eq!(p.accent, Color::rgb(255, 0, 255));
        assert_eq!(p.resolve("theme:accent"), Some(p.accent));
    }
}
