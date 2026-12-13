//! User settings, stored as JSON in the app's config directory.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::history::AudioRetention;
use crate::hotkey::Mode;
use crate::media::MediaAction;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine: String,
    /// None: the engine detects the language.
    pub language: Option<String>,
    /// Input device name; None: the system default.
    pub microphone: Option<String>,
    /// Hotkey accelerator ("Alt+Space") or canonical bare modifier ("RightOption", "Fn", "CapsLock").
    pub hotkey: String,
    pub mode: Mode,
    pub commands: bool,
    pub wake_word: bool,
    pub dictionary: bool,
    pub sound_cues: bool,
    pub sound_volume: f32,
    pub launch_at_login: bool,
    pub history_enabled: bool,
    pub history_max_entries: usize,
    pub audio_retention: AudioRetention,
    pub media_action: MediaAction,
    pub duck_volume: f32,
    pub ipc_enabled: bool,
    pub allow_agent_mic_trigger: bool,
    /// Seconds of inactivity before shutting down non-Apple engine hosts (0 = never).
    pub engine_idle_sleep_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        // Apple SpeechAnalyzer on macOS 26 (no download), else MLX on Apple Silicon, else the GGUF host (models.toml).
        let engine = if crate::engine::apple_speech_available() {
            "apple-speech"
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "nano-q3"
        } else {
            "nano-q4-gguf"
        };
        Self {
            engine: engine.into(),
            language: None,
            microphone: None,
            hotkey: "Alt+Space".into(),
            mode: Mode::Hold,
            commands: true,
            wake_word: false,
            dictionary: true,
            sound_cues: true,
            sound_volume: 0.35,
            launch_at_login: false,
            history_enabled: true,
            history_max_entries: 200,
            audio_retention: AudioRetention::OneWeek,
            media_action: MediaAction::Keep,
            duck_volume: 0.20,
            ipc_enabled: true,
            allow_agent_mic_trigger: true,
            engine_idle_sleep_secs: 300,
        }
    }
}

impl Settings {
    /// Missing or unreadable file: defaults (a corrupt file is not fatal; it is replaced on the next save).
    pub fn load(path: &Path) -> Self {
        let mut s: Self = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if s.engine == "nano-q4" {
            s.engine = "nano-q3".into();
        }
        s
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
        let partial = Settings::load(&path);
        assert_eq!(partial.language.as_deref(), Some("fr"));
        assert!(partial.dictionary);
        assert!(partial.sound_cues);
        assert!((partial.sound_volume - 0.35).abs() < 1e-6);
        assert!(!partial.launch_at_login);
        assert!(partial.history_enabled);
        assert_eq!(partial.history_max_entries, 200);
        assert_eq!(partial.audio_retention, AudioRetention::OneWeek);
        assert_eq!(partial.media_action, MediaAction::Keep);
        assert!((partial.duck_volume - 0.20).abs() < 1e-6);
        assert!(partial.ipc_enabled);
        assert!(partial.allow_agent_mic_trigger);

        let v01 = br#"{"engine":"nano-q4","language":"en","microphone":null,"hotkey":"Alt+Space","mode":"hold","commands":true,"wake_word":false}"#;
        std::fs::write(&path, v01).unwrap();
        let migrated = Settings::load(&path);
        assert_eq!(migrated.engine, "nano-q3");
        assert_eq!(migrated.language.as_deref(), Some("en"));
        assert_eq!(migrated.audio_retention, AudioRetention::OneWeek);
        assert_eq!(migrated.media_action, MediaAction::Keep);
        assert!(migrated.ipc_enabled);
        assert!(migrated.allow_agent_mic_trigger);
        assert_eq!(migrated.engine_idle_sleep_secs, 300);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
