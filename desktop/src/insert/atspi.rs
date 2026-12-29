//! Experimental AT-SPI delivery. Only a unique, focused plain entry in the active
//! frame is eligible. Use unique bus names, not application names or window titles.
use super::{validate_selection_replace, DeliveryError, MAX_SELECTION_BYTES};
use atspi_common::{Role, State, StateSet};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use zbus::{
    blocking::{connection::Builder, Connection, Proxy},
    zvariant::OwnedObjectPath,
};

type Node = (String, OwnedObjectPath);
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const TEXT: &str = "org.a11y.atspi.Text";
const TIMEOUT: Duration = Duration::from_millis(250);

pub struct Target {
    bus: Connection,
    snapshot: Snapshot,
}
#[derive(PartialEq)]
struct Snapshot {
    window: Node,
    field: Node,
    caret: i32,
    length: i32,
    selection: Option<(i32, i32)>,
}

fn proxy<'a>(bus: &'a Connection, node: &'a Node, interface: &'static str) -> Option<Proxy<'a>> {
    if !node.0.starts_with(':') {
        return None;
    }
    Proxy::new(bus, node.0.as_str(), node.1.as_str(), interface).ok()
}

fn focused(bus: &Connection) -> Option<Snapshot> {
    focused_at(bus, false)
}

fn active_window(bus: &Connection, start: Instant) -> Option<Node> {
    let root = Proxy::new(
        bus,
        "org.a11y.atspi.Registry",
        "/org/a11y/atspi/accessible/root",
        ACCESSIBLE,
    )
    .ok()?;
    let apps: Vec<Node> = root.call("GetChildren", &()).ok()?;
    let mut active = None;
    for app in apps {
        if start.elapsed() > TIMEOUT {
            return None;
        }
        let Some(app_proxy) = proxy(bus, &app, ACCESSIBLE) else {
            continue;
        };
        let Ok(windows) = app_proxy.call::<_, _, Vec<Node>>("GetChildren", &()) else {
            continue;
        };
        for window in windows {
            if start.elapsed() > TIMEOUT {
                return None;
            }
            let Some(p) = proxy(bus, &window, ACCESSIBLE) else {
                continue;
            };
            let Ok(state) = p.call::<_, _, StateSet>("GetState", &()) else {
                continue;
            };
            if state.contains(State::Active) {
                if active.is_some() || window.0 != app.0 {
                    return None;
                }
                active = Some(window.clone());
            }
        }
    }
    active
}

fn is_password_node(role: Role, attrs: Option<&HashMap<String, String>>) -> bool {
    if role == Role::PasswordText {
        return true;
    }
    attrs.is_some_and(|map| {
        map.get("text-input-type")
            .is_some_and(|v| v.eq_ignore_ascii_case("password"))
    })
}

/// Checks whether the currently focused AT-SPI element is a password input (`Role::PasswordText`
/// or `text-input-type:password` attribute), independent of `CADENCE_EXPERIMENTAL_INSERT`.
#[cfg(not(test))]
pub(crate) fn focused_field_is_secure() -> bool {
    let Some(bus) = connect_atspi_bus() else {
        return false;
    };
    let start = Instant::now();
    let Some(window) = active_window(&bus, start) else {
        return false;
    };
    let mut stack = vec![window.clone()];
    let mut budget = 256usize;
    while let Some(node) = stack.pop() {
        if budget == 0 || start.elapsed() > TIMEOUT || window.0 != node.0 {
            return false;
        }
        budget -= 1;
        let Some(p) = proxy(&bus, &node, ACCESSIBLE) else {
            continue;
        };
        let Ok(state) = p.call::<_, _, StateSet>("GetState", &()) else {
            continue;
        };
        if state.contains(State::Focused) {
            let Ok(role) = p.call::<_, _, Role>("GetRole", &()) else {
                return false;
            };
            let attrs: Option<HashMap<String, String>> = p.call("GetAttributes", &()).ok();
            return is_password_node(role, attrs.as_ref());
        }
        if let Ok(children) = p.call::<_, _, Vec<Node>>("GetChildren", &()) {
            if stack.len() + children.len() <= budget {
                stack.extend(children);
            }
        }
    }
    false
}

fn is_editable_text_role(role: Role, attrs: Option<&HashMap<String, String>>) -> bool {
    !is_password_node(role, attrs) && matches!(role, Role::Entry | Role::Text)
}

