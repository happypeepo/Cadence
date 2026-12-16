//! Experimental AT-SPI delivery. Only a unique, focused plain entry in the active
//! frame is eligible. Use unique bus names, not application names or window titles.
use super::DeliveryError;
use atspi_common::{Role, State, StateSet};
use std::time::{Duration, Instant};
use zbus::{
    blocking::{connection::Builder, Connection, Proxy},
    zvariant::OwnedObjectPath,
};

type Node = (String, OwnedObjectPath);
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const TEXT: &str = "org.a11y.atspi.Text";
const TIMEOUT: Duration = Duration::from_millis(60);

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
}

fn proxy<'a>(bus: &'a Connection, node: &'a Node, interface: &'static str) -> Option<Proxy<'a>> {
    if !node.0.starts_with(':') {
        return None;
    }
    Proxy::new(bus, node.0.as_str(), node.1.as_str(), interface).ok()
}

fn focused(bus: &Connection) -> Option<Snapshot> {
    let start = Instant::now();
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
        let windows: Vec<Node> = proxy(bus, &app, ACCESSIBLE)?
            .call("GetChildren", &())
            .ok()?;
        for window in windows {
            if start.elapsed() > TIMEOUT {
                return None;
            }
            let p = proxy(bus, &window, ACCESSIBLE)?;
            let state: StateSet = p.call("GetState", &()).ok()?;
            if state.contains(State::Active) {
                if active.is_some() || window.0 != app.0 {
                    return None;
                }
                active = Some(window.clone());
            }
        }
    }
    let window = active?;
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
            if found.is_some()
                || role != Role::Entry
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
            if selections != 0 || caret < 0 || caret > length {
                return None;
            }
            found = Some(Snapshot {
                window: window.clone(),
                field: node.clone(),
                caret,
                length,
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
    let state: StateSet = proxy(bus, &target.field, ACCESSIBLE)?
        .call("GetState", &())
        .ok()?;
    if caret != target.caret
        || selections != 0
        || !state.contains(State::Focused | State::Editable | State::Enabled)
        || start.elapsed() > TIMEOUT
    {
        return None;
    }
    drop(t);
    Some(target)
}

pub fn capture_target() -> Option<Target> {
    if cfg!(test)
        || std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref()
            != Some(std::ffi::OsStr::new("1"))
    {
        return None;
    }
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
    let bus = Builder::address(address.as_str())
        .ok()?
        .method_timeout(TIMEOUT)
        .build()
        .ok()?;
    let snapshot = focused(&bus)?;
    Some(Target { bus, snapshot })
}

pub(super) fn deliver(target: &Target, text: &str) -> Result<(), DeliveryError> {
    let s = &target.snapshot;
    if text.is_empty() || text.len() > 65535 || text.chars().any(char::is_control) {
        return Err(DeliveryError::Unavailable);
    }
    let editable = proxy(&target.bus, &s.field, "org.a11y.atspi.EditableText")
        .ok_or(DeliveryError::Unavailable)?;
    if focused(&target.bus).as_ref() != Some(s) {
        return Err(DeliveryError::Changed);
    }
    let result: zbus::Result<bool> =
        editable.call("InsertText", &(s.caret, text, text.len() as i32));
    if matches!(result, Ok(true)) {
        Ok(())
    } else {
        Err(DeliveryError::Uncertain)
    }
}
