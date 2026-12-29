//! Automatic delivery is only supported when the *original field* can be addressed.
//! Window-level or synthetic keyboard events can reach a different field after a focus change, so macOS
//! re-checks the field right before typing and sends keys to its process only.

use anyhow::{Context, Result};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DeliveryError {
    Unavailable,
    Changed,
    Uncertain,
}

impl DeliveryError {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::Unavailable => "No verified editable field. Use Copy.",
            Self::Changed => "The original field or selection changed. Use Copy.",
            Self::Uncertain => {
                "Insertion may have succeeded. Check the original field before copying."
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{capture_selection, expose_fields_on_activation, replace_selection};
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) use macos::frontmost_app_metadata;
#[cfg(target_os = "macos")]
pub use macos::{
    accessibility_trusted, capture_target, clipboard_text, request_accessibility, Target,
};

// Keep the Wayland discovery tests. The legacy key-injection backends are intentionally
// disconnected until they can validate a specific destination.
#[cfg(target_os = "linux")]
mod atspi;
#[cfg(target_os = "linux")]
pub(crate) use atspi::{capture_selection, replace_selection};
#[cfg(all(target_os = "linux", not(test)))]
pub(crate) use atspi::focused_field_is_secure;
#[cfg(any(target_os = "linux", test))]
mod wayland_ei;
#[cfg(test)]
mod linux;
#[cfg(windows)]
mod win_edit;
#[cfg(windows)]
pub(crate) use win_edit::{capture_selection, replace_selection};
#[cfg(all(windows, not(test)))]
pub(crate) use win_edit::focused_field_is_secure;

pub(crate) const MAX_SELECTION_BYTES: usize = 6_000;

pub(crate) fn active_app_id() -> Option<String> {
    crate::privacy::focused_app_info().and_then(|i| i.app_id)
}

#[cfg(any(target_os = "linux", windows, test))]
pub(crate) fn validate_selection_replace(
    same_field: bool,
    current_sel: &str,
    expected: &str,
) -> Result<(), DeliveryError> {
    if expected.is_empty() || expected.len() > MAX_SELECTION_BYTES {
        return Err(DeliveryError::Unavailable);
    }
    if !same_field || current_sel != expected {
        return Err(DeliveryError::Changed);
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) fn capture_selection() -> Option<(Target, String)> {
    None
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) fn replace_selection(
    _target: &Target,
    _expected_original: &str,
    _replacement: &str,
) -> Result<(), DeliveryError> {
    Err(DeliveryError::Unavailable)
}

#[cfg(not(target_os = "macos"))]
mod manual {
    #[cfg(target_os = "linux")]
    pub use super::atspi::{capture_target, Target};
    #[cfg(windows)]
    pub use super::win_edit::{capture_target, Target};
    #[cfg(not(any(windows, target_os = "linux")))]
    pub enum Target {}

    #[cfg(not(any(windows, target_os = "linux")))]
    pub fn capture_target() -> Option<Target> {
        None
    }

    pub fn accessibility_trusted() -> bool {
        false
    }

    pub fn request_accessibility() -> bool {
        false
    }

    // No reliable check for concealed pasteboard items in our other adapters yet.
    pub fn clipboard_text() -> Option<String> {
        None
    }
}
#[cfg(not(target_os = "macos"))]
pub use manual::*;

/// Also used by the interactive TextEdit smoke test.
pub fn insert(text: &str) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let target = capture_target().context("No verified editable field. Use Copy instead.")?;
    paste_to_target(&target, text)
}

pub fn paste_to_target(target: &Target, text: &str) -> Result<()> {
    dispatch(target, text).map_err(|error| anyhow::anyhow!(error.message()))
}

pub(crate) fn dispatch(target: &Target, text: &str) -> Result<(), DeliveryError> {
    if text.is_empty() {
        return Err(DeliveryError::Unavailable);
    }
    #[cfg(target_os = "macos")]
    return macos::deliver(target, text);
    #[cfg(windows)]
    return win_edit::deliver(target, text);
    #[cfg(target_os = "linux")]
    return atspi::deliver(target, text);
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    match *target {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn empty_text_never_queries_a_target() {
        super::insert("").unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unverified_platforms_offer_manual_copy_only() {
        assert!(super::capture_target().is_none());
        assert!(super::insert("hello").is_err());
        assert!(super::clipboard_text().is_none());
    }

    #[test]
    fn selection_guard_rejects_empty_oversized_or_changed_selection() {
        use super::{validate_selection_replace, DeliveryError, MAX_SELECTION_BYTES};

        assert_eq!(MAX_SELECTION_BYTES, 6_000);
        assert_eq!(
            validate_selection_replace(true, "hello", "hello"),
            Ok(())
        );
        assert_eq!(
            validate_selection_replace(true, "", ""),
            Err(DeliveryError::Unavailable)
        );
        let oversized = "a".repeat(MAX_SELECTION_BYTES + 1);
        assert_eq!(
            validate_selection_replace(true, &oversized, &oversized),
            Err(DeliveryError::Unavailable)
        );
        assert_eq!(
            validate_selection_replace(false, "hello", "hello"),
            Err(DeliveryError::Changed)
        );
        assert_eq!(
            validate_selection_replace(true, "hello world", "hello"),
            Err(DeliveryError::Changed)
        );
    }
}
