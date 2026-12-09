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
    fn toggle_ignores_releases() {
        assert_eq!(on_key(Mode::Toggle, false, true, Duration::ZERO), Some(Start));
        assert_eq!(on_key(Mode::Toggle, true, false, LONG), None);
        assert_eq!(on_key(Mode::Toggle, true, true, Duration::ZERO), Some(Stop));
    }
}
