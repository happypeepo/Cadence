//! Types into the field that was focused when dictation began. UI Automation identifies the field and confirms the
//! text arrived; it cannot insert at the cursor, so `SendInput` does the typing. The clipboard is never used.
//! UI Automation calls wait on the other app, so they run on one worker thread.
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{validate_selection_replace, DeliveryError, MAX_SELECTION_BYTES};
use windows::core::{Error, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// How long a browser gets to switch its accessibility on after the first question. The user is speaking meanwhile.
const WAKE: Duration = Duration::from_millis(1500);
const KEYS_UP: Duration = Duration::from_millis(600);
const LAND: Duration = Duration::from_millis(1000);
/// Longest the app waits for a delivery. Nothing is typed after this.
const DEADLINE: Duration = Duration::from_millis(2500);
const TAIL: usize = 64;
const CHUNK: usize = 512;

const WAITING: u8 = 0;
const TYPING: u8 = 1;
const ABANDONED: u8 = 2;

/// Names one capture. The field itself stays on the worker, which only keeps the latest.
pub struct Target(u64);

enum Job {
    Capture { id: u64, window: isize },
    CaptureSelection { id: u64, window: isize, reply: Sender<Option<String>> },
    Deliver { id: u64, text: String, state: Arc<AtomicU8>, reply: Sender<std::result::Result<(), DeliveryError>> },
    Replace { id: u64, expected: String, text: String, state: Arc<AtomicU8>, reply: Sender<std::result::Result<(), DeliveryError>> },
    #[cfg(not(test))]
    IsPassword { reply: Sender<bool> },
}

struct Field {
    window: isize,
    element: IUIAutomationElement,
    selection: IUIAutomationTextRange,
}

fn foreground() -> Option<isize> {
    let window = unsafe { GetForegroundWindow() };
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    (process != 0 && process != std::process::id()).then_some(window as isize)
}

fn worker() -> &'static Sender<Job> {
    static WORKER: OnceLock<Sender<Job>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let automation = match connect() {
                Ok(automation) => automation,
                Err(e) => return eprintln!("text insertion: {e}"), // dropping `rx` makes every request fail
            };
            let mut latest = None;
            for job in rx {
                match job {
                    Job::Capture { id, window } => latest = capture(&automation, window).map(|field| (id, field)),
                    Job::CaptureSelection { id, window, reply } => {
                        let text = capture(&automation, window).and_then(|field| {
                            let text = read_selection(&field).ok()?;
                            if text.trim().is_empty()
                                || text.len() > MAX_SELECTION_BYTES
                                || foreground() != Some(window)
                            {
                                return None;
                            }
                            latest = Some((id, field));
                            Some(text)
                        });
                        if text.is_none() {
                            latest = None;
                        }
                        let _ = reply.send(text);
                    }
                    Job::Deliver { id, text, state, reply } => {
                        let result = match latest.take() {
                            Some((captured, field)) if captured == id => type_into(&automation, &field, &text, &state),
                            _ => Err(DeliveryError::Unavailable),
                        };
                        let _ = reply.send(result);
                    }
                    Job::Replace { id, expected, text, state, reply } => {
                        let result = match latest.take() {
                            Some((captured, field)) if captured == id => {
                                replace_into(&automation, &field, &expected, &text, &state)
                            }
                            _ => Err(DeliveryError::Unavailable),
                        };
                        let _ = reply.send(result);
                    }
                    #[cfg(not(test))]
                    Job::IsPassword { reply } => {
                        let _ = reply.send(is_focused_password(&automation));
                    }
                }
            }
        });
        tx
    })
}

fn connect() -> Result<IUIAutomation2> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let automation: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        automation.SetConnectionTimeout(500)?;
        automation.SetTransactionTimeout(500)?;
        Ok(automation)
    }
}

#[cfg(not(test))]
fn is_focused_password(automation: &IUIAutomation2) -> bool {
    unsafe {
        let Ok(element) = automation.GetFocusedElement() else {
            return false;
        };
        if element.CurrentIsPassword().is_ok_and(|b| b.as_bool()) {
            return true;
        }
        element
            .GetCurrentPropertyValue(UIA_IsPasswordPropertyId)
            .ok()
            .and_then(|v| bool::try_from(&v).ok())
            .unwrap_or(false)
    }
}

/// Checks UIA `UIA_IsPasswordPropertyId` on the currently focused control (independent of
/// `CADENCE_EXPERIMENTAL_INSERT`) so password fields are protected everywhere.
#[cfg(not(test))]
pub(crate) fn focused_field_is_secure() -> bool {
    if foreground().is_none() {
        return false;
    }
    let (reply, rx) = channel();
    if worker().send(Job::IsPassword { reply }).is_err() {
        return false;
    }
    rx.recv_timeout(Duration::from_millis(120)).unwrap_or(false)
}

fn refuse<T>(why: impl AsRef<str>) -> Result<T> {
    Err(Error::new(E_FAIL, why))
}

