//! User settings and the desktop's external control policy.

use std::io::{ErrorKind, Write};
use std::path::Path;

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use crate::history::{AudioRetention, UtteranceSource};
use crate::hotkey::Mode;
use crate::ipc::IpcMethod;
use crate::media::MediaAction;

const SCHEMA: u32 = 1;

/// Linux reserves Alt+Space for the window menu on most desktops.
pub fn default_hotkey() -> &'static str {
    if cfg!(target_os = "linux") {
        "Control+Alt+Space"
    } else {
        "Alt+Space"
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    schema_version: u32,
    #[serde(skip)]
    damaged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_review: Option<String>,
    pub setup_complete: bool,
    pub engine: String,
    /// None means the system locale for Apple, automatic detection for Nano.
    pub language: Option<String>,
    /// Input device name; None: the system default.
    pub microphone: Option<String>,
    /// Hotkey accelerator ("Alt+Space") or canonical bare modifier ("RightOption", "Fn", "CapsLock").
    pub hotkey: String,
    pub mode: Mode,
    pub commands: bool,
    #[serde(default)]
    pub custom_commands: Vec<crate::commands::CustomCommand>,
    pub style: crate::writing::Style,
    pub profiles: std::collections::BTreeMap<String, crate::writing::Style>,
    #[serde(default, alias = "quiet_gain")]
    pub whisper_mode: bool,
    pub endpoint_profile: crate::vad::EndpointProfile,
    pub correct_times: bool,
    pub remove_fillers: bool,
    pub remove_restarts: bool,
    pub dev_syntax: bool,
    pub wake_word: bool,
    pub wake_phrase: String,
    pub dictionary: bool,
    pub sound_cues: bool,
    pub sound_volume: f32,
    pub launch_at_login: bool,
    pub history_enabled: bool,
    pub history_max_entries: usize,
    pub audio_retention: AudioRetention,
    previous_retention: AudioRetention,
    pub media_action: MediaAction,
    pub duck_volume: f32,
    pub ipc_enabled: bool,
    pub allow_agent_mic_trigger: bool,
    pub allow_external_insert: bool,
    pub allow_history_read: bool,
    pub allow_vocabulary_read: bool,
    pub allow_vocabulary_write: bool,
    pub allow_clipboard_snippets: bool,
    /// Seconds of inactivity before shutting down non-Apple engine hosts (0 = never).
    pub engine_idle_sleep_secs: u64,
    pub draw_enabled: bool,
    pub draw_hotkey: String,
    pub notetaker_enabled: bool,
    pub notetaker_auto_screenshots: bool,
    pub notetaker_system_audio: bool,
    pub notetaker_audio_mode: crate::system_audio::NotetakerAudioMode,
    pub notetaker_audio_apps: Vec<String>,
    pub notetaker_diarize: bool,
    pub notetaker_sensitivity: crate::visual_diff::CaptureSensitivity,
    pub allow_notes_read: bool,
    pub privacy_blacklist_enabled: bool,
    pub privacy_block_private_windows: bool,
    pub privacy_blacklist: Vec<String>,
    pub auto_check_updates: bool,
    #[serde(default)]
    pub llm_modes: crate::llm_modes::LlmConfig,
    #[serde(default)]
    pub auto_repo_context: bool,
    #[serde(default)]
    pub natural_commands: bool,
    pub battery_throttling: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let engine = if crate::engine::apple_speech_available() {
            "apple-speech"
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "nano-q3"
        } else {
            "nano-q4-gguf"
        };
        Self {
            schema_version: SCHEMA,
            damaged: false,
            legacy_review: None,
            setup_complete: false,
            engine: engine.into(),
            language: None,
            microphone: None,
            hotkey: default_hotkey().into(),
            mode: Mode::Hold,
            commands: false,
            custom_commands: Vec::new(),
            style: Default::default(),
            profiles: Default::default(),
            whisper_mode: false,
            endpoint_profile: crate::vad::EndpointProfile::Dictation,
            correct_times: false,
            remove_fillers: false,
            remove_restarts: false,
            dev_syntax: false,
            wake_word: false,
            wake_phrase: "hey cadence".into(),
            dictionary: true,
            sound_cues: true,
            sound_volume: 0.35,
            launch_at_login: false,
            history_enabled: false,
            history_max_entries: 200,
            audio_retention: AudioRetention::Off,
            previous_retention: AudioRetention::Off,
            media_action: MediaAction::Keep,
            duck_volume: 0.20,
            ipc_enabled: false,
            allow_agent_mic_trigger: false,
            allow_external_insert: false,
            allow_history_read: false,
            allow_vocabulary_read: false,
            allow_vocabulary_write: false,
            allow_clipboard_snippets: false,
            engine_idle_sleep_secs: 300,
            draw_enabled: false,
            draw_hotkey: "Control+Alt+KeyD".into(),
            notetaker_enabled: false,
            notetaker_auto_screenshots: true,
            notetaker_system_audio: false,
            notetaker_audio_mode: crate::system_audio::NotetakerAudioMode::MicOnly,
            notetaker_audio_apps: Vec::new(),
            notetaker_diarize: false,
            notetaker_sensitivity: crate::visual_diff::CaptureSensitivity::Balanced,
            allow_notes_read: false,
            privacy_blacklist_enabled: true,
            privacy_block_private_windows: true,
            privacy_blacklist: Vec::new(),
            auto_check_updates: false,
            llm_modes: crate::llm_modes::LlmConfig::default(),
            auto_repo_context: false,
            natural_commands: false,
            battery_throttling: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Self::default(),
            Ok(data) => Self::parse(&data).unwrap_or_else(|_| Self::damaged_defaults()),
            Err(_) => Self::damaged_defaults(),
        }
    }

    fn damaged_defaults() -> Self {
        Self {
            damaged: true,
            ..Self::default()
        }
    }

    fn parse(data: &[u8]) -> Result<Self> {
        let obj: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(data)?;
        let legacy = !obj.contains_key("schema_version");
        let mut s: Self = serde_json::from_slice(data)?;
        ensure!(s.schema_version == SCHEMA, "unsupported settings version");
        if s.engine == "nano-q4" {
            s.engine = "nano-q3".into();
        }
        if legacy {
            // v0.2.0 saved its default-on flags even when a user never chose them.
            // Only a non-default duration records an explicit choice to save clips.
            s.previous_retention = s.audio_retention;
            let keep_audio = s.history_enabled
                && matches!(
                    s.audio_retention,
                    AudioRetention::OneMonth
                        | AudioRetention::ThreeMonths
                        | AudioRetention::SixMonths
                );
            let mut paused = Vec::new();
            if s.history_enabled && !keep_audio {
                paused.push("text history");
            }
            if s.audio_retention == AudioRetention::OneWeek {
                paused.push("weekly audio");
            }
            if s.commands {
                paused.push("commands");
            }
            // Completing enrollment used to start the listener without a separate choice.
            if s.wake_word {
                paused.push("wake word");
            }
            if s.ipc_enabled {
                paused.push("external controls");
            }
            if s.allow_agent_mic_trigger {
                paused.push("external microphone");
            }
            s.legacy_review = (!paused.is_empty()).then(|| paused.join(", "));
            s.setup_complete = false;
            s.history_enabled = keep_audio;
            s.commands = false;
            s.wake_word = false;
            s.ipc_enabled = false;
            s.allow_agent_mic_trigger = false;
            s.allow_external_insert = false;
            s.allow_history_read = false;
            s.allow_vocabulary_read = false;
            s.allow_vocabulary_write = false;
            s.allow_clipboard_snippets = false;
        }
        if !s.history_enabled || s.history_max_entries == 0 {
            s.history_enabled = false;
            s.audio_retention = AudioRetention::Off;
        }
        if s.notetaker_system_audio
            && s.notetaker_audio_mode == crate::system_audio::NotetakerAudioMode::MicOnly
        {
            s.notetaker_audio_mode = crate::system_audio::NotetakerAudioMode::MicAndSystem;
        }
        s.notetaker_system_audio = s.notetaker_audio_mode.uses_system();
        Ok(s)
    }

    pub fn is_damaged(&self) -> bool {
        self.damaged
    }

    pub fn privacy_notice(&self) -> Option<String> {
        if self.damaged {
            return Some("Settings unavailable. Using private defaults. Repair saves a backup and resets settings.".into());
        }
        self.legacy_review.as_ref().map(|prior| {
            format!("Upgrade paused {prior}. Review these settings before turning them back on.")
        })
    }

    pub fn acknowledge_privacy(&mut self) {
        self.legacy_review = None;
    }

    /// The last known window still expires old clips after new audio saves stop.
    pub fn retention_for_pruning(&self) -> AudioRetention {
        if self.audio_retention == AudioRetention::Off {
            self.previous_retention
        } else {
            self.audio_retention
        }
    }

    pub fn sync_retention(&mut self, old: &Self) {
        if !self.history_enabled || self.history_max_entries == 0 {
            self.history_enabled = false;
            self.audio_retention = AudioRetention::Off;
        }
        self.previous_retention = old.retention_for_pruning();
    }

    /// Apply revocations immediately even on a read-only disk. Never grant a failed opt-in.
    pub fn restrict_after_save_failure(&mut self, old: &Self) {
        let mut safe = old.clone();
        safe.commands &= self.commands;
        safe.wake_word &= self.wake_word;
        safe.history_enabled &= self.history_enabled;
        safe.ipc_enabled &= self.ipc_enabled;
        safe.allow_agent_mic_trigger &= self.allow_agent_mic_trigger;
        safe.allow_external_insert &= self.allow_external_insert;
        safe.allow_history_read &= self.allow_history_read;
        safe.allow_vocabulary_read &= self.allow_vocabulary_read;
        safe.allow_vocabulary_write &= self.allow_vocabulary_write;
        safe.allow_clipboard_snippets &= self.allow_clipboard_snippets;
        safe.draw_enabled &= self.draw_enabled;
        safe.notetaker_enabled &= self.notetaker_enabled;
        safe.notetaker_system_audio &= self.notetaker_system_audio;
        safe.notetaker_diarize &= self.notetaker_diarize;
        if !safe.notetaker_system_audio {
            safe.notetaker_audio_mode = crate::system_audio::NotetakerAudioMode::MicOnly;
        } else if !self.notetaker_audio_mode.uses_system() {
            safe.notetaker_audio_mode = crate::system_audio::NotetakerAudioMode::MicOnly;
        }
        safe.allow_notes_read &= self.allow_notes_read;
        safe.llm_modes.enabled &= self.llm_modes.enabled;
        safe.auto_repo_context &= self.auto_repo_context;
        safe.natural_commands &= self.natural_commands;
        if self.audio_retention.duration() < old.audio_retention.duration() {
            safe.audio_retention = self.audio_retention;
        }
        safe.sync_retention(old);
        *self = safe;
    }

    /// All local IPC clients share the same user account. A source label is never an identity.
    pub fn authorize(
        &self,
        method: &IpcMethod,
        active: Option<UtteranceSource>,
    ) -> Result<(), &'static str> {
        use IpcMethod::*;
        if matches!(method, Focus) {
            return Ok(());
        }
        if !self.ipc_enabled {
            return Err("external controls are disabled in Cadence settings");
        }
        match method {
            Focus | Status => Ok(()),
            Last | History { .. } => {
                if self.allow_history_read && self.history_enabled {
                    Ok(())
                } else {
                    Err("saved history access is disabled in Cadence settings")
                }
            }
            NotesList { .. } | NoteGet { .. } | LastDraw => self
                .allow_notes_read
                .then_some(())
                .ok_or("notes and screenshot access is disabled in Cadence settings"),
            GetDictionary | ListSnippets => self
                .allow_vocabulary_read
                .then_some(())
                .ok_or("vocabulary access is disabled in Cadence settings"),
            SetLanguage(_)
            | SetEngine(_)
            | ReloadDictionary
            | SetWorkspaceVocab { .. }
            | AddDictionaryTerm { .. }
            | AddSnippet { .. } => self
                .allow_vocabulary_write
                .then_some(())
                .ok_or("external settings and vocabulary changes are disabled in Cadence settings"),
            Start | Toggle | Stop | Cancel | Dictate { .. } => {
                if !self.allow_agent_mic_trigger {
                    return Err("external microphone access is disabled in Cadence settings");
                }
                if matches!(
                    active,
                    Some(UtteranceSource::Hotkey | UtteranceSource::WakeWord)
                ) {
                    return Err("external controls cannot change a local recording");
                }
                let inserts = matches!(
                    method,
                    Start
                        | Dictate {
                            no_paste: false,
                            ..
                        }
                ) || (matches!(method, Toggle) && active.is_none());
                if inserts && !self.allow_external_insert {
                    return Err("external insertion is disabled in Cadence settings");
                }
                Ok(())
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        ensure!(!self.damaged, "repair settings before saving changes");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    /// Explicit user action only. Never replace an unreadable file or a previous backup.
    pub fn repair(&mut self, path: &Path) -> Result<()> {
        ensure!(self.damaged, "settings do not need repair");
        let bytes = std::fs::read(path)?;
        let backup = path.with_extension(format!(
            "json.{}.bak",
            crate::history::HistoryStore::now_ms()
        ));
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(backup)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        let safe = Self::default();
        safe.save(path)?;
        *self = safe;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_legacy_and_unreadable_never_grant_permissions() {
        let dir = std::env::temp_dir().join(format!("cad-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let defaults = Settings::default();
        assert_eq!(Settings::load(&path), defaults);
        assert!(
            !defaults.history_enabled
                && !defaults.commands
                && !defaults.wake_word
                && !defaults.dev_syntax
                && !defaults.setup_complete
        );
        assert_eq!(defaults.audio_retention, AudioRetention::Off);
        assert!(!defaults.ipc_enabled && !defaults.allow_agent_mic_trigger);
        assert!(!defaults.allow_clipboard_snippets && !defaults.allow_history_read && !defaults.notetaker_system_audio);
        assert!(!defaults.allow_vocabulary_read && !defaults.allow_vocabulary_write);
        assert!(!defaults.draw_enabled && !defaults.notetaker_enabled && !defaults.allow_notes_read);
        assert_eq!(defaults.wake_phrase, "hey cadence");
        assert!(defaults.privacy_blacklist_enabled && defaults.privacy_block_private_windows);
        assert!(defaults.privacy_blacklist.is_empty());
        assert!(!defaults.auto_check_updates);
        assert!(!defaults.llm_modes.enabled);
        assert!(!defaults.auto_repo_context);
        assert!(!defaults.natural_commands);
        assert!(defaults.battery_throttling);
        assert_eq!(defaults.draw_hotkey, "Control+Alt+KeyD");
        assert!(defaults.notetaker_auto_screenshots);
        assert!(defaults.dictionary && defaults.sound_cues);
        assert_eq!(defaults.history_max_entries, 200);
        assert_eq!(defaults.media_action, MediaAction::Keep);
        assert_eq!(defaults.engine_idle_sleep_secs, 300);
        let mut s = Settings {
            language: Some("de".into()),
            mode: Mode::Toggle,
            ..Default::default()
        };
        s.ipc_enabled = true;
        s.allow_agent_mic_trigger = true;
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        for invalid in [
            b"{not json".as_slice(),
            br#"{"schema_version":3,"ipc_enabled":true}"#,
            br#"[]"#,
        ] {
            std::fs::write(&path, invalid).unwrap();
            let broken = Settings::load(&path);
            assert!(broken.is_damaged() && broken.privacy_notice().is_some());
            assert!(!broken.history_enabled && !broken.ipc_enabled);
            assert!(broken.save(&path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), invalid);
        }
        let mut broken = Settings::load(&path);
        broken.repair(&path).unwrap();
        assert_eq!(Settings::load(&path), defaults);
        assert!(std::fs::read_dir(&dir).unwrap().flatten().any(|e| e
            .path()
            .extension()
            .is_some_and(|ext| ext == "bak")
            && std::fs::read(e.path()).unwrap() == b"[]"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_consent_is_reviewed_once_and_expiry_is_preserved() {
        let mut migrated = Settings::parse(
            br#"{"engine":"nano-q4","language":"en","mode":"hold","commands":true,
            "history_enabled":true,"audio_retention":"one_week","ipc_enabled":true,
            "allow_agent_mic_trigger":true,"wake_word":true}"#,
        )
        .unwrap();
        assert_eq!(migrated.engine, "nano-q3");
        assert_eq!(migrated.language.as_deref(), Some("en"));
        assert!(!migrated.history_enabled && !migrated.commands && !migrated.wake_word);
        assert!(!migrated.ipc_enabled && !migrated.allow_agent_mic_trigger);
        assert_eq!(migrated.audio_retention, AudioRetention::Off);
        assert_eq!(migrated.retention_for_pruning(), AudioRetention::OneWeek);
        assert!(migrated.privacy_notice().unwrap().contains("weekly audio"));
        assert_eq!(
            Settings::parse(&serde_json::to_vec(&migrated).unwrap()).unwrap(),
            migrated
        );
        migrated.acknowledge_privacy();
        migrated.history_enabled = true;
        migrated.setup_complete = true;
        let again = Settings::parse(&serde_json::to_vec(&migrated).unwrap()).unwrap();
        assert_eq!(again, migrated);
        assert!(again.privacy_notice().is_none());
        let month =
            Settings::parse(br#"{"history_enabled":true,"audio_retention":"one_month"}"#).unwrap();
        assert!(month.history_enabled);
        let mut private = month.clone();
        private.history_enabled = false;
        private.sync_retention(&month);
        assert_eq!(private.audio_retention, AudioRetention::Off);
        assert_eq!(private.retention_for_pruning(), AudioRetention::OneMonth);
        let denied =
            Settings::parse(br#"{"history_enabled":false,"audio_retention":"one_month"}"#).unwrap();
        assert!(!denied.history_enabled);
        assert_eq!(denied.audio_retention, AudioRetention::Off);
    }

    #[test]
    fn failed_save_only_tightens_access() {
        let old = Settings {
            history_enabled: true,
            audio_retention: AudioRetention::OneWeek,
            allow_vocabulary_write: true,
            ..Settings::default()
        };
        let mut new = old.clone();
        new.ipc_enabled = true;
        new.allow_vocabulary_write = false;
        new.audio_retention = AudioRetention::SixMonths;
        new.restrict_after_save_failure(&old);
        assert!(!new.ipc_enabled && !new.allow_vocabulary_write);
        assert_eq!(new.audio_retention, AudioRetention::OneWeek);
        new.history_enabled = false;
        new.restrict_after_save_failure(&old);
        assert!(!new.history_enabled);
        assert_eq!(new.audio_retention, AudioRetention::Off);
    }

    #[test]
    fn default_hotkey_avoids_alt_space_on_linux() {
        use std::str::FromStr;
        let expected = if cfg!(target_os = "linux") {
            "Control+Alt+Space"
        } else {
            "Alt+Space"
        };
        assert_eq!(default_hotkey(), expected);
        assert_eq!(Settings::default().hotkey, expected);
        assert!(global_hotkey::hotkey::HotKey::from_str(default_hotkey()).is_ok());
        // Saved explicit hotkey values continue deserializing unchanged.
        let saved: Settings = serde_json::from_str(r#"{"hotkey":"Alt+Space"}"#).unwrap();
        assert_eq!(saved.hotkey, "Alt+Space");
    }

    #[test]
    fn settings_migrates_legacy_quiet_gain_to_whisper_mode() {
        let migrated: Settings = serde_json::from_str(r#"{"quiet_gain":true}"#).unwrap();
        assert!(migrated.whisper_mode);
        assert_eq!(migrated.endpoint_profile, crate::vad::EndpointProfile::Dictation);

        let serialized = serde_json::to_value(&migrated).unwrap();
        assert_eq!(serialized["whisper_mode"], true);
        assert!(serialized.get("quiet_gain").is_none());
    }

    #[test]
    fn custom_commands_round_trip_and_default_empty() {
        use crate::commands::{CustomAction, CustomCommand};

        let older: Settings = serde_json::from_str(r#"{"schema_version":1,"commands":true}"#).unwrap();
        assert!(older.custom_commands.is_empty());

        let mut s = Settings::default();
        s.custom_commands = vec![
            CustomCommand {
                phrase: "take a break".into(),
                action: CustomAction::StopListening,
                language: None,
            },
            CustomCommand {
                phrase: "french mode".into(),
                action: CustomAction::SwitchLanguage(Some("fr".into())),
                language: Some("en".into()),
            },
        ];
        let json = serde_json::to_vec(&s).unwrap();
        assert_eq!(Settings::parse(&json).unwrap(), s);
    }

    #[test]
    fn every_external_route_checks_the_desktop_grant() {
        use IpcMethod::*;
        let mut s = Settings::default();
        let request = |source: &str, no_paste| Dictate {
            no_paste,
            language: None,
            timeout_s: 10,
            source: source.into(),
        };
        assert!(s.authorize(&Focus, None).is_ok());
        assert!(s.authorize(&Status, None).is_err());
        s.ipc_enabled = true;
        assert!(s.authorize(&Status, None).is_ok());
        for source in ["cli", "mcp", "ipc", "hotkey"] {
            assert!(s.authorize(&request(source, true), None).is_err());
        }
        for op in [Start, Toggle, Stop, Cancel] {
            assert!(s.authorize(&op, None).is_err());
        }
        s.allow_agent_mic_trigger = true;
        assert!(s.authorize(&request("mcp", true), None).is_ok());
        assert!(s.authorize(&request("cli", false), None).is_err());
        for op in [Start, Toggle] {
            assert!(s.authorize(&op, None).is_err());
        }
        s.allow_external_insert = true;
        for op in [Start, Toggle, Stop, Cancel, request("mcp", false)] {
            assert!(s.authorize(&op, None).is_ok());
            for source in [UtteranceSource::Hotkey, UtteranceSource::WakeWord] {
                assert!(s.authorize(&op, Some(source)).is_err());
            }
        }
        assert!(s.authorize(&Cancel, Some(UtteranceSource::Cli)).is_ok());
        assert!(s.authorize(&Stop, Some(UtteranceSource::Mcp)).is_ok());
        assert!(s.authorize(&Last, None).is_err());
        s.allow_history_read = true;
        assert!(s.authorize(&Last, None).is_err());
        s.history_enabled = true;
        assert!(s
            .authorize(
                &History {
                    query: None,
                    limit: 10
                },
                None
            )
            .is_ok());
        assert!(s.authorize(&Last, None).is_ok());
        for op in [GetDictionary, ListSnippets] {
            assert!(s.authorize(&op, None).is_err());
        }
        s.allow_vocabulary_read = true;
        assert!(s.authorize(&GetDictionary, None).is_ok());
        for op in [
            ReloadDictionary,
            SetLanguage(None),
            SetEngine("nano-q3".into()),
            AddDictionaryTerm {
                from: vec![],
                to: String::new(),
                case_sensitive: false,
            },
            SetWorkspaceVocab {
                workspace: String::new(),
                rules: vec![],
            },
            AddSnippet {
                trigger: String::new(),
                body: String::new(),
                prefix_required: false,
            },
        ] {
            assert!(s.authorize(&op, None).is_err());
        }
        s.allow_vocabulary_write = true;
        assert!(s.authorize(&ReloadDictionary, None).is_ok());
        s.ipc_enabled = false;
        for op in [Start, Toggle, Last, GetDictionary, ReloadDictionary, LastDraw] {
            assert!(s.authorize(&op, None).is_err());
        }
        s.ipc_enabled = true;
        assert!(s.authorize(&NotesList { query: None, limit: 10 }, None).is_err());
        s.allow_notes_read = true;
        assert!(s.authorize(&NotesList { query: None, limit: 10 }, None).is_ok());
        assert!(s.authorize(&NoteGet { id: "n1".into() }, None).is_ok());
        assert!(s.authorize(&LastDraw, None).is_ok());
    }

    #[test]
    fn legacy_notetaker_system_audio_true_migrates_to_mic_and_system() {
        let json = br#"{"schema_version":1,"notetaker_enabled":true,"notetaker_system_audio":true}"#;
        let s = Settings::parse(json).unwrap();
        assert_eq!(
            s.notetaker_audio_mode,
            crate::system_audio::NotetakerAudioMode::MicAndSystem
        );
        assert!(s.notetaker_system_audio);
    }

    #[test]
    fn notetaker_audio_apps_roundtrips_json() {
        let mut s = Settings::default();
        s.notetaker_audio_mode = crate::system_audio::NotetakerAudioMode::SystemOnly;
        s.notetaker_audio_apps = vec!["com.google.Chrome".into(), "com.apple.Safari".into()];
        let data = serde_json::to_vec(&s).unwrap();
        let loaded = Settings::parse(&data).unwrap();
        assert_eq!(
            loaded.notetaker_audio_mode,
            crate::system_audio::NotetakerAudioMode::SystemOnly
        );
        assert!(loaded.notetaker_system_audio);
        assert_eq!(
            loaded.notetaker_audio_apps,
            vec!["com.google.Chrome".to_string(), "com.apple.Safari".to_string()]
        );
    }

    #[test]
    fn notetaker_diarize_defaults_false_and_roundtrips() {
        assert!(!Settings::default().notetaker_diarize);
        let mut s = Settings::default();
        s.notetaker_diarize = true;
        let loaded = Settings::parse(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(loaded.notetaker_diarize);
    }

    #[test]
    fn v04_opt_in_settings_defaults_and_revocation() {
        let minimal = Settings::parse(br#"{"schema_version":1}"#).unwrap();
        assert!(!minimal.llm_modes.enabled);
        assert!(!minimal.auto_repo_context);
        assert!(!minimal.natural_commands);
        assert!(minimal.battery_throttling);

        let mut old = Settings::default();
        old.llm_modes.enabled = true;
        old.auto_repo_context = true;
        old.natural_commands = false;

        let mut attempted = old.clone();
        attempted.llm_modes.enabled = false;
        attempted.auto_repo_context = false;
        attempted.natural_commands = true;
        attempted.restrict_after_save_failure(&old);
        assert!(!attempted.llm_modes.enabled);
        assert!(!attempted.auto_repo_context);
        assert!(!attempted.natural_commands);
    }
}
