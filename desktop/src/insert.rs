//! Puts the transcript into the focused app: copy it to the clipboard, press the paste shortcut, then put the
//! user's clipboard back. This is how Handy and VoiceInk do it; it works in nearly every app (AX insertion
//! fails in Electron and browser fields).
//!
//! shortcut: only a text clipboard is restored; an image or file on the clipboard is replaced by the
//! transcript. Restoring every pasteboard type needs NSPasteboard directly; do it if users report it.

use std::thread::sleep;
use std::time::Duration;

use anyhow::{anyhow, Result};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};

/// Apps read the clipboard asynchronously after the paste key; restoring sooner can paste the old text.
const RESTORE_AFTER: Duration = Duration::from_millis(300);

#[cfg(target_os = "macos")]
const PASTE_MODIFIER: Key = Key::Meta;
#[cfg(not(target_os = "macos"))]
const PASTE_MODIFIER: Key = Key::Control;

/// Pastes `text` into the focused app and restores the clipboard 300 ms later. Blocks for that long.
/// Call on the main thread (see `paste`).
pub fn insert(text: &str) -> Result<()> {
    if let Some(saved) = paste(text)? {
        sleep(RESTORE_AFTER);
        restore(text, saved)?;
    }
    Ok(())
}

/// The user's clipboard before a paste, to put back with `restore`.
pub struct Saved(Option<String>);

/// Copies `text` and presses the paste shortcut. Returns the user's previous clipboard (None for empty text).
/// macOS: must run on the main thread; enigo reads the keyboard layout to find "V", and the system asserts
/// that happens on the main queue (it crashed the app from a worker thread).
pub fn paste(text: &str) -> Result<Option<Saved>> {
    if text.is_empty() {
        return Ok(None);
    }
    // On macOS this fails until the app has Accessibility permission (System Settings > Privacy & Security
    // > Accessibility); the first failure opens that prompt.
    let mut keys = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("can't send keystrokes ({e}); allow Cadence under Privacy & Security > Accessibility"))?;
    let mut clipboard = arboard::Clipboard::new()?;
    let saved = clipboard.get_text().ok();
    clipboard.set_text(text)?;
    sleep(Duration::from_millis(20)); // let the pasteboard change land before the paste reads it
    keys.key(PASTE_MODIFIER, Direction::Press)?;
    let pasted = keys.key(Key::Unicode('v'), Direction::Click);
    keys.key(PASTE_MODIFIER, Direction::Release)?;
    pasted?;
    Ok(Some(Saved(saved)))
}

/// Puts the user's clipboard back after `RESTORE_AFTER`, unless something else changed it meanwhile.
/// Any thread.
pub fn restore(text: &str, saved: Saved) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()?;
    if clipboard.get_text().ok().as_deref() == Some(text) {
        match saved.0 {
            Some(s) => clipboard.set_text(s)?,
            None => clipboard.clear()?,
        }
    }
    Ok(())
}

pub const RESTORE_DELAY: Duration = RESTORE_AFTER;
