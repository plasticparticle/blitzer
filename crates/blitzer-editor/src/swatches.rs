//! Swatch palettes for the colour rows: the config's `editor.colors`, the
//! colours of the active Omarchy theme, the user's own colours, and a few
//! well-known palettes. The chosen palette and the user's colours persist in
//! `$XDG_DATA_HOME/blitzer/editor-swatches.json`.

use blitzer_annotate::Color;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The config's `editor.colors`.
pub const DEFAULT: &str = "Default";
/// The active Omarchy theme's named colours.
pub const THEME: &str = "Omarchy theme";
/// Colours the user added.
pub const MINE: &str = "My colors";
/// Most colours kept in "My colors"; adding more drops the oldest.
pub const MINE_CAP: usize = 24;

/// Well-known palettes, as published by their projects.
pub const PRESETS: &[(&str, &[&str])] = &[
    ("Catppuccin Mocha", &["#f38ba8", "#fab387", "#f9e2af", "#a6e3a1", "#94e2d5", "#89b4fa", "#cba6f7", "#cdd6f4", "#11111b"]),
    ("Dracula", &["#ff5555", "#ffb86c", "#f1fa8c", "#50fa7b", "#8be9fd", "#bd93f9", "#ff79c6", "#f8f8f2", "#282a36"]),
    ("Nord", &["#bf616a", "#d08770", "#ebcb8b", "#a3be8c", "#88c0d0", "#5e81ac", "#b48ead", "#eceff4", "#2e3440"]),
    ("Gruvbox", &["#fb4934", "#fe8019", "#fabd2f", "#b8bb26", "#8ec07c", "#83a598", "#d3869b", "#ebdbb2", "#282828"]),
    ("Solarized", &["#dc322f", "#cb4b16", "#b58900", "#859900", "#2aa198", "#268bd2", "#6c71c4", "#d33682", "#fdf6e3", "#002b36"]),
    ("Tokyo Night", &["#f7768e", "#ff9e64", "#e0af68", "#9ece6a", "#7dcfff", "#7aa2f7", "#bb9af7", "#c0caf5", "#1a1b26"]),
    ("Rosé Pine", &["#eb6f92", "#f6c177", "#ebbcba", "#31748f", "#9ccfd8", "#c4a7e7", "#e0def4", "#191724"]),
    ("Material", &["#f44336", "#ff9800", "#ffeb3b", "#4caf50", "#00bcd4", "#2196f3", "#9c27b0", "#ffffff", "#000000"]),
    ("Pastel", &["#ffadad", "#ffd6a5", "#fdffb6", "#caffbf", "#9bf6ff", "#a0c4ff", "#bdb2ff", "#ffc6ff", "#fffffc"]),
    ("Grayscale", &["#ffffff", "#d4d4d4", "#a3a3a3", "#737373", "#404040", "#171717", "#000000"]),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Swatches {
    /// Name of the palette shown; empty means [`DEFAULT`].
    pub active: String,
    /// "My colors".
    pub mine: Vec<Color>,
}

impl Swatches {
    pub fn path() -> PathBuf {
        blitzer_core::paths::data_dir().join("editor-swatches.json")
    }

    pub fn load() -> Swatches {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default())
    }

    /// Every palette name, in menu order.
    pub fn names() -> Vec<&'static str> {
        [DEFAULT, MINE, THEME].into_iter().chain(PRESETS.iter().map(|(n, _)| *n)).collect()
    }

    pub fn active_name(&self) -> &str {
        if Self::names().contains(&self.active.as_str()) {
            &self.active
        } else {
            DEFAULT
        }
    }

    /// The colours of the active palette. `default` is the config's list,
    /// `theme` the theme's named colours.
    pub fn colors(&self, default: &[Color], theme: &[Color]) -> Vec<Color> {
        match self.active_name() {
            MINE => self.mine.clone(),
            THEME => {
                let mut out = theme.to_vec();
                let mut seen = Vec::new();
                out.retain(|c| {
                    let fresh = !seen.contains(c);
                    seen.push(*c);
                    fresh
                });
                out
            }
            name => match PRESETS.iter().find(|(n, _)| *n == name) {
                Some((_, hex)) => hex.iter().filter_map(|h| Color::parse(h)).collect(),
                None => default.to_vec(),
            },
        }
    }

    /// Adds an opaque `color` to "My colors" (once) and shows that palette.
    pub fn add_mine(&mut self, color: Color) {
        let c = color.with_alpha(255);
        if !self.mine.contains(&c) {
            self.mine.push(c);
            if self.mine.len() > MINE_CAP {
                self.mine.remove(0);
            }
        }
        self.active = MINE.into();
    }

    pub fn remove_mine(&mut self, color: Color) {
        let c = color.with_alpha(255);
        self.mine.retain(|m| *m != c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_parse_and_names_are_unique() {
        for (name, hex) in PRESETS {
            assert_eq!(hex.iter().filter_map(|h| Color::parse(h)).count(), hex.len(), "{name}");
        }
        let names = Swatches::names();
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
    }

    #[test]
    fn choosing_and_collecting_colours() {
        let default = [Color::rgb(1, 2, 3)];
        let theme = [Color::rgb(9, 9, 9), Color::rgb(9, 9, 9)];
        let mut s = Swatches::default();
        assert_eq!(s.colors(&default, &theme), default);
        s.active = THEME.into();
        assert_eq!(s.colors(&default, &theme), vec![Color::rgb(9, 9, 9)], "theme colours appear once");
        s.active = "Nord".into();
        assert_eq!(s.colors(&default, &theme).first(), Color::parse("#bf616a").as_ref());
        s.active = "no such palette".into();
        assert_eq!(s.active_name(), DEFAULT);
        s.add_mine(Color::rgba(10, 20, 30, 0x80));
        s.add_mine(Color::rgb(10, 20, 30));
        assert_eq!((s.active_name(), s.colors(&default, &theme)), (MINE, vec![Color::rgb(10, 20, 30)]));
        s.remove_mine(Color::rgb(10, 20, 30));
        assert!(s.colors(&default, &theme).is_empty());
        let roundtrip: Swatches = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(roundtrip, s);
    }
}
