//! Experimental plain Win32 EDIT controls only. No global input or clipboard.
use super::DeliveryError;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Controls::{EM_GETLIMITTEXT, EM_GETPASSWORDCHAR, EM_GETSEL, EM_REPLACESEL},
        Input::KeyboardAndMouse::IsWindowEnabled,
        WindowsAndMessaging::*,
    },
};

#[derive(PartialEq)]
pub struct Target {
    process: u32,
    thread: u32,
    window: HWND,
    field: HWND,
    caret: usize,
    length: usize,
    limit: usize,
}

fn query(field: HWND, msg: u32) -> Option<usize> {
    let mut out = 0;
    // Only system messages with no input buffers are queried.
    let ok = unsafe {
        SendMessageTimeoutW(
            field,
            msg,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT | SMTO_BLOCK,
            50,
            &mut out,
        )
    };
    (ok != 0).then_some(out)
}

pub fn capture_target() -> Option<Target> {
    if cfg!(test)
        || std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref()
            != Some(std::ffi::OsStr::new("1"))
    {
        return None;
    }
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let mut process = 0;
        let thread = GetWindowThreadProcessId(window, &mut process);
        if thread == 0 || process == 0 || process == std::process::id() {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info) == 0
            || info.hwndActive != window
            || !info.hwndMenuOwner.is_null()
        {
            return None;
        }
        let field = info.hwndFocus;
        let mut owner = 0;
        let mut name = [0u16; 32];
        if field.is_null()
            || GetAncestor(field, GA_ROOT) != window
            || GetWindowThreadProcessId(field, &mut owner) != thread
            || owner != process
            || IsWindowEnabled(field) == 0
            || IsWindowVisible(field) == 0
            || IsWindowUnicode(field) == 0
            || GetClassNameW(field, name.as_mut_ptr(), 32) != 4
            || !String::from_utf16(&name[..4])
                .ok()?
                .eq_ignore_ascii_case("edit")
        {
            return None;
        }
        let style = GetWindowLongW(field, GWL_STYLE);
        if style == 0
            || style & (ES_PASSWORD | ES_READONLY | ES_NUMBER | ES_UPPERCASE | ES_LOWERCASE) != 0
            || query(field, EM_GETPASSWORDCHAR)? != 0
        {
            return None;
        }
        let length = query(field, WM_GETTEXTLENGTH)?;
        let limit = query(field, EM_GETLIMITTEXT)?;
        let range = query(field, EM_GETSEL)?;
        let caret = range & 0xffff;
        if length >= 65535
            || caret > length
            || range >> 16 != caret
            || GetForegroundWindow() != window
        {
            return None;
        }
        Some(Target {
            process,
            thread,
            window,
            field,
            caret,
            length,
            limit,
        })
    }
}

pub(super) fn deliver(target: &Target, text: &str) -> Result<(), DeliveryError> {
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(DeliveryError::Unavailable);
    }
    let buf: Vec<_> = text.encode_utf16().chain([0]).collect();
    if target.length + buf.len() - 1 > target.limit {
        return Err(DeliveryError::Unavailable);
    }
    if capture_target().as_ref() != Some(target) {
        return Err(DeliveryError::Changed);
    }
    // Address the recorded control, never current focus. A timeout may have written.
    let mut ignored = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            target.field,
            EM_REPLACESEL,
            1,
            buf.as_ptr() as isize,
            SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            150,
            &mut ignored,
        )
    };
    if ok == 0 || query(target.field, WM_GETTEXTLENGTH) != Some(target.length + buf.len() - 1) {
        return Err(DeliveryError::Uncertain);
    }
    Ok(())
}
