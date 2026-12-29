//! Main-thread AX delivery without reading the document or writing the clipboard. Keys are typed only into the
//! verified field's process, and only when that app ignored the AX write.
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::time::{Duration, Instant};

use super::DeliveryError;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass};
use objc2_foundation::NSString;

type Ref = *const c_void;
const CF_UTF8: u32 = 0x0800_0100;
const AX_RANGE: u32 = 4;
const AX_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const AX_NO_VALUE: i32 = -25212;
const ACTIVATED: &str = "NSWorkspaceDidActivateApplicationNotification";

#[repr(C)]
#[derive(Default, PartialEq)]
struct Range {
    location: isize,
    length: isize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: Ref);
    fn CFEqual(a: Ref, b: Ref) -> u8;
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetLength(value: Ref) -> isize;
    fn CFStringGetCString(value: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFStringCreateWithBytes(alloc: Ref, bytes: *const u8, len: isize, encoding: u32, external: u8) -> Ref;
    static kCFBooleanTrue: Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(options: Ref) -> bool;
    static kAXTrustedCheckOptionPrompt: *const AnyObject;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementGetPid(element: Ref, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, attr: Ref, value: *mut Ref) -> i32;
    fn AXUIElementIsAttributeSettable(element: Ref, attr: Ref, writable: *mut u8) -> i32;
    fn AXUIElementSetAttributeValue(element: Ref, attr: Ref, value: Ref) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: Ref, ty: u32, out: *mut Range) -> bool;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, text: *const u16);
    fn CGEventPostToPid(pid: i32, event: Ref);
}

// Owned, non-null Create/Copy results. Raw pointers keep these handles off worker threads.
struct Owned(Ref);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl PartialEq for Owned {
    fn eq(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0, other.0) != 0 }
    }
}

impl Owned {
    fn new(value: Ref) -> Option<Self> {
        (!value.is_null()).then(|| Self(value))
    }

    fn string(text: &str) -> Option<Self> {
        Self::new(unsafe { CFStringCreateWithBytes(ptr::null(), text.as_ptr(), text.len() as isize, CF_UTF8, 0) })
    }

    fn is(&self, expected: &str) -> bool {
        Self::string(expected).is_some_and(|value| *self == value)
    }
}

#[derive(PartialEq)]
struct Element(Owned);

impl Element {
    fn for_pid(value: Owned, expected: i32) -> Option<Self> {
        let mut pid = 0;
        unsafe {
            if CFGetTypeID(value.0) != AXUIElementGetTypeID()
                || AXUIElementGetPid(value.0, &mut pid) != 0
                || pid != expected
                || AXUIElementSetMessagingTimeout(value.0, 0.08) != 0
            {
                return None;
            }
        }
        Some(Self(value))
    }

    fn raw(&self) -> Ref {
        let Owned(raw) = &self.0;
        *raw
    }

    fn attr(&self, key: &str) -> std::result::Result<Owned, i32> {
        let key = Owned::string(key).ok_or(-1)?;
        let mut out = ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(self.raw(), key.0, &mut out) };
        if err != 0 {
            return Err(err);
        }
        Owned::new(out).ok_or(-1)
    }

    fn selection(&self) -> Option<Range> {
        let value = self.attr("AXSelectedTextRange").ok()?;
        let mut range = Range::default();
        unsafe {
            if CFGetTypeID(value.0) != AXValueGetTypeID()
                || !AXValueGetValue(value.0, AX_RANGE, &mut range)
                || range.location < 0
                || range.length < 0
            {
                return None;
            }
        }
        Some(range)
    }

    #[cfg(not(test))]
    fn is_secure_field(&self) -> bool {
        self.attr("AXSubrole")
            .ok()
            .is_some_and(|sub| sub.is("AXSecureTextField"))
    }

    fn editable(&self) -> Option<()> {
        let role = self.attr("AXRole").ok()?;
        if !role.is("AXTextArea") && !role.is("AXTextField") {
            return None;
        }
        // Secure text fields have the ordinary AXTextField role. Only absent or
        // explicitly recognized non-secure subroles are acceptable.
        match self.attr("AXSubrole") {
            Err(AX_ATTRIBUTE_UNSUPPORTED | AX_NO_VALUE) => {}
            Ok(role) if role.is("AXSearchField") || role.is("AXUnknown") => {}
            _ => return None,
        }
        // Standard Mac text views do not report AXEnabled at all.
        match self.attr("AXEnabled") {
            Err(AX_ATTRIBUTE_UNSUPPORTED | AX_NO_VALUE) => {}
            Ok(on) if unsafe { CFEqual(on.0, kCFBooleanTrue) } != 0 => {}
            _ => return None,
        }
        let attr = Owned::string("AXSelectedText")?;
        let mut writable = 0;
        unsafe {
            if AXUIElementIsAttributeSettable(self.raw(), attr.0, &mut writable) != 0
                || writable == 0
            {
                return None;
            }
        }
        Some(())
    }
}

pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrustedWithOptions(ptr::null()) }
}

/// Explicit setup UI only. Merely starting a recording must never prompt for Accessibility.
pub fn request_accessibility() -> bool {
    autoreleasepool(|_| unsafe {
        let Some(dict) = AnyClass::get(c"NSDictionary") else {
            return false;
        };
        let Some(number) = AnyClass::get(c"NSNumber") else {
            return false;
        };
        let yes: Retained<AnyObject> = msg_send![number, numberWithBool: Bool::YES];
        let options: Retained<AnyObject> =
            msg_send![dict, dictionaryWithObject: &*yes, forKey: kAXTrustedCheckOptionPrompt];
        AXIsProcessTrustedWithOptions((&*options as *const AnyObject).cast())
    })
}

#[cfg(not(test))]
fn nsstring_to_string(s: &AnyObject) -> Option<String> {
    unsafe {
        let ptr: *const c_char = msg_send![s, UTF8String];
        (!ptr.is_null())
            .then(|| CStr::from_ptr(ptr).to_str().ok().map(str::to_owned))
            .flatten()
    }
}

#[cfg(not(test))]
pub(crate) fn frontmost_app_metadata() -> Option<(Option<String>, Option<String>, Option<String>, bool)> {
    autoreleasepool(|_| unsafe {
        let workspace: Retained<AnyObject> = msg_send![AnyClass::get(c"NSWorkspace")?, sharedWorkspace];
        let app: Option<Retained<AnyObject>> = msg_send![&*workspace, frontmostApplication];
        let app = app?;
        let pid: i32 = msg_send![&*app, processIdentifier];
        if pid <= 0 || pid as u32 == std::process::id() {
            return None;
        }
        let bid: Option<Retained<AnyObject>> = msg_send![&*app, bundleIdentifier];
        let name: Option<Retained<AnyObject>> = msg_send![&*app, localizedName];
        let bundle = bid.as_deref().and_then(nsstring_to_string);
        let localized = name.as_deref().and_then(nsstring_to_string);

        let (title, is_secure_field) = if accessibility_trusted() {
            if let Some(ax_app) = Owned::new(AXUIElementCreateApplication(pid))
                .and_then(|raw| Element::for_pid(raw, pid))
            {
                let title = ax_app
                    .attr("AXFocusedWindow")
                    .ok()
                    .and_then(|win| Element::for_pid(win, pid))
                    .and_then(|win| win.attr("AXTitle").ok())
                    .and_then(|v| {
                        let len = CFStringGetLength(v.0);
                        if len <= 0 || CFGetTypeID(v.0) != CFStringGetTypeID() {
                            return None;
                        }
                        let mut buf = [0_u8; 1024];
                        if CFStringGetCString(v.0, buf.as_mut_ptr().cast(), buf.len() as isize, CF_UTF8) == 0 {
                            return None;
                        }
                        CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok().map(str::to_owned)
                    });
                let is_secure = ax_app
                    .attr("AXFocusedUIElement")
                    .ok()
                    .and_then(|focused| Element::for_pid(focused, pid))
                    .is_some_and(|el| el.is_secure_field());
                (title, is_secure)
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };
        Some((bundle, localized, title, is_secure_field))
    })
}

fn frontmost_pid() -> Option<i32> {
    autoreleasepool(|_| unsafe {
        let class = AnyClass::get(c"NSWorkspace")?;
        let workspace: Retained<AnyObject> = msg_send![class, sharedWorkspace];
        let app: Option<Retained<AnyObject>> = msg_send![&*workspace, frontmostApplication];
        let app = app?;
        let pid: i32 = msg_send![&*app, processIdentifier];
        (pid > 0 && pid as u32 != std::process::id()).then_some(pid)
    })
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "CadenceActivationWatcher"]
    #[ivars = fn()]
    struct Watcher;

    impl Watcher {
        #[unsafe(method(appActivated:))]
        fn app_activated(&self, _note: &AnyObject) {
            self.ivars()();
        }
    }
);