/// The focused field, if it is an ordinary one that says it can be edited.
fn focused(automation: &IUIAutomation2, window: isize) -> Result<Field> {
    unsafe {
        let element = automation.GetFocusedElement()?;
        let kind = element.CurrentControlType()?;
        // Browsers report rich-text editors (contenteditable) as groups.
        if ![UIA_EditControlTypeId, UIA_DocumentControlTypeId, UIA_GroupControlTypeId].contains(&kind) {
            return refuse(format!("not a text field (control type {})", kind.0));
        }
        if element.CurrentIsPassword()?.as_bool() {
            return refuse("password field");
        }
        if !element.CurrentIsEnabled()?.as_bool() {
            return refuse("disabled field");
        }
        let text: IUIAutomationTextPattern = element
            .GetCurrentPatternAs(UIA_TextPatternId)
            // WinForms text boxes, for one, do not offer it.
            .or_else(|_| refuse("field does not expose its text"))?;
        let selections = text.GetSelection()?;
        if selections.Length()? != 1 {
            return refuse("not exactly one cursor");
        }
        let selection = selections.GetElement(0)?;
        // A web page or PDF is a document too, so "editable" must be stated, not assumed.
        let read_only = match element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            Ok(value) => value.CurrentIsReadOnly()?.as_bool(),
            Err(_) => bool::try_from(&selection.GetAttributeValue(UIA_IsReadOnlyAttributeId)?)?,
        };
        if read_only {
            return refuse("read-only field");
        }
        // Focus may have moved to another window while these questions were answered.
        if foreground() != Some(window) {
            return refuse("another window came forward");
        }
        Ok(Field { window, element, selection })
    }
}

fn capture(automation: &IUIAutomation2, window: isize) -> Option<Field> {
    let start = Instant::now();
    loop {
        match focused(automation, window) {
            Ok(field) => return Some(field),
            Err(e) if start.elapsed() >= WAKE || foreground() != Some(window) => {
                eprintln!("text insertion: {e}");
                return None;
            }
            Err(_) => {}
        }
        sleep(Duration::from_millis(50));
    }
}

fn same_place(automation: &IUIAutomation2, was: &Field, now: &Field) -> Result<bool> {
    unsafe {
        Ok(automation.CompareElements(&was.element, &now.element)?.as_bool()
            && [TextPatternRangeEndpoint_Start, TextPatternRangeEndpoint_End].into_iter().try_fold(true, |same, end| {
                Ok::<_, windows::core::Error>(same && now.selection.CompareEndpoints(end, &was.selection, end)? == 0)
            })?)
    }
}

/// Up to `count` characters before the cursor: only as much as was typed, never the whole document.
fn tail(field: &Field, count: usize) -> Result<String> {
    unsafe {
        let range = field.selection.Clone()?;
        range.MoveEndpointByRange(TextPatternRangeEndpoint_End, &range, TextPatternRangeEndpoint_Start)?;
        range.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -(count as i32))?;
        Ok(range.GetText(-1)?.to_string())
    }
}

/// Browsers show some spaces as non-breaking ones, and may leave a final space out.
fn ends_with(tail: &str, text: &str) -> bool {
    let plain = |s: &str| s.replace('\u{a0}', " ").trim_end().to_string();
    let skip = text.chars().count().saturating_sub(TAIL);
    plain(tail).ends_with(&plain(&text.chars().skip(skip).collect::<String>()))
}

fn landed(automation: &IUIAutomation2, before: &Field, old_tail: &str, text: &str) -> Result<bool> {
    let now = focused(automation, before.window)?;
    unsafe {
        if !automation.CompareElements(&before.element, &now.element)?.as_bool() {
            return Ok(false);
        }
        // The same words may already have been there, so then only a moved cursor counts. A moved cursor also
        // covers apps that correct the text as it arrives.
        let start = TextPatternRangeEndpoint_Start;
        Ok(now.selection.CompareEndpoints(start, &before.selection, start)? > 0
            || !ends_with(old_tail, text) && ends_with(&tail(&now, TAIL)?, text))
    }
}

fn type_into(automation: &IUIAutomation2, field: &Field, text: &str, state: &AtomicU8) -> std::result::Result<(), DeliveryError> {
    // A shortcut key that is still down would turn the text into menu commands.
    if !until(KEYS_UP, || {
        [VK_MENU, VK_CONTROL, VK_SHIFT, VK_LWIN, VK_RWIN].iter().all(|&key| unsafe { GetAsyncKeyState(key as i32) } >= 0)
    }) {
        return Err(DeliveryError::Unavailable);
    }
    let now = focused(automation, field.window).map_err(|_| DeliveryError::Changed)?;
    if !same_place(automation, field, &now).unwrap_or(false) {
        return Err(DeliveryError::Changed);
    }
    let old_tail = tail(&now, TAIL).map_err(|_| DeliveryError::Unavailable)?;
    if state.compare_exchange(WAITING, TYPING, SeqCst, SeqCst).is_err() {
        return Err(DeliveryError::Unavailable);
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    for (i, chunk) in units.chunks(CHUNK).enumerate() {
        // Keys go to whichever window is in front, so this is the last thing checked before each batch.
        if foreground() != Some(field.window) {
            return Err(if i == 0 { DeliveryError::Changed } else { DeliveryError::Uncertain });
        }
        let inputs: Vec<INPUT> = chunk.iter().flat_map(|&unit| [key(unit, 0), key(unit, KEYEVENTF_KEYUP)]).collect();
        let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(if i == 0 && sent == 0 { DeliveryError::Unavailable } else { DeliveryError::Uncertain });
        }
    }
    if until(LAND, || landed(automation, &now, &old_tail, text).unwrap_or(false)) {
        Ok(())
    } else {
        Err(DeliveryError::Uncertain)
    }
}

