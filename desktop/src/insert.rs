//! Puts the transcript into the focused app: copy it to the clipboard, press the paste shortcut, then put the
//! user's clipboard back. This is how Handy and VoiceInk do it; it works in nearly every app (AX insertion
//! fails in Electron and browser fields).

use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;

use crate::commands::{capitalize_first, Command};

/// Apps read the clipboard asynchronously after the paste key; restoring sooner can paste the old text.
const RESTORE_AFTER: Duration = Duration::from_millis(300);

pub const RESTORE_DELAY: Duration = RESTORE_AFTER;

pub struct CommandOutcome {
    pub updated_last_text: Option<String>,
    pub clipboard_restore: Option<(String, Saved)>,
}

/// Pastes `text` into the focused app and restores the clipboard 300 ms later. Blocks for that long.
/// Call on the main thread (see `paste`).
pub fn insert(text: &str) -> Result<()> {
    if let Some(saved) = paste(text)? {
        sleep(RESTORE_AFTER);
        restore(text, saved)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use anyhow::{anyhow, bail};
    use objc2::rc::{autoreleasepool, Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::msg_send;

    const CG_HID_EVENT_TAP: u32 = 0;
    const CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: u32 = 1;
    const CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
    const CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

    const VK_RETURN: u16 = 36;
    const VK_DELETE: u16 = 51;
    const VK_LEFT_ARROW: u16 = 123;
    const VK_ANSI_V: u16 = 9;
    const VK_ANSI_Z: u16 = 6;
    const UC_KEY_ACTION_DISPLAY: u16 = 3;
    const NS_UTF8_STRING_ENCODING: usize = 4;
    const PASTEBOARD_TYPE_STRING: &str = "public.utf8-plain-text";

    type TISInputSourceRef = *const c_void;
    type CFDataRef = *const c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceCreate(state_id: u32) -> *const c_void;
        fn CGEventCreateKeyboardEvent(source: *const c_void, virtual_key: u16, key_down: bool) -> *const c_void;
        fn CGEventSetFlags(event: *const c_void, flags: u64);
        fn CGEventPost(tap: u32, event: *const c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFDataGetLength(the_data: CFDataRef) -> isize;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
        static kAXTrustedCheckOptionPrompt: *const AnyObject;
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCopyCurrentKeyboardInputSource() -> TISInputSourceRef;
        fn TISCopyCurrentKeyboardLayoutInputSource() -> TISInputSourceRef;
        fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> TISInputSourceRef;
        static kTISPropertyUnicodeKeyLayoutData: *const c_void;
        fn TISGetInputSourceProperty(input_source: TISInputSourceRef, property_key: *const c_void) -> CFDataRef;
        fn UCKeyTranslate(
            key_layout_ptr: *const u8,
            virtual_key_code: u16,
            key_action: u16,
            modifier_key_state: u32,
            keyboard_type: u32,
            key_translate_options: isize,
            dead_key_state: *mut u32,
            max_string_length: isize,
            actual_string_length: *mut isize,
            unicode_string: *mut u16,
        ) -> i32;
        fn LMGetKbdType() -> u8;
    }

    type PasteboardItems = Vec<Vec<(String, Vec<u8>)>>;

    /// Snapshot of every `NSPasteboardItem` and its `(type, data)` pairs, plus `changeCount`.
    pub struct Saved {
        change_count: isize,
        items: PasteboardItems,
    }

    struct KeymapCache {
        kbd_type: u8,
        layout_bytes: Vec<u8>,
        ascii: [Option<u16>; 128],
    }

    static KEYMAP_CACHE: Mutex<Option<KeymapCache>> = Mutex::new(None);
    static ACCESSIBILITY_PROMPTED: AtomicBool = AtomicBool::new(false);

    fn is_accessibility_trusted(prompt: bool) -> bool {
        if !prompt {
            return unsafe { AXIsProcessTrustedWithOptions(std::ptr::null()) };
        }
        autoreleasepool(|_| unsafe {
            let Some(dict_cls) = AnyClass::get(c"NSDictionary") else {
                return AXIsProcessTrustedWithOptions(std::ptr::null());
            };
            let Some(num_cls) = AnyClass::get(c"NSNumber") else {
                return AXIsProcessTrustedWithOptions(std::ptr::null());
            };
            let yes: Retained<AnyObject> = msg_send![num_cls, numberWithBool: Bool::YES];
            let dict: Retained<AnyObject> =
                msg_send![dict_cls, dictionaryWithObject: &*yes, forKey: kAXTrustedCheckOptionPrompt];
            AXIsProcessTrustedWithOptions((&*dict as *const AnyObject).cast())
        })
    }

    fn ensure_accessibility() -> Result<()> {
        let prompt = !ACCESSIBILITY_PROMPTED.swap(true, Ordering::Relaxed);
        if is_accessibility_trusted(prompt) {
            Ok(())
        } else {
            bail!("can't send keystrokes; allow Cadence under Privacy & Security > Accessibility")
        }
    }

    fn current_layout_data() -> Option<(TISInputSourceRef, *const u8, usize)> {
        unsafe {
            let prop = kTISPropertyUnicodeKeyLayoutData;
            for copy_fn in [
                TISCopyCurrentKeyboardInputSource,
                TISCopyCurrentKeyboardLayoutInputSource,
                TISCopyCurrentASCIICapableKeyboardLayoutInputSource,
            ] {
                let src = copy_fn();
                if src.is_null() {
                    continue;
                }
                let data = TISGetInputSourceProperty(src, prop);
                if !data.is_null() {
                    let len = CFDataGetLength(data);
                    let ptr = CFDataGetBytePtr(data);
                    if len > 0 && !ptr.is_null() {
                        return Some((src, ptr, len as usize));
                    }
                }
                CFRelease(src);
            }
            None
        }
    }

    fn ascii_keycode(ch: char) -> Option<u16> {
        if !ch.is_ascii() {
            return None;
        }
        let target = ch.to_ascii_lowercase();
        let (src, ptr, len) = current_layout_data()?;
        let layout_slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let kbd_type = unsafe { LMGetKbdType() };

        let mut cache = KEYMAP_CACHE.lock().unwrap();
        let hit = cache
            .as_ref()
            .is_some_and(|c| c.kbd_type == kbd_type && c.layout_bytes == layout_slice);
        if !hit {
            let mut ascii = [None; 128];
            for keycode in 0u16..128 {
                let mut dead: u32 = 0;
                let mut actual_len: isize = 0;
                let mut chars: [u16; 4] = [0; 4];
                let status = unsafe {
                    UCKeyTranslate(
                        ptr,
                        keycode,
                        UC_KEY_ACTION_DISPLAY,
                        0,
                        kbd_type as u32,
                        0,
                        &mut dead,
                        chars.len() as isize,
                        &mut actual_len,
                        chars.as_mut_ptr(),
                    )
                };
                if status == 0 && actual_len == 1 {
                    if let Some(c) = char::from_u32(chars[0] as u32) {
                        let c = c.to_ascii_lowercase();
                        if c.is_ascii() && ascii[c as usize].is_none() {
                            ascii[c as usize] = Some(keycode);
                        }
                    }
                }
            }
            *cache = Some(KeymapCache {
                kbd_type,
                layout_bytes: layout_slice.to_vec(),
                ascii,
            });
        }
        unsafe { CFRelease(src) };
        cache.as_ref().and_then(|c| c.ascii[target as usize])
    }

    fn combo_keycode(ch: char) -> u16 {
        ascii_keycode(ch).unwrap_or(match ch.to_ascii_lowercase() {
            'v' => VK_ANSI_V,
            'z' => VK_ANSI_Z,
            _ => VK_ANSI_V,
        })
    }

    struct EventSource(*const c_void);

    impl EventSource {
        fn new() -> Result<Self> {
            let src = unsafe { CGEventSourceCreate(CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE) };
            if src.is_null() {
                bail!("failed creating CGEventSource");
            }
            Ok(Self(src))
        }

        fn post_key(&self, keycode: u16, flags: u64) -> Result<()> {
            for down in [true, false] {
                let ev = unsafe { CGEventCreateKeyboardEvent(self.0, keycode, down) };
                if ev.is_null() {
                    bail!("failed creating keyboard event");
                }
                unsafe {
                    // Explicit flags prevent a modifier still held from the hotkey from leaking in.
                    CGEventSetFlags(ev, flags);
                    CGEventPost(CG_HID_EVENT_TAP, ev);
                    CFRelease(ev);
                }
            }
            Ok(())
        }
    }

    impl Drop for EventSource {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn make_nsstring(s: &str) -> Result<Retained<AnyObject>> {
        let cls = AnyClass::get(c"NSString").ok_or_else(|| anyhow!("NSString class missing"))?;
        let alloc: Allocated<AnyObject> = unsafe { msg_send![cls, alloc] };
        let obj: Option<Retained<AnyObject>> = unsafe {
            msg_send![
                alloc,
                initWithBytes: s.as_ptr().cast::<c_void>(),
                length: s.len(),
                encoding: NS_UTF8_STRING_ENCODING
            ]
        };
        obj.ok_or_else(|| anyhow!("NSString initWithBytes failed"))
    }

    fn make_nsdata(bytes: &[u8]) -> Result<Retained<AnyObject>> {
        let cls = AnyClass::get(c"NSData").ok_or_else(|| anyhow!("NSData class missing"))?;
        let alloc: Allocated<AnyObject> = unsafe { msg_send![cls, alloc] };
        let obj: Option<Retained<AnyObject>> = unsafe {
            msg_send![alloc, initWithBytes: bytes.as_ptr().cast::<c_void>(), length: bytes.len()]
        };
        obj.ok_or_else(|| anyhow!("NSData initWithBytes failed"))
    }

    fn general_pasteboard() -> Result<Retained<AnyObject>> {
        let cls = AnyClass::get(c"NSPasteboard").ok_or_else(|| anyhow!("NSPasteboard class missing"))?;
        let pb: Option<Retained<AnyObject>> = unsafe { msg_send![cls, generalPasteboard] };
        pb.ok_or_else(|| anyhow!("NSPasteboard.generalPasteboard returned nil"))
    }

    fn snapshot_pasteboard(pb: &AnyObject) -> PasteboardItems {
        let items: Option<Retained<AnyObject>> = unsafe { msg_send![pb, pasteboardItems] };
        let Some(items) = items else {
            return Vec::new();
        };
        let count: usize = unsafe { msg_send![&*items, count] };
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let item: Retained<AnyObject> = unsafe { msg_send![&*items, objectAtIndex: i] };
            let types: Option<Retained<AnyObject>> = unsafe { msg_send![&*item, types] };
            let mut entries = Vec::new();
            if let Some(types) = types {
                let tcount: usize = unsafe { msg_send![&*types, count] };
                for j in 0..tcount {
                    let ty_obj: Retained<AnyObject> = unsafe { msg_send![&*types, objectAtIndex: j] };
                    let ptr: *const c_char = unsafe { msg_send![&*ty_obj, UTF8String] };
                    if ptr.is_null() {
                        continue;
                    }
                    let ty = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
                    let data: Option<Retained<AnyObject>> = unsafe { msg_send![&*item, dataForType: &*ty_obj] };
                    if let Some(data) = data {
                        let dlen: usize = unsafe { msg_send![&*data, length] };
                        let dptr: *const u8 = unsafe { msg_send![&*data, bytes] };
                        let bytes = if dlen > 0 && !dptr.is_null() {
                            unsafe { std::slice::from_raw_parts(dptr, dlen) }.to_vec()
                        } else {
                            Vec::new()
                        };
                        entries.push((ty, bytes));
                    }
                }
            }
            if !entries.is_empty() {
                out.push(entries);
            }
        }
        out
    }

    pub fn paste(text: &str) -> Result<Option<Saved>> {
        if text.is_empty() {
            return Ok(None);
        }
        let (mark, saved_items) = autoreleasepool(|_| -> Result<(isize, PasteboardItems)> {
            let pb = general_pasteboard()?;
            let saved_items = snapshot_pasteboard(&pb);
            let _: isize = unsafe { msg_send![&*pb, clearContents] };
            let ns_text = make_nsstring(text)?;
            let ns_type = make_nsstring(PASTEBOARD_TYPE_STRING)?;
            let ok: Bool = unsafe { msg_send![&*pb, setString: &*ns_text, forType: &*ns_type] };
            if !ok.as_bool() {
                bail!("failed writing transcript to NSPasteboard");
            }
            let mark: isize = unsafe { msg_send![&*pb, changeCount] };
            Ok((mark, saved_items))
        })?;
        // Keep the transcript on the clipboard if Accessibility permission is missing.
        ensure_accessibility()?;
        let source = EventSource::new()?;
        source.post_key(combo_keycode('v'), CG_EVENT_FLAG_MASK_COMMAND)?;
        Ok(Some(Saved {
            change_count: mark,
            items: saved_items,
        }))
    }

    pub fn restore(_text: &str, saved: Saved) -> Result<()> {
        autoreleasepool(|_| -> Result<()> {
            let pb = general_pasteboard()?;
            let current: isize = unsafe { msg_send![&*pb, changeCount] };
            if current != saved.change_count {
                return Ok(());
            }
            let _: isize = unsafe { msg_send![&*pb, clearContents] };
            if saved.items.is_empty() {
                return Ok(());
            }
            let item_cls = AnyClass::get(c"NSPasteboardItem").ok_or_else(|| anyhow!("NSPasteboardItem missing"))?;
            let arr_cls = AnyClass::get(c"NSMutableArray").ok_or_else(|| anyhow!("NSMutableArray missing"))?;
            let arr: Retained<AnyObject> = unsafe { msg_send![arr_cls, arrayWithCapacity: saved.items.len()] };
            for entries in &saved.items {
                let alloc: Allocated<AnyObject> = unsafe { msg_send![item_cls, alloc] };
                let item: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, init] };
                let Some(item) = item else { continue };
                for (ty, bytes) in entries {
                    let ns_type = make_nsstring(ty)?;
                    let ns_data = make_nsdata(bytes)?;
                    let _: Bool = unsafe { msg_send![&*item, setData: &*ns_data, forType: &*ns_type] };
                }
                let _: () = unsafe { msg_send![&*arr, addObject: &*item] };
            }
            let _: Bool = unsafe { msg_send![&*pb, writeObjects: &*arr] };
            Ok(())
        })
    }

    pub fn execute_command(cmd: &Command, last_text: Option<&str>) -> Result<CommandOutcome> {
        let mut outcome = CommandOutcome {
            updated_last_text: None,
            clipboard_restore: None,
        };
        if matches!(cmd, Command::StopListening | Command::SwitchLanguage(_)) {
            return Ok(outcome);
        }
        ensure_accessibility()?;
        let source = EventSource::new()?;
        match cmd {
            Command::NewLine | Command::Send => source.post_key(VK_RETURN, 0)?,
            Command::NewParagraph => {
                source.post_key(VK_RETURN, 0)?;
                source.post_key(VK_RETURN, 0)?;
            }
            Command::Undo => {
                source.post_key(combo_keycode('z'), CG_EVENT_FLAG_MASK_COMMAND)?;
                outcome.updated_last_text = Some(String::new());
            }
            Command::DeleteThat => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    for _ in 0..t.chars().count() {
                        source.post_key(VK_DELETE, 0)?;
                    }
                } else {
                    source.post_key(combo_keycode('z'), CG_EVENT_FLAG_MASK_COMMAND)?;
                }
                outcome.updated_last_text = Some(String::new());
            }
            Command::SelectLastSentence => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    for _ in 0..t.chars().count() {
                        source.post_key(VK_LEFT_ARROW, CG_EVENT_FLAG_MASK_SHIFT)?;
                    }
                }
            }
            Command::CapitalizeThat => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    for _ in 0..t.chars().count() {
                        source.post_key(VK_DELETE, 0)?;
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
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::*;
    use std::cell::RefCell;

    use anyhow::anyhow;
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};

    const PASTE_MODIFIER: Key = Key::Control;

    pub struct Saved(Option<String>);

    thread_local! {
        static ENIGO: RefCell<Option<Enigo>> = const { RefCell::new(None) };
        static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
    }

    fn with_enigo<R>(f: impl FnOnce(&mut Enigo) -> Result<R>) -> Result<R> {
        ENIGO.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(
                    Enigo::new(&Settings::default())
                        .map_err(|e| anyhow!("can't send keystrokes ({e})"))?,
                );
            }
            let res = f(slot.as_mut().unwrap());
            if res.is_err() {
                *slot = None;
            }
            res
        })
    }

    fn with_clipboard<R>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<R>) -> Result<R> {
        CLIPBOARD.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(arboard::Clipboard::new()?);
            }
            let res = f(slot.as_mut().unwrap());
            if res.is_err() {
                *slot = None;
            }
            res
        })
    }

    fn send_combo(keys: &mut Enigo, modifier: Key, ch: char) -> Result<()> {
        keys.key(modifier, Direction::Press)?;
        let r = keys.key(Key::Unicode(ch), Direction::Click);
        keys.key(modifier, Direction::Release)?;
        r?;
        Ok(())
    }

    pub fn paste(text: &str) -> Result<Option<Saved>> {
        if text.is_empty() {
            return Ok(None);
        }
        let saved = with_clipboard(|cb| {
            let saved = cb.get_text().ok();
            cb.set_text(text)?;
            Ok(saved)
        })?;
        sleep(Duration::from_millis(20)); // let the clipboard change land before the paste reads it
        with_enigo(|keys| send_combo(keys, PASTE_MODIFIER, 'v'))?;
        Ok(Some(Saved(saved)))
    }

    pub fn restore(text: &str, saved: Saved) -> Result<()> {
        with_clipboard(|cb| {
            if cb.get_text().ok().as_deref() == Some(text) {
                match saved.0 {
                    Some(s) => cb.set_text(s)?,
                    None => cb.clear()?,
                }
            }
            Ok(())
        })
    }

    pub fn execute_command(cmd: &Command, last_text: Option<&str>) -> Result<CommandOutcome> {
        let mut outcome = CommandOutcome {
            updated_last_text: None,
            clipboard_restore: None,
        };
        if matches!(cmd, Command::StopListening | Command::SwitchLanguage(_)) {
            return Ok(outcome);
        }
        let cap_to_paste = with_enigo(|keys| match cmd {
            Command::NewLine | Command::Send => {
                keys.key(Key::Return, Direction::Click)?;
                Ok(None)
            }
            Command::NewParagraph => {
                keys.key(Key::Return, Direction::Click)?;
                keys.key(Key::Return, Direction::Click)?;
                Ok(None)
            }
            Command::Undo => {
                send_combo(keys, PASTE_MODIFIER, 'z')?;
                outcome.updated_last_text = Some(String::new());
                Ok(None)
            }
            Command::DeleteThat => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    for _ in 0..t.chars().count() {
                        keys.key(Key::Backspace, Direction::Click)?;
                    }
                } else {
                    send_combo(keys, PASTE_MODIFIER, 'z')?;
                }
                outcome.updated_last_text = Some(String::new());
                Ok(None)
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
                Ok(None)
            }
            Command::CapitalizeThat => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    for _ in 0..t.chars().count() {
                        keys.key(Key::Backspace, Direction::Click)?;
                    }
                    Ok(Some(capitalize_first(t)))
                } else {
                    Ok(None)
                }
            }
            Command::StopListening | Command::SwitchLanguage(_) => Ok(None),
        })?;
        // Release the ENIGO RefCell borrow before paste() re-enters with_enigo().
        if let Some(cap) = cap_to_paste {
            if let Some(saved) = paste(&cap)? {
                outcome.clipboard_restore = Some((cap.clone(), saved));
            }
            outcome.updated_last_text = Some(cap);
        }
        Ok(outcome)
    }
}

pub use platform::{execute_command, paste, restore, Saved};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_empty_text_is_a_noop() {
        assert!(paste("").unwrap().is_none());
    }

    #[test]
    fn noop_commands_succeed_without_input_events() {
        let stop = execute_command(&Command::StopListening, Some("hello")).unwrap();
        assert!(stop.updated_last_text.is_none());
        assert!(stop.clipboard_restore.is_none());

        let lang = execute_command(&Command::SwitchLanguage(Some("fr".into())), Some("hello")).unwrap();
        assert!(lang.updated_last_text.is_none());
        assert!(lang.clipboard_restore.is_none());
    }
}