fn workspace_center() -> Option<Retained<AnyObject>> {
    unsafe {
        let workspace: Retained<AnyObject> = msg_send![AnyClass::get(c"NSWorkspace")?, sharedWorkspace];
        Some(msg_send![&*workspace, notificationCenter])
    }
}

fn watch(on_activate: fn()) -> Option<Retained<Watcher>> {
    let center = workspace_center()?;
    let watcher = Watcher::alloc().set_ivars(on_activate);
    unsafe {
        let watcher: Retained<Watcher> = msg_send![super(watcher), init];
        let _: () = msg_send![&*center, addObserver: &*watcher, selector: sel!(appActivated:),
            name: &*NSString::from_str(ACTIVATED), object: None::<&AnyObject>];
        Some(watcher)
    }
}

/// Electron apps (Claude, Cursor, VS Code) and Chromium ones (Codex) report no focused field until an assistive
/// app asks, then take seconds to build the tree. Native apps reject the first request and need neither.
fn expose_fields(app: &Element) {
    let ask = |key| Owned::string(key)
        .is_some_and(|key| unsafe { AXUIElementSetAttributeValue(app.raw(), key.0, kCFBooleanTrue) == 0 });
    if !ask("AXManualAccessibility") && app.attr("AXFocusedUIElement").is_err() {
        ask("AXEnhancedUserInterface"); // Chromium reports an error here even when it obeys
    }
}

fn expose_frontmost() {
    if !accessibility_trusted() { return; }
    if let Some(app) = frontmost_pid().and_then(|pid| {
        Element::for_pid(Owned::new(unsafe { AXUIElementCreateApplication(pid) })?, pid)
    }) {
        expose_fields(&app);
    }
}

/// Asks each app for its text fields as it comes to the front, so they are there before the shortcut is pressed.
pub(crate) fn expose_fields_on_activation() {
    expose_frontmost();
    std::mem::forget(watch(expose_frontmost)); // lives as long as the app
}

#[derive(PartialEq)]
pub struct Target {
    pid: i32,
    window: Element,
    field: Element,
    selection: Range,
}

pub fn capture_target() -> Option<Target> {
    if !accessibility_trusted() {
        return None;
    }
    let pid = frontmost_pid()?;
    let app = Element::for_pid(Owned::new(unsafe { AXUIElementCreateApplication(pid) })?, pid)?;
    let Ok(focused) = app.attr("AXFocusedUIElement") else {
        expose_fields(&app); // it may have been too early in its launch to hear the first request
        return None;
    };
    let field = Element::for_pid(focused, pid)?;
    field.editable()?;
    let window = Element::for_pid(field.attr("AXWindow").ok()?, pid)?;
    if app.attr("AXFocusedWindow").ok()? != window.0 {
        return None;
    }
    let selection = field.selection()?;
    (frontmost_pid()? == pid).then_some(Target {
        pid,
        window,
        field,
        selection,
    })
}