fn focused_at(bus: &Connection, with_selection: bool) -> Option<Snapshot> {
    let start = Instant::now();
    let window = active_window(bus, start)?;
    let mut stack = vec![window.clone()];
    let mut found = None;
    let mut budget = 256;
    while let Some(node) = stack.pop() {
        if budget == 0 || start.elapsed() > TIMEOUT || window.0 != node.0 {
            return None;
        }
        budget -= 1;
        let p = proxy(bus, &node, ACCESSIBLE)?;
        let state: StateSet = p.call("GetState", &()).ok()?;
        if state.contains(State::Focused) {
            let role: Role = p.call("GetRole", &()).ok()?;
            let attrs: Option<HashMap<String, String>> = p.call("GetAttributes", &()).ok();
            if found.is_some()
                || !is_editable_text_role(role, attrs.as_ref())
                || !state.contains(
                    State::Editable
                        | State::Enabled
                        | State::Sensitive
                        | State::Showing
                        | State::Visible,
                )
                || state.contains(State::Defunct)
                || state.contains(State::Stale)
            {
                return None;
            }
            let t = proxy(bus, &node, TEXT)?;
            let selections: i32 = t.call("GetNSelections", &()).ok()?;
            let caret: i32 = t.get_property("CaretOffset").ok()?;
            let length: i32 = t.get_property("CharacterCount").ok()?;
            let selection = if with_selection {
                if selections != 1 {
                    return None;
                }
                let (start, end): (i32, i32) = t.call("GetSelection", &(0i32,)).ok()?;
                if start < 0 || end <= start || end > length {
                    return None;
                }
                Some((start, end))
            } else {
                if selections != 0 {
                    return None;
                }
                None
            };
            if caret < 0 || caret > length {
                return None;
            }
            found = Some(Snapshot {
                window: window.clone(),
                field: node.clone(),
                caret,
                length,
                selection,
            });
        } else {
            let children: Vec<Node> = p.call("GetChildren", &()).ok()?;
            if stack.len() + children.len() > budget {
                return None;
            }
            stack.extend(children);
        }
    }
    // A tree walk can outlive the original focus. Recheck before returning.
    let target = found?;
    let window_state: StateSet = proxy(bus, &target.window, ACCESSIBLE)?
        .call("GetState", &())
        .ok()?;
    if !window_state.contains(State::Active) {
        return None;
    }
    let t = proxy(bus, &target.field, TEXT)?;
    let caret: i32 = t.get_property("CaretOffset").ok()?;
    let selections: i32 = t.call("GetNSelections", &()).ok()?;
    let selection = if with_selection {
        if selections != 1 {
            return None;
        }
        let range: (i32, i32) = t.call("GetSelection", &(0i32,)).ok()?;
        Some(range)
    } else {
        if selections != 0 {
            return None;
        }
        None
    };
    let state: StateSet = proxy(bus, &target.field, ACCESSIBLE)?
        .call("GetState", &())
        .ok()?;
    if caret != target.caret
        || selection != target.selection
        || !state.contains(State::Focused | State::Editable | State::Enabled)
        || start.elapsed() > TIMEOUT
    {
        return None;
    }
    drop(t);
    Some(target)
}

