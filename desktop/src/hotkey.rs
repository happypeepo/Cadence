//! Push-to-talk on the global hotkey. Hold: talk while the key is down. Toggle: tap to start, tap to stop.
//! Hold mode also accepts a tap (released within HOLD_MIN) as a toggle, like the phone app's button.

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const HOLD_MIN: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Hold,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
}

/// What to do on a key event. `listening`: whether an utterance is open. `held`: how long the key was down
/// (for a release).
pub fn on_key(mode: Mode, listening: bool, pressed: bool, held: Duration) -> Option<Action> {
    match (mode, pressed, listening) {
        (_, true, false) => Some(Action::Start),
        (Mode::Toggle, true, true) => Some(Action::Stop),
        (Mode::Hold, true, true) => Some(Action::Stop), // a second tap ends a tapped utterance
        (Mode::Hold, false, true) if held >= HOLD_MIN => Some(Action::Stop),
        _ => None,
    }
}

/// The global-hotkey accelerator ("Alt+Space") for a key press in the window, or why it can't be one.
pub fn accelerator(s: &cpui::Shortcut) -> Result<String, &'static str> {
    use cpui::{Key, KeyCode};
    let key = match s.key {
        KeyCode::Char(c) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase().to_string(),
        KeyCode::Named(k) => match k {
            Key::Space => "Space".into(),
            Key::Enter => "Enter".into(),
            Key::Tab => "Tab".into(),
            Key::F1 => "F1".into(), Key::F2 => "F2".into(), Key::F3 => "F3".into(), Key::F4 => "F4".into(),
            Key::F5 => "F5".into(), Key::F6 => "F6".into(), Key::F7 => "F7".into(), Key::F8 => "F8".into(),
            Key::F9 => "F9".into(), Key::F10 => "F10".into(), Key::F11 => "F11".into(), Key::F12 => "F12".into(),
            _ => return Err("use a letter, digit, space or function key"),
        },
        _ => return Err("use a letter, digit, space or function key"),
    };
    let m = s.mods;
    let mods: Vec<&str> = [(m.cmd, "Cmd"), (m.ctrl, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift")]
        .into_iter().filter(|(on, _)| *on).map(|(_, n)| n).collect();
    if mods.is_empty() && !(key.starts_with('F') && key.len() > 1) {
        return Err("add a modifier (⌘ ⌥ ⌃ ⇧) or use a function key, so normal typing isn't captured");
    }
    Ok(mods.into_iter().chain([key.as_str()]).collect::<Vec<_>>().join("+"))
}

/// "Alt+Space" -> "⌥ space" on macOS, "alt+space" elsewhere.
pub fn display(accelerator: &str) -> String {
    accelerator.split('+').map(|k| {
        let k = k.to_ascii_lowercase();
        if !cfg!(target_os = "macos") {
            return k;
        }
        match k.as_str() {
            "alt" | "option" => "⌥".into(),
            "shift" => "⇧".into(),
            "cmd" | "command" | "super" | "cmdorctrl" | "commandorcontrol" => "⌘".into(),
            "ctrl" | "control" => "⌃".into(),
            _ => k,
        }
    }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    const SHORT: Duration = Duration::from_millis(100);
    const LONG: Duration = Duration::from_secs(2);

    #[test]
    fn hold_talks_while_down() {
        assert_eq!(on_key(Mode::Hold, false, true, Duration::ZERO), Some(Start));
        assert_eq!(on_key(Mode::Hold, true, false, LONG), Some(Stop));
    }

    #[test]
    fn hold_mode_tap_acts_as_toggle() {
        assert_eq!(on_key(Mode::Hold, false, true, Duration::ZERO), Some(Start));
        assert_eq!(on_key(Mode::Hold, true, false, SHORT), None); // quick release keeps listening
        assert_eq!(on_key(Mode::Hold, true, true, Duration::ZERO), Some(Stop)); // second tap ends it
        assert_eq!(on_key(Mode::Hold, false, false, SHORT), None); // its release does nothing
    }

    #[test]
    fn accelerators_from_key_presses_parse_as_global_hotkeys() {
        use cpui::{Key, KeyCode, Mods, Shortcut};
        use std::str::FromStr;
        let press = |key, cmd, alt, shift| Shortcut { mods: Mods { cmd, ctrl: false, alt, shift }, key };
        for (s, want) in [
            (press(KeyCode::Named(Key::Space), false, true, false), "Alt+Space"),
            (press(KeyCode::Char('d'), true, false, true), "Cmd+Shift+D"),
            (press(KeyCode::Named(Key::F5), false, false, false), "F5"),
            (press(KeyCode::Char('7'), false, true, false), "Alt+7"),
        ] {
            let acc = accelerator(&s).unwrap();
            assert_eq!(acc, want);
            global_hotkey::hotkey::HotKey::from_str(&acc).unwrap();
        }
        assert!(accelerator(&press(KeyCode::Char('a'), false, false, false)).is_err()); // plain typing
        assert!(accelerator(&press(KeyCode::Char('f'), false, false, false)).is_err()); // bare 'F' is not a function key
        assert!(accelerator(&press(KeyCode::Char('F'), false, false, false)).is_err());
        assert!(accelerator(&press(KeyCode::Named(Key::Left), true, false, false)).is_err());
        assert!(global_hotkey::hotkey::HotKey::from_str("Alt+Space").is_ok()); // the default setting
    }

    #[test]
    fn toggle_ignores_releases() {
        assert_eq!(on_key(Mode::Toggle, false, true, Duration::ZERO), Some(Start));
        assert_eq!(on_key(Mode::Toggle, true, false, LONG), None);
        assert_eq!(on_key(Mode::Toggle, true, true, Duration::ZERO), Some(Stop));
    }
}
