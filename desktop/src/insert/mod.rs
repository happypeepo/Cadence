//! Automatic delivery is only supported when the *original field* can be addressed.
//! Window-level or synthetic keyboard events can reach a different field after a focus change.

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
            Self::Uncertain => "Insertion may have succeeded. Check the original field before copying.",
        }
    }
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::bundle_id;
#[cfg(target_os = "macos")]
pub use macos::{accessibility_trusted, capture_target, clipboard_text, request_accessibility, Target};

// Keep the Wayland discovery tests. The legacy key-injection backends are intentionally
// disconnected until they can validate a specific destination.
#[cfg(test)]
mod linux;

#[cfg(not(target_os = "macos"))]
mod manual {
    pub enum Target {}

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
    #[cfg(not(target_os = "macos"))]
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
}