fn key(unit: u16, up: u32) -> INPUT {
    let ki = KEYBDINPUT { wVk: 0, wScan: unit, dwFlags: KEYEVENTF_UNICODE | up, time: 0, dwExtraInfo: 0 };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() { return true; }
        if start.elapsed() >= limit { return false; }
        sleep(Duration::from_millis(10));
    }
}

fn read_selection(field: &Field) -> Result<String> {
    unsafe { Ok(field.selection.GetText(MAX_SELECTION_BYTES as i32 + 1)?.to_string()) }
}

fn replace_into(
    automation: &IUIAutomation2,
    field: &Field,
    expected: &str,
    text: &str,
    state: &AtomicU8,
) -> std::result::Result<(), DeliveryError> {
    let now = focused(automation, field.window).map_err(|_| DeliveryError::Changed)?;
    let same = same_place(automation, field, &now).unwrap_or(false);
    let current = read_selection(&now).unwrap_or_default();
    validate_selection_replace(same, &current, expected)?;
    type_into(automation, field, text, state)
}

fn experimental_enabled() -> bool {
    !cfg!(test)
        && std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref()
            == Some(std::ffi::OsStr::new("1"))
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, SeqCst)
}

pub fn capture_target() -> Option<Target> {
    if !experimental_enabled() {
        return None;
    }
    let window = foreground()?;
    let id = next_id();
    worker().send(Job::Capture { id, window }).ok()?;
    Some(Target(id))
}

pub(crate) fn capture_selection() -> Option<(Target, String)> {
    if !experimental_enabled() {
        return None;
    }
    let window = foreground()?;
    let id = next_id();
    let (reply, result) = channel();
    worker()
        .send(Job::CaptureSelection { id, window, reply })
        .ok()?;
    let text = result.recv_timeout(DEADLINE).ok().flatten()?;
    Some((Target(id), text))
}

pub(crate) fn replace_selection(
    target: &Target,
    expected_original: &str,
    replacement: &str,
) -> std::result::Result<(), DeliveryError> {
    if !experimental_enabled()
        || replacement.trim().is_empty()
        || replacement.len() > MAX_SELECTION_BYTES
        || replacement.chars().any(char::is_control)
    {
        return Err(DeliveryError::Unavailable);
    }
    let (reply, result) = channel();
    let state = Arc::new(AtomicU8::new(WAITING));
    worker()
        .send(Job::Replace {
            id: target.0,
            expected: expected_original.into(),
            text: replacement.into(),
            state: state.clone(),
            reply,
        })
        .map_err(|_| DeliveryError::Unavailable)?;
    result.recv_timeout(DEADLINE).unwrap_or_else(|_| {
        // Once abandoned, the worker can no longer start typing.
        Err(match state.compare_exchange(WAITING, ABANDONED, SeqCst, SeqCst) {
            Ok(_) => DeliveryError::Unavailable,
            Err(_) => DeliveryError::Uncertain,
        })
    })
}

pub(super) fn deliver(target: &Target, text: &str) -> std::result::Result<(), DeliveryError> {
    // Enter sends the message in chat apps, so text with line breaks is left to Copy.
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(DeliveryError::Unavailable);
    }
    let (reply, result) = channel();
    let state = Arc::new(AtomicU8::new(WAITING));
    worker()
        .send(Job::Deliver { id: target.0, text: text.into(), state: state.clone(), reply })
        .map_err(|_| DeliveryError::Unavailable)?;
    result.recv_timeout(DEADLINE).unwrap_or_else(|_| {
        // Once abandoned, the worker can no longer start typing.
        Err(match state.compare_exchange(WAITING, ABANDONED, SeqCst, SeqCst) {
            Ok(_) => DeliveryError::Unavailable,
            Err(_) => DeliveryError::Uncertain,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::ends_with;

    #[test]
    fn recognises_typed_text_before_the_cursor() {
        assert!(ends_with("Hi. See you at 3.", "See you at 3."));
        assert!(ends_with("See\u{a0}you", "See you "));
        assert!(!ends_with("Hi. See you at", "See you at 3."));
        assert!(!ends_with("", "Hello"));
        let long = "word ".repeat(40) + "end";
        assert!(ends_with(&long[long.len() - 64..], &long));
    }
}