// Only invoked by an explicit rewrite shortcut. Never ask AX for the full document.
fn selected_string(value: &Owned, units: isize) -> Option<String> {
    if !(1..=6000).contains(&units) { return None; }
    let mut buf = [0_u8; 6001];
    unsafe {
        if CFGetTypeID(value.0) != CFStringGetTypeID() || CFStringGetLength(value.0) != units
            || CFStringGetCString(value.0, buf.as_mut_ptr().cast(), buf.len() as isize, CF_UTF8) == 0 {
            return None;
        }
    }
    let s = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
    (!s.trim().is_empty() && s.encode_utf16().count() == units as usize).then(|| s.to_owned())
}

fn read_selection(target: &Target) -> Option<String> {
    let n = target.selection.length;
    if !(1..=6000).contains(&n) { return None; }
    selected_string(&target.field.attr("AXSelectedText").ok()?, n)
}

pub(crate) fn capture_selection() -> Option<(Target, String)> {
    let target = capture_target()?;
    let original = read_selection(&target)?;
    if capture_target().as_ref()? != &target { return None; }
    Some((target, original))
}

pub(crate) fn replace_selection(target: &Target, original: &str, text: &str) -> Result<(), DeliveryError> {
    if text.trim().is_empty() || text.contains(char::from(0)) || text.len() > 6000 {
        return Err(DeliveryError::Unavailable);
    }
    let key = Owned::string("AXSelectedText").ok_or(DeliveryError::Unavailable)?;
    let value = Owned::string(text).ok_or(DeliveryError::Unavailable)?;
    replace_once(target, capture_target().as_ref(), original, read_selection, |field| unsafe {
        AXUIElementSetAttributeValue(field.raw(), key.0, value.0)
    })?;
    land(|wait| moved(target, wait), || read_selection(target).as_deref() == Some(original) && type_text(target, text))
}

fn replace_once(
    target: &Target,
    current: Option<&Target>,
    original: &str,
    read: impl FnOnce(&Target) -> Option<String>,
    write: impl FnOnce(&Element) -> i32,
) -> Result<(), DeliveryError> {
    if current != Some(target) || original.is_empty() || read(target).as_deref() != Some(original) {
        return Err(DeliveryError::Changed);
    }
    dispatch_once(target, current, write)
}

pub(super) fn deliver(target: &Target, text: &str) -> Result<(), DeliveryError> {
    let key = Owned::string("AXSelectedText").ok_or(DeliveryError::Unavailable)?;
    let value = Owned::string(text).ok_or(DeliveryError::Unavailable)?;
    dispatch_once(target, capture_target().as_ref(), |field| unsafe {
        AXUIElementSetAttributeValue(field.raw(), key.0, value.0)
    })?;
    land(|wait| moved(target, wait), || type_text(target, text))
}

/// Chromium and Electron fields report success for the AX write and insert nothing, so success means the
/// cursor moved. If it did not, type the text once.
fn land(moved: impl Fn(Duration) -> bool, type_it: impl FnOnce() -> bool) -> Result<(), DeliveryError> {
    if moved(Duration::from_millis(100)) || type_it() && moved(Duration::from_millis(500)) {
        return Ok(());
    }
    Err(DeliveryError::Uncertain)
}

fn moved(target: &Target, wait: Duration) -> bool {
    let start = Instant::now();
    loop {
        if target.field.selection().is_some_and(|now| now != target.selection) { return true; }
        if start.elapsed() >= wait { return false; }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Key events carry at most 20 UTF-16 units each.
fn key_chunks(text: &str) -> Vec<Vec<u16>> {
    let mut chunks = vec![Vec::new()];
    for c in text.chars() {
        if chunks.last().unwrap().len() + c.len_utf16() > 20 { chunks.push(Vec::new()); }
        chunks.last_mut().unwrap().extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    chunks
}

/// Types into the target's process. False if the field, cursor or focus is no longer the one captured.
fn type_text(target: &Target, text: &str) -> bool {
    if capture_target().as_ref() != Some(target) { return false; }
    for chunk in key_chunks(text) {
        for down in [true, false] {
            let Some(event) = Owned::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), 0, down) }) else { return false };
            unsafe {
                // The dictation shortcut may still be held; its modifiers must not apply here.
                CGEventSetFlags(event.0, 0);
                CGEventKeyboardSetUnicodeString(event.0, chunk.len(), chunk.as_ptr());
                CGEventPostToPid(target.pid, event.0);
            }
        }
    }
    true
}

