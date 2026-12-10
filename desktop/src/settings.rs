//! User settings, stored as JSON in the app's config directory.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::hotkey::Mode;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine: String,
    /// None: the engine detects the language.
    pub language: Option<String>,
    /// Input device name; None: the system default.
    pub microphone: Option<String>,
    /// Tauri accelerator syntax, e.g. "Alt+Space".
    pub hotkey: String,
    pub mode: Mode,
    /// Not built yet (step 3.5); stored so the setting survives until it is.
    pub wake_word: bool,
}

impl Default for Settings {
    fn default() -> Self {
        // Apple SpeechAnalyzer on macOS 26 (no download), else MLX on Apple Silicon, else the GGUF host (models.toml).
        let engine = if crate::engine::apple_speech_available() {
            "apple-speech"
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "nano-q4"
        } else {
            "nano-q4-gguf"
        };
        Self { engine: engine.into(), language: None, microphone: None, hotkey: "Alt+Space".into(), mode: Mode::Hold, wake_word: false }
    }
}

impl Settings {
    /// Missing or unreadable file: defaults (a corrupt file is not fatal; it is replaced on the next save).
    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?; // atomic: a crash mid-write never leaves a half file
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_falls_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!("cad-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        let s = Settings { language: Some("de".into()), mode: Mode::Toggle, ..Default::default() };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::write(&path, br#"{"language":"fr"}"#).unwrap(); // older file with fewer fields
        assert_eq!(Settings::load(&path).language.as_deref(), Some("fr"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
