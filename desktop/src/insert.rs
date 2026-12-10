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

use crate::commands::{capitalize_first, Command};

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

pub struct CommandOutcome {
    pub updated_last_text: Option<String>,
    pub clipboard_restore: Option<(String, Saved)>,
}

fn new_enigo() -> Result<Enigo> {
    Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("can't send keystrokes ({e}); allow Cadence under Privacy & Security > Accessibility"))
}

fn send_combo(keys: &mut Enigo, modifier: Key, ch: char) -> Result<()> {
    keys.key(modifier, Direction::Press)?;
    let r = keys.key(Key::Unicode(ch), Direction::Click);
    keys.key(modifier, Direction::Release)?;
    r?;
    Ok(())
}

/// Executes an editing or control voice command on the main thread via keystrokes.
pub fn execute_command(cmd: &Command, last_text: Option<&str>) -> Result<CommandOutcome> {
    let mut keys = new_enigo()?;
    let mut outcome = CommandOutcome { updated_last_text: None, clipboard_restore: None };
    match cmd {
        Command::NewLine | Command::Send => keys.key(Key::Return, Direction::Click)?,
        Command::NewParagraph => {
            keys.key(Key::Return, Direction::Click)?;
            keys.key(Key::Return, Direction::Click)?;
        }
        Command::Undo => send_combo(&mut keys, PASTE_MODIFIER, 'z')?,
        Command::DeleteThat => {
            if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                for _ in 0..t.chars().count() {
                    keys.key(Key::Backspace, Direction::Click)?;
                }
                outcome.updated_last_text = Some(String::new());
            } else {
                send_combo(&mut keys, PASTE_MODIFIER, 'z')?;
            }
        }
        Command::SelectLastSentence => {
            if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                keys.key(Key::Shift, Direction::Press)?;
                for _ in 0..t.chars().count() {
                    if let Err(e) = keys.key(Key::LeftArrow, Direction::Click) {
                        let _ = keys.key(Key::Shift, Direction::Release);
                        return Err(e.into());
                    }
                }
                keys.key(Key::Shift, Direction::Release)?;
            }
        }
        Command::CapitalizeThat => {
            if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                for _ in 0..t.chars().count() {
                    keys.key(Key::Backspace, Direction::Click)?;
                }
                let cap = capitalize_first(t);
                if let Some(saved) = paste(&cap)? {
                    outcome.clipboard_restore = Some((cap.clone(), saved));
                }
                outcome.updated_last_text = Some(cap);
            }
        }
        Command::StopListening | Command::SwitchLanguage(_) => {}
    }
    Ok(outcome)
}
