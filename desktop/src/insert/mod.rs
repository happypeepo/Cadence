//! Puts the transcript into the focused app: copy it to the clipboard, press the paste shortcut, then put the
//! user's clipboard back. This is how Handy and VoiceInk do it; it works in nearly every app (AX insertion
//! fails in Electron and browser fields).

use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;

/// Apps read the clipboard asynchronously after the paste key; restoring sooner can paste the old text.
const RESTORE_AFTER: Duration = Duration::from_millis(300);

pub const RESTORE_DELAY: Duration = RESTORE_AFTER;

pub(crate) const MAX_SNAPSHOT_BYTES: usize = 25 * 1024 * 1024;

pub struct CommandOutcome {
    pub updated_last_text: Option<String>,
    pub clipboard_restore: Option<(String, Saved)>,
}

/// Pastes `text` into the focused app and restores the clipboard 300 ms later. Blocks for that long.
/// Call on the main thread (see `paste`).
pub fn insert(text: &str) -> Result<()> {
    if let Some(saved) = paste(text)? {
        sleep(RESTORE_AFTER);
        restore(text, saved)?;
    }
    Ok(())
}

#[cfg(any(test, target_os = "macos"))]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
mod linux;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use linux as platform;

pub use platform::{execute_command, paste, restore, Saved};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Command;

    #[test]
    fn paste_empty_text_is_a_noop() {
        assert!(paste("").unwrap().is_none());
    }

    #[test]
    fn noop_commands_succeed_without_input_events() {
        let stop = execute_command(&Command::StopListening, Some("hello")).unwrap();
        assert!(stop.updated_last_text.is_none());
        assert!(stop.clipboard_restore.is_none());

        let lang = execute_command(&Command::SwitchLanguage(Some("fr".into())), Some("hello")).unwrap();
        assert!(lang.updated_last_text.is_none());
        assert!(lang.clipboard_restore.is_none());
    }
}