fn connect_atspi_bus() -> Option<Connection> {
    let session = Builder::session()
        .ok()?
        .method_timeout(TIMEOUT)
        .build()
        .ok()?;
    let address: String = Proxy::new(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus")
        .ok()?
        .call("GetAddress", &())
        .ok()?;
    if !address.starts_with("unix:") || address.contains(';') {
        return None;
    }
    Builder::address(address.as_str())
        .ok()?
        .method_timeout(TIMEOUT)
        .build()
        .ok()
}

fn connect_atspi() -> Option<Connection> {
    if cfg!(test)
        || std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref()
            != Some(std::ffi::OsStr::new("1"))
    {
        return None;
    }
    connect_atspi_bus()
}

fn read_selection(bus: &Connection, field: &Node, start: i32, end: i32) -> Option<String> {
    if start < 0 || end <= start || (end - start) as usize > MAX_SELECTION_BYTES {
        return None;
    }
    let t = proxy(bus, field, TEXT)?;
    let text: String = t.call("GetText", &(start, end)).ok()?;
    (!text.trim().is_empty() && text.len() <= MAX_SELECTION_BYTES).then_some(text)
}

pub fn capture_target() -> Option<Target> {
    let bus = connect_atspi()?;
    let snapshot = focused(&bus)?;
    Some(Target { bus, snapshot })
}

pub(crate) fn capture_selection() -> Option<(Target, String)> {
    let bus = connect_atspi()?;
    let snapshot = focused_at(&bus, true)?;
    let (start, end) = snapshot.selection?;
    let text = read_selection(&bus, &snapshot.field, start, end)?;
    if focused_at(&bus, true).as_ref()? != &snapshot {
        return None;
    }
    Some((Target { bus, snapshot }, text))
}

pub(crate) fn replace_selection(
    target: &Target,
    expected_original: &str,
    replacement: &str,
) -> Result<(), DeliveryError> {
    let s = &target.snapshot;
    if replacement.trim().is_empty()
        || replacement.len() > MAX_SELECTION_BYTES
        || replacement.chars().any(char::is_control)
    {
        return Err(DeliveryError::Unavailable);
    }
    let (start, end) = s.selection.ok_or(DeliveryError::Unavailable)?;
    let current = focused_at(&target.bus, true);
    let same_field = current.as_ref() == Some(s);
    let current_sel = current
        .as_ref()
        .and_then(|cur| {
            let (cs, ce) = cur.selection?;
            read_selection(&target.bus, &cur.field, cs, ce)
        })
        .unwrap_or_default();
    validate_selection_replace(same_field, &current_sel, expected_original)?;
    let editable = proxy(&target.bus, &s.field, "org.a11y.atspi.EditableText")
        .ok_or(DeliveryError::Unavailable)?;
    let deleted: zbus::Result<bool> = editable.call("DeleteText", &(start, end));
    if !matches!(deleted, Ok(true)) {
        return Err(DeliveryError::Uncertain);
    }
    let inserted: zbus::Result<bool> =
        editable.call("InsertText", &(start, replacement, replacement.len() as i32));
    if matches!(inserted, Ok(true)) {
        Ok(())
    } else {
        Err(DeliveryError::Uncertain)
    }
}

pub(super) fn deliver(target: &Target, text: &str) -> Result<(), DeliveryError> {
    let s = &target.snapshot;
    if text.is_empty() || text.len() > 65535 || text.chars().any(char::is_control) {
        return Err(DeliveryError::Unavailable);
    }
    if focused(&target.bus).as_ref() != Some(s) {
        return Err(DeliveryError::Changed);
    }
    if let Some(editable) = proxy(&target.bus, &s.field, "org.a11y.atspi.EditableText") {
        let result: zbus::Result<bool> =
            editable.call("InsertText", &(s.caret, text, text.len() as i32));
        if matches!(result, Ok(true)) {
            return Ok(());
        }
    }

    // Fallback on Wayland (or headless Mutter test sessions): re-verify the exact focused field
    // right before sending keyboard events over libei (RemoteDesktop portal / Mutter EIS).
    if !super::wayland_ei::is_fallback_eligible() {
        return Err(DeliveryError::Uncertain);
    }
    if focused(&target.bus).as_ref() != Some(s) {
        return Err(DeliveryError::Changed);
    }
    if super::wayland_ei::deliver_text(text).is_err() {
        return Err(DeliveryError::Unavailable);
    }

    let deadline = Instant::now() + Duration::from_millis(120);
    while Instant::now() < deadline {
        if let Some(t) = proxy(&target.bus, &s.field, TEXT) {
            let new_len: i32 = t.get_property("CharacterCount").unwrap_or(s.length);
            let new_caret: i32 = t.get_property("CaretOffset").unwrap_or(s.caret);
            if new_len > s.length || new_caret != s.caret {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(DeliveryError::Uncertain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editable_text_role_accepts_entry_and_text_but_rejects_passwords_and_labels() {
        assert!(is_editable_text_role(Role::Entry, None));
        assert!(is_editable_text_role(Role::Text, None));
        assert!(!is_editable_text_role(Role::PasswordText, None));
        assert!(!is_editable_text_role(Role::Label, None));

        let mut attrs = HashMap::new();
        attrs.insert("text-input-type".to_string(), "password".to_string());
        assert!(!is_editable_text_role(Role::Text, Some(&attrs)));
        assert!(!is_editable_text_role(Role::Entry, Some(&attrs)));
    }

    #[test]
    fn password_node_detects_role_and_input_type_attribute() {
        assert!(is_password_node(Role::PasswordText, None));
        assert!(!is_password_node(Role::Entry, None));

        let mut attrs = HashMap::new();
        attrs.insert("text-input-type".to_string(), "password".to_string());
        assert!(is_password_node(Role::Entry, Some(&attrs)));

        attrs.insert("text-input-type".to_string(), "text".to_string());
        assert!(!is_password_node(Role::Entry, Some(&attrs)));
    }
}
