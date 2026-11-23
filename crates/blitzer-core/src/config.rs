//! Configuration: TOML in `~/.config/blitzer/config.toml`.
//!
//! Precedence (low → high): built-in defaults → config file → environment
//! (`OMARCHY_*` for paths) → CLI flags.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The commented default config shipped with the package.
pub const DEFAULT_CONFIG_TOML: &str = include_str!("../../../config/default.toml");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub paths: Paths,
    pub capture: Capture,
    pub record: Record,
    pub editor: Editor,
    pub history: History,
    pub share: Share,
    pub ocr: Ocr,
    pub experimental: Experimental,
    #[serde(rename = "profile")]
    pub profiles: Vec<Profile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Paths {
    /// Overrides `OMARCHY_SCREENSHOT_DIR` / `XDG_PICTURES_DIR`.
    pub screenshots: Option<PathBuf>,
    /// Overrides `OMARCHY_SCREENRECORD_DIR` / `XDG_VIDEOS_DIR`.
    pub recordings: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CursorMode {
    /// Follow Omarchy: hide hardware cursor during capture, do not draw it.
    #[default]
    Auto,
    Include,
    Exclude,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OverlayKind {
    /// Native sctk overlay when installed, slurp otherwise.
    #[default]
    Auto,
    Native,
    Slurp,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum PostAction {
    #[default]
    Copy,
    Save,
    Edit,
    Pin,
    Share,
    Notify,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capture {
    pub cursor: CursorMode,
    pub overlay: OverlayKind,
    /// Show a frozen frame in the native overlay and crop from it.
    pub freeze: bool,
    /// Snap selection to window rectangles from `hyprctl clients`.
    pub snap_windows: bool,
    pub delay_ms: u64,
    /// Actions run after a capture, in order.
    pub actions: Vec<PostAction>,
    /// Editor to open for `Edit` (`internal`, `satty`, or any command with `{file}`).
    pub editor: String,
    pub notify: bool,
    /// Extra args appended to grim.
    pub grim_args: Vec<String>,
}
impl Default for Capture {
    fn default() -> Self {
        Capture {
            cursor: CursorMode::Auto,
            overlay: OverlayKind::Auto,
            freeze: true,
            snap_windows: true,
            delay_ms: 0,
            actions: vec![PostAction::Save, PostAction::Copy, PostAction::Notify],
            editor: "internal".into(),
            notify: true,
            grim_args: vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RecordBackend {
    #[default]
    Auto,
    Gsr,
    Wf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioMode {
    #[default]
    None,
    Mic,
    System,
    Both,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    /// Let gpu-screen-recorder pick (what Omarchy does); wf-recorder → h264.
    #[default]
    Auto,
    H264,
    Hevc,
    Av1,
}
impl Codec {
    pub fn gsr_name(self) -> &'static str {
        match self {
            Codec::Auto => "auto",
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
        }
    }
    pub fn wf_name(self) -> &'static str {
        match self {
            Codec::Auto | Codec::H264 => "h264_vaapi",
            Codec::Hevc => "hevc_vaapi",
            Codec::Av1 => "av1_vaapi",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Record {
    pub backend: RecordBackend,
    pub audio: AudioMode,
    pub codec: Codec,
    pub fps: u32,
    /// Omarchy's Waybar indicator listens on RTMIN+8.
    pub waybar_signal: u32,
    pub notify: bool,
    /// Convert to GIF after recording by default.
    pub gif: bool,
    pub gif_fps: u32,
    pub gif_max_width: u32,
    /// Post-process like Omarchy: trim the first 100 ms and normalise audio
    /// loudness (-14 LUFS) with ffmpeg after stopping.
    pub postprocess: bool,
    /// Show the webcam PiP while recording.
    pub webcam: bool,
    pub webcam_corner: String,
    pub webcam_size: String,
    /// Extra args for gpu-screen-recorder / wf-recorder.
    pub gsr_args: Vec<String>,
    pub wf_args: Vec<String>,
}
impl Default for Record {
    fn default() -> Self {
        Record {
            backend: RecordBackend::Auto,
            audio: AudioMode::None,
            codec: Codec::Auto,
            fps: 60,
            waybar_signal: 8,
            notify: true,
            gif: false,
            gif_fps: 15,
            gif_max_width: 1280,
            postprocess: true,
            webcam: false,
            webcam_corner: "br".into(),
            webcam_size: "m".into(),
            gsr_args: vec![],
            wf_args: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Editor {
    pub stroke_width: f32,
    pub font_family: String,
    pub font_size: f32,
    /// Palette entries offered in the editor; `theme` entries come from Omarchy.
    /// The first one is the default drawing colour.
    pub colors: Vec<String>,
    pub shadow: bool,
    pub border_radius: f32,
    pub autosave_blitz: bool,
    /// `annotated` writes `<stem>-annotated.png`; `overwrite` replaces the
    /// source after moving the original to `<stem>.source.png`.
    pub export_mode: String,
    pub copy_on_export: bool,
}
impl Default for Editor {
    fn default() -> Self {
        Editor {
            export_mode: "annotated".into(),
            copy_on_export: true,
            stroke_width: 6.0,
            font_family: "sans-serif".into(),
            font_size: 28.0,
            colors: vec!["#ff5555".into(), "#f1fa8c".into(), "#50fa7b".into(), "#ffffff".into(), "#000000".into(), "theme:accent".into()],
            shadow: false,
            border_radius: 0.0,
            autosave_blitz: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct History {
    pub enabled: bool,
    pub thumbnails: bool,
    pub thumb_size: u32,
    /// Index OCR text of every capture. Privacy-relevant; off by default.
    pub ocr_index: bool,
    pub max_entries: u32,
}
impl Default for History {
    fn default() -> Self {
        History { enabled: true, thumbnails: true, thumb_size: 256, ocr_index: false, max_entries: 5000 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Share {
    /// Command receiving the file path as `{file}`; must print a URL on stdout.
    pub command: Option<String>,
    pub copy_url: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ocr {
    pub lang: String,
    pub engine: String,
}
impl Default for Ocr {
    fn default() -> Self {
        Ocr { lang: "deu+eng".into(), engine: "tesseract".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Experimental {
    pub scroll_capture: bool,
    pub scroll_step_px: u32,
    pub scroll_max_frames: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub capture: Option<Capture>,
    pub record: Option<Record>,
}

impl Config {
    /// Sets `[ocr] lang` in the config file at `path`, keeping everything
    /// else in it (comments, order, other values) as it is. Creates the file
    /// if there is none. Used by the editor's language switches.
    pub fn set_ocr_lang(path: &Path, lang: &str) -> Result<()> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(Error::io(path, e)),
        };
        let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        if !doc.contains_table("ocr") {
            doc["ocr"] = toml_edit::table();
        }
        doc["ocr"]["lang"] = toml_edit::value(lang);
        let out = doc.to_string();
        // Never write a file blitzer itself could not load again.
        Self::parse(&out).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        }
        std::fs::write(path, out).map_err(|e| Error::io(path, e))
    }

    pub fn load_default() -> Result<Config> {
        Self::load(&crate::paths::config_file())
    }

    /// Loads from `path`; a missing file yields defaults, a malformed file is an error.
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(Error::io(path, e)),
        }
    }

    pub fn parse(text: &str) -> std::result::Result<Config, toml::de::Error> {
        toml::from_str(text)
    }

    pub fn profile(&self, name: &str) -> Option<Config> {
        let p = self.profiles.iter().find(|p| p.name == name)?;
        let mut c = self.clone();
        if let Some(cap) = &p.capture {
            c.capture = cap.clone();
        }
        if let Some(rec) = &p.record {
            c.record = rec.clone();
        }
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn red_draws_first_and_the_theme_accent_comes_last() {
        let colors = Editor::default().colors;
        assert_eq!(colors.first().map(String::as_str), Some("#ff5555"));
        assert_eq!(colors.last().map(String::as_str), Some("theme:accent"));
    }
    #[test]
    fn default_toml_parses_and_matches_defaults() {
        let c = Config::parse(DEFAULT_CONFIG_TOML).expect("shipped default config must parse");
        assert_eq!(c.record.waybar_signal, 8);
        assert_eq!(c.capture.cursor, CursorMode::Auto);
        assert!(!c.history.ocr_index, "OCR indexing must be opt-in");
    }
    #[test]
    fn unknown_keys_are_errors() {
        assert!(Config::parse("[capture]\nfoo = 1").is_err());
    }
    #[test]
    fn profiles_override() {
        let c = Config::parse("[[profile]]\nname = \"doc\"\n[profile.capture]\ndelay_ms = 3000").unwrap();
        assert_eq!(c.profile("doc").unwrap().capture.delay_ms, 3000);
        assert!(c.profile("nope").is_none());
    }

    #[test]
    fn setting_the_ocr_language_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "# mine\n[capture]\nactions = [\"save\"] # keep\n\n[ocr]\nlang = \"eng\"\nengine = \"tesseract\"\n").unwrap();
        Config::set_ocr_lang(&path, "deu+eng").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("# keep"), "{text}");
        let c = Config::load(&path).unwrap();
        assert_eq!(c.ocr.lang, "deu+eng");
        assert_eq!(c.capture.actions.len(), 1);

        let fresh = dir.path().join("sub/new.toml");
        Config::set_ocr_lang(&fresh, "fra").unwrap();
        assert_eq!(Config::load(&fresh).unwrap().ocr.lang, "fra");
    }
}
