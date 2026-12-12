//! Windows native Win32 clipboard snapshot/restore and `SendInput` keystroke synthesis.

use std::ptr::{copy_nonoverlapping, null_mut};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    VK_BACK, VK_CONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RETURN, VK_RMENU, VK_RSHIFT,
    VK_RWIN, VK_SHIFT, VK_V, VK_Z,
};

use crate::commands::{capitalize_first, Command};
use crate::insert::{CommandOutcome, MAX_SNAPSHOT_BYTES};

const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_LOCALE: u32 = 16;
const CF_DIBV5: u32 = 17;
const REGISTERED_FORMAT_START: u32 = 0xC000;

const MODIFIERS_TO_RELEASE: [u16; 6] = [
    VK_LMENU, VK_RMENU, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN,
];

pub struct Saved {
    sequence_number: u32,
    formats: Vec<(u32, Vec<u8>)>,
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Result<Self> {
        for attempt in 0..10 {
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                return Ok(Self);
            }
            if attempt < 9 {
                sleep(Duration::from_millis(5));
            }
        }
        bail!("OpenClipboard failed (error {})", unsafe { GetLastError() });
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_name(fmt: u32) -> Option<String> {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClipboardFormatNameW(fmt, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn is_snapshot_format(fmt: u32) -> bool {
    if fmt < REGISTERED_FORMAT_START {
        // Only copy HGLOBAL-backed standard formats; GDI handles (CF_BITMAP, CF_PALETTE, etc.) cannot be GlobalLocked.
        return matches!(
            fmt,
            CF_TEXT | CF_OEMTEXT | CF_DIB | CF_UNICODETEXT | CF_HDROP | CF_LOCALE | CF_DIBV5
        );
    }
    match format_name(fmt).as_deref() {
        Some(name) => !matches!(
            name,
            "DataObject"
                | "Ole Private Data"
                | "ExcludeClipboardContentFromMonitorProcessing"
                | "CanIncludeInClipboardHistory"
                | "CanUploadToCloudClipboard"
        ),
        None => true,
    }
}

fn snapshot_clipboard(_guard: &ClipboardGuard) -> Vec<(u32, Vec<u8>)> {
    let mut formats = Vec::new();
    let mut total = 0usize;
    let mut fmt = unsafe { EnumClipboardFormats(0) };
    while fmt != 0 {
        if is_snapshot_format(fmt) {
            let handle = unsafe { GetClipboardData(fmt) };
            if !handle.is_null() {
                let hmem = handle as HGLOBAL;
                let size = unsafe { GlobalSize(hmem) };
                if size > 0 && total.saturating_add(size) <= MAX_SNAPSHOT_BYTES {
                    let ptr = unsafe { GlobalLock(hmem) };
                    if !ptr.is_null() {
                        let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
                        unsafe { GlobalUnlock(hmem) };
                        total += bytes.len();
                        formats.push((fmt, bytes));
                    }
                }
            }
        }
        fmt = unsafe { EnumClipboardFormats(fmt) };
    }
    formats
}

fn write_hglobal_bytes(fmt: u32, bytes: &[u8]) -> Result<()> {
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if hmem.is_null() {
        bail!("GlobalAlloc failed (error {})", unsafe { GetLastError() });
    }
    let ptr = unsafe { GlobalLock(hmem) };
    if ptr.is_null() {
        unsafe { GlobalFree(hmem) };
        bail!("GlobalLock failed (error {})", unsafe { GetLastError() });
    }
    unsafe {
        copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        GlobalUnlock(hmem);
        if SetClipboardData(fmt, hmem as HANDLE).is_null() {
            GlobalFree(hmem);
            bail!("SetClipboardData({fmt}) failed (error {})", GetLastError());
        }
    }
    Ok(())
}

fn register_format(name: &str) -> u32 {
    let w = wide_nul(name);
    unsafe { RegisterClipboardFormatW(w.as_ptr()) }
}

fn key_input(vk: u16, flags: u32) -> INPUT {
    let extended = if matches!(vk, VK_RMENU | VK_LWIN | VK_RWIN | VK_LEFT) {
        KEYEVENTF_EXTENDEDKEY
    } else {
        0
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags | extended,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        bail!(
            "SendInput sent {sent}/{} events (error {})",
            inputs.len(),
            unsafe { GetLastError() }
        );
    }
    Ok(())
}

fn release_held_modifiers() -> Result<()> {
    let inputs: Vec<INPUT> = MODIFIERS_TO_RELEASE
        .iter()
        .map(|&vk| key_input(vk, KEYEVENTF_KEYUP))
        .collect();
    send_inputs(&inputs)
}

fn send_key_click(vk: u16) -> Result<()> {
    send_inputs(&[key_input(vk, 0), key_input(vk, KEYEVENTF_KEYUP)])
}

fn send_combo(modifier: u16, vk: u16) -> Result<()> {
    send_inputs(&[
        key_input(modifier, 0),
        key_input(vk, 0),
        key_input(vk, KEYEVENTF_KEYUP),
        key_input(modifier, KEYEVENTF_KEYUP),
    ])
}

pub fn paste(text: &str) -> Result<Option<Saved>> {
    if text.is_empty() {
        return Ok(None);
    }
    let sequence_number;
    let formats;
    {
        let guard = ClipboardGuard::open()?;
        formats = snapshot_clipboard(&guard);
        if unsafe { EmptyClipboard() } == 0 {
            bail!("EmptyClipboard failed (error {})", unsafe { GetLastError() });
        }
        let utf16_bytes: Vec<u8> = wide_nul(text)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        write_hglobal_bytes(CF_UNICODETEXT, &utf16_bytes)?;

        let dword_zero = 0u32.to_le_bytes();
        for tag in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "CanIncludeInClipboardHistory",
        ] {
            let fmt = register_format(tag);
            if fmt != 0 {
                let _ = write_hglobal_bytes(fmt, &dword_zero);
            }
        }
        sequence_number = unsafe { GetClipboardSequenceNumber() };
    }

    sleep(Duration::from_millis(20));
    release_held_modifiers()?;
    send_combo(VK_CONTROL, VK_V)?;
    Ok(Some(Saved {
        sequence_number,
        formats,
    }))
}

pub fn restore(_text: &str, saved: Saved) -> Result<()> {
    if unsafe { GetClipboardSequenceNumber() } != saved.sequence_number {
        return Ok(());
    }
    let _guard = ClipboardGuard::open()?;
    if unsafe { GetClipboardSequenceNumber() } != saved.sequence_number {
        return Ok(());
    }
    if unsafe { EmptyClipboard() } == 0 {
        bail!("EmptyClipboard failed (error {})", unsafe { GetLastError() });
    }
    for (fmt, bytes) in &saved.formats {
        let _ = write_hglobal_bytes(*fmt, bytes);
    }
    Ok(())
}

pub fn execute_command(cmd: &Command, last_text: Option<&str>) -> Result<CommandOutcome> {
    let mut outcome = CommandOutcome {
        updated_last_text: None,
        clipboard_restore: None,
    };
    if matches!(cmd, Command::StopListening | Command::SwitchLanguage(_)) {
        return Ok(outcome);
    }
    release_held_modifiers()?;
    match cmd {
        Command::NewLine | Command::Send => send_key_click(VK_RETURN)?,
        Command::NewParagraph => {
            send_key_click(VK_RETURN)?;
            send_key_click(VK_RETURN)?;
        }
        Command::Undo => {
            send_combo(VK_CONTROL, VK_Z)?;
            outcome.updated_last_text = Some(String::new());
        }
        Command::DeleteThat => {
            if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                for _ in 0..t.chars().count() {
                    send_key_click(VK_BACK)?;
                }
            } else {
                send_combo(VK_CONTROL, VK_Z)?;
            }
            outcome.updated_last_text = Some(String::new());
        }
        Command::SelectLastSentence => {
            if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                let count = t.chars().count();
                let mut inputs = Vec::with_capacity(2 + count * 2);
                inputs.push(key_input(VK_SHIFT, 0));
                for _ in 0..count {
                    inputs.push(key_input(VK_LEFT, 0));
                    inputs.push(key_input(VK_LEFT, KEYEVENTF_KEYUP));
                }
                inputs.push(key_input(VK_SHIFT, KEYEVENTF_KEYUP));
                send_inputs(&inputs)?;
            }
        }
        Command::CapitalizeThat => {
            if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                for _ in 0..t.chars().count() {
                    send_key_click(VK_BACK)?;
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