fn dispatch_once(target: &Target, current: Option<&Target>, write: impl FnOnce(&Element) -> i32) -> Result<(), DeliveryError> {
    if current != Some(target) {
        return Err(DeliveryError::Changed);
    }
    // A failed AX response may follow a successful write. Never retry.
    if write(&target.field) != 0 {
        return Err(DeliveryError::Uncertain);
    }
    Ok(())
}

fn concealed(ty: &str) -> bool {
    matches!(
        ty,
        "org.nspasteboard.TransientType"
            | "org.nspasteboard.AutoGeneratedType"
            | "org.nspasteboard.ConcealedType"
            | "com.agilebits.onepassword"
    )
}

/// Single, unmarked plain-text item only. Called only after an authorized snippet matches.
pub fn clipboard_text() -> Option<String> {
    autoreleasepool(|_| unsafe {
        let class = AnyClass::get(c"NSPasteboard")?;
        let board: Option<Retained<AnyObject>> = msg_send![class, generalPasteboard];
        let board = board?;
        let before: isize = msg_send![&*board, changeCount];
        let items: Option<Retained<AnyObject>> = msg_send![&*board, pasteboardItems];
        let items = items?;
        let count: usize = msg_send![&*items, count];
        if count != 1 {
            return None;
        }
        let item: Retained<AnyObject> = msg_send![&*items, objectAtIndex: 0usize];
        let types: Option<Retained<AnyObject>> = msg_send![&*item, types];
        let types = types?;
        let count: usize = msg_send![&*types, count];
        let mut plain = None;
        for i in 0..count {
            let ty: Retained<AnyObject> = msg_send![&*types, objectAtIndex: i];
            let name: *const c_char = msg_send![&*ty, UTF8String];
            if name.is_null() {
                return None;
            }
            let name = CStr::from_ptr(name).to_str().ok()?;
            if concealed(name) {
                return None;
            }
            if name == "public.utf8-plain-text" {
                plain = Some(ty);
            }
        }
        let ty = plain?;
        let data: Option<Retained<AnyObject>> = msg_send![&*item, dataForType: &*ty];
        let data = data?;
        let len: usize = msg_send![&*data, length];
        let bytes: *const u8 = msg_send![&*data, bytes];
        let after: isize = msg_send![&*board, changeCount];
        if after != before || len == 0 || len > 16 * 1024 * 1024 || bytes.is_null() {
            return None;
        }
        std::str::from_utf8(std::slice::from_raw_parts(bytes, len))
            .ok()
            .map(str::to_owned)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn selection_is_exact_bounded_and_unicode_safe() {
        for s in ["hello", "😄 Å漢字", "a\nb", "é"] {
            let value = Owned::string(s).unwrap();
            let n = s.encode_utf16().count() as isize;
            assert_eq!(selected_string(&value, n).as_deref(), Some(s));
            assert!(selected_string(&value, n+1).is_none());
        }
        for s in ["", "  ", "a\0b", &"a".repeat(6001), &"é".repeat(3001)] {
            assert!(selected_string(&Owned::string(s).unwrap(), s.encode_utf16().count() as isize).is_none());
        }
    }

    #[test]
    fn types_once_and_only_when_the_write_did_nothing() {
        assert_eq!(land(|_| true, || panic!("text already landed")), Ok(()));
        let typed = std::cell::Cell::new(0);
        assert_eq!(land(|_| typed.get() == 1, || { typed.set(typed.get() + 1); true }), Ok(()));
        assert_eq!(land(|_| false, || true), Err(DeliveryError::Uncertain));
        assert_eq!(land(|_| false, || false), Err(DeliveryError::Uncertain));

        let text = "Let’s meet at café 😄😄😄😄😄😄😄😄😄😄😄 漢字\nthen go.";
        let chunks = key_chunks(text);
        assert!(chunks.iter().all(|c| c.len() <= 20 && String::from_utf16(c).is_ok()));
        assert_eq!(String::from_utf16(&chunks.concat()).unwrap(), text);
    }

    #[test]
    fn hears_when_another_app_comes_to_the_front() {
        static HEARD: AtomicUsize = AtomicUsize::new(0);
        let watcher = watch(|| { HEARD.fetch_add(1, Ordering::Relaxed); }).unwrap();
        let before = HEARD.load(Ordering::Relaxed);
        unsafe {
            let center = workspace_center().unwrap();
            let _: () = msg_send![&*center, postNotificationName: &*NSString::from_str(ACTIVATED), object: None::<&AnyObject>];
            assert_eq!(HEARD.load(Ordering::Relaxed), before + 1);
            let _: () = msg_send![&*center, removeObserver: &*watcher];
        }
    }

    #[test]
    fn excludes_password_manager_and_temporary_clipboard_items() {
        for ty in [
            "org.nspasteboard.TransientType",
            "org.nspasteboard.AutoGeneratedType",
            "org.nspasteboard.ConcealedType",
            "com.agilebits.onepassword",
        ] {
            assert!(concealed(ty));
        }
        assert!(!concealed("public.utf8-plain-text"));
    }

    #[test]
    fn target_comparison_includes_process_window_field_and_range() {
        // Independent local AX handles, no permission prompts or external editing.
        let element = |pid| Element(Owned::new(unsafe { AXUIElementCreateApplication(pid) }).unwrap());
        let target = |pid, window, field, location, length| Target {
            pid,
            window: element(window),
            field: element(field),
            selection: Range { location, length },
        };
        let base = target(10, 11, 12, 7, 0);
        assert!(base == target(10, 11, 12, 7, 0));
        assert!(base != target(20, 11, 12, 7, 0));
        assert!(base != target(10, 21, 12, 7, 0));
        assert!(base != target(10, 11, 22, 7, 0));
        assert!(base != target(10, 11, 12, 8, 0));
        assert!(base != target(10, 11, 12, 7, 2));

        let selection = target(10, 11, 12, 7, 3);
        for text in [None, Some("new".to_string())] {
            assert_eq!(replace_once(&selection, Some(&selection), "old", |_| text,
                |_| panic!("changed text must not be written")), Err(DeliveryError::Changed));
        }
        assert_eq!(replace_once(&selection, Some(&base), "old",
            |_| panic!("must not read a changed field"), |_| panic!("unexpected write")), Err(DeliveryError::Changed));
        for status in [0, -25204] {
            let mut calls = 0;
            let outcome = replace_once(&selection, Some(&selection), "old", |_| Some("old".into()), |_| {
                calls += 1;
                status
            });
            assert_eq!(calls, 1);
            assert_eq!(outcome, if status == 0 { Ok(()) } else { Err(DeliveryError::Uncertain) });
        }
        let choices = [
            None, // revoked trust, unsupported or secure field
            Some(target(20, 11, 12, 7, 0)),
            Some(target(10, 21, 12, 7, 0)),
            Some(target(10, 11, 22, 7, 0)),
            Some(target(10, 11, 12, 8, 0)),
            Some(target(10, 11, 12, 7, 2)),
        ];
        for i in 0..1000 {
            let changed = choices[i % choices.len()].as_ref();
            assert_eq!(dispatch_once(&base, changed, |_| panic!("wrong destination")), Err(DeliveryError::Changed));
            let mut calls = 0;
            let status = if i % 2 == 0 { 0 } else { -25204 }; // ambiguous AX failure
            let result = dispatch_once(&base, Some(&base), |field| {
                assert!(std::ptr::eq(field, &base.field));
                calls += 1;
                status
            });
            assert_eq!(calls, 1);
            assert_eq!(result, if status == 0 { Ok(()) } else { Err(DeliveryError::Uncertain) });
        }
    }
}
