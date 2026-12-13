//! Bare modifier-key push-to-talk with chord guard, plus global Escape cancellation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::hotkey::ModifierKey;

pub const CHORD_GUARD_MS: u64 = 180;
const CHORD_GUARD_DURATION: Duration = Duration::from_millis(CHORD_GUARD_MS);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordEvent {
    Hotkey(bool),
    Cancel,
}

/// Pure state machine preventing modifier+key shortcuts (e.g. Option+E, Cmd+C) from firing PTT.
#[derive(Debug, Default)]
pub struct ChordGuard {
    held_since: Option<Instant>,
    chorded: bool,
    started: bool,
}

impl ChordGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_held(&self) -> bool {
        self.held_since.is_some()
    }

    pub fn is_chorded(&self) -> bool {
        self.chorded
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn reset(&mut self) {
        self.held_since = None;
        self.chorded = false;
        self.started = false;
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        match self.held_since {
            Some(t) if !self.chorded && !self.started => Some(t + CHORD_GUARD_DURATION),
            _ => None,
        }
    }

    pub fn modifier_down(&mut self, now: Instant) -> Option<ChordEvent> {
        if self.held_since.is_some() {
            return None;
        }
        self.held_since = Some(now);
        self.chorded = false;
        self.started = false;
        None
    }

    /// Call when `CHORD_GUARD_MS` elapses to promote an unchorded hold into a `Hotkey(true)` press.
    pub fn poll(&mut self, now: Instant) -> Option<ChordEvent> {
        let down_at = self.held_since?;
        if !self.chorded && !self.started && now.saturating_duration_since(down_at) >= CHORD_GUARD_DURATION {
            self.started = true;
            return Some(ChordEvent::Hotkey(true));
        }
        None
    }

    /// Marks the active modifier hold as chorded; cancels if dictation already started.
    pub fn other_key_down(&mut self, _now: Instant) -> Option<ChordEvent> {
        self.held_since?;
        self.chorded = true;
        if self.started {
            self.started = false;
            return Some(ChordEvent::Cancel);
        }
        None
    }

    pub fn modifier_up(&mut self, _now: Instant) -> Vec<ChordEvent> {
        let Some(_) = self.held_since.take() else {
            return Vec::new();
        };
        if self.chorded {
            self.chorded = false;
            self.started = false;
            return Vec::new();
        }
        if self.started {
            self.started = false;
            return vec![ChordEvent::Hotkey(false)];
        }
        vec![ChordEvent::Hotkey(true), ChordEvent::Hotkey(false)]
    }
}

struct SharedState {
    active_key: Option<ModifierKey>,
    guard: ChordGuard,
    stop: bool,
    esc_enabled: Arc<AtomicBool>,
    on_hotkey: Arc<dyn Fn(bool) + Send + Sync>,
    on_cancel: Arc<dyn Fn() + Send + Sync>,
}

fn dispatch_events(
    events: &[ChordEvent],
    esc: bool,
    on_hotkey: &(dyn Fn(bool) + Send + Sync),
    on_cancel: &(dyn Fn() + Send + Sync),
) {
    let mut cancelled = false;
    if esc {
        on_cancel();
        cancelled = true;
    }
    for &ev in events {
        match ev {
            ChordEvent::Hotkey(pressed) => on_hotkey(pressed),
            ChordEvent::Cancel if !cancelled => {
                on_cancel();
                cancelled = true;
            }
            ChordEvent::Cancel => {}
        }
    }
}

fn spawn_timer_thread(state: Arc<(Mutex<SharedState>, Condvar)>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let (mu, cvar) = &*state;
        let mut st = mu.lock().unwrap();
        loop {
            if st.stop {
                break;
            }
            let now = Instant::now();
            if let Some(ev) = st.guard.poll(now) {
                // Enqueue the press before the platform thread can enqueue its release.
                // Releasing this lock first can strand Hold in the recording state.
                match ev {
                    ChordEvent::Hotkey(p) => (st.on_hotkey)(p),
                    ChordEvent::Cancel => (st.on_cancel)(),
                }
                continue;
            }
            match st.guard.next_deadline() {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(now);
                    let (g, _) = cvar.wait_timeout(st, wait).unwrap();
                    st = g;
                }
                None => {
                    st = cvar.wait(st).unwrap();
                }
            }
        }
    })
}

/// Background watcher for an optional bare `ModifierKey` and global `Escape` cancel.
pub struct ModKeyWatcher {
    state: Arc<(Mutex<SharedState>, Condvar)>,
    timer_thread: Option<JoinHandle<()>>,
    platform: platform::Handle,
}

impl ModKeyWatcher {
    pub fn start(
        active_key: Option<ModifierKey>,
        esc_enabled: Arc<AtomicBool>,
        on_hotkey: impl Fn(bool) + Send + Sync + 'static,
        on_cancel: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let state = Arc::new((
            Mutex::new(SharedState {
                active_key,
                guard: ChordGuard::new(),
                stop: false,
                esc_enabled,
                on_hotkey: Arc::new(on_hotkey),
                on_cancel: Arc::new(on_cancel),
            }),
            Condvar::new(),
        ));
        let timer_thread = Some(spawn_timer_thread(state.clone()));
        match platform::start(state.clone()) {
            Ok(platform) => Ok(Self { state, timer_thread, platform }),
            Err(e) => {
                {
                    let (mu, cvar) = &*state;
                    mu.lock().unwrap().stop = true;
                    cvar.notify_all();
                }
                if let Some(h) = timer_thread {
                    let _ = h.join();
                }
                Err(e)
            }
        }
    }

    pub fn set_active_key(&self, key: Option<ModifierKey>) {
        let (mu, cvar) = &*self.state;
        let mut st = mu.lock().unwrap();
        if st.active_key != key {
            st.active_key = key;
            st.guard.reset();
            cvar.notify_all();
        }
    }
}

impl Drop for ModKeyWatcher {
    fn drop(&mut self) {
        self.platform.stop();
        {
            let (mu, cvar) = &*self.state;
            mu.lock().unwrap().stop = true;
            cvar.notify_all();
        }
        if let Some(h) = self.timer_thread.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::AtomicPtr;
    use std::sync::mpsc;

    use anyhow::anyhow;

    const K_CG_SESSION_EVENT_TAP: u32 = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
    const K_CG_EVENT_KEY_DOWN: u32 = 10;
    const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
    const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
    const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: u32 = 1;

    const KEY_RIGHT_OPTION: i64 = 61;
    const KEY_LEFT_OPTION: i64 = 58;
    const KEY_FN: i64 = 63;
    const KEY_CAPS_LOCK: i64 = 57;
    const KEY_RIGHT_CMD: i64 = 54;
    const KEY_RIGHT_CTRL: i64 = 62;
    const KEY_ESCAPE: i64 = 53;

    const NX_ALPHASHIFTMASK: u64 = 0x0001_0000;
    const NX_SHIFTMASK: u64 = 0x0002_0000;
    const NX_CONTROLMASK: u64 = 0x0004_0000;
    const NX_ALTERNATEMASK: u64 = 0x0008_0000;
    const NX_COMMANDMASK: u64 = 0x0010_0000;
    const NX_SECONDARYFNMASK: u64 = 0x0080_0000;

    const NX_DEVICERCMDKEYMASK: u64 = 0x0000_0010;
    const NX_DEVICELALTKEYMASK: u64 = 0x0000_0020;
    const NX_DEVICERALTKEYMASK: u64 = 0x0000_0040;
    const NX_DEVICERCTLKEYMASK: u64 = 0x0000_2000;

    type CFMachPortRef = *mut c_void;
    type CFRunLoopSourceRef = *mut c_void;
    type CFRunLoopRef = *mut c_void;
    type CGEventRef = *mut c_void;
    type CGEventTapProxy = *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: unsafe extern "C" fn(CGEventTapProxy, u32, CGEventRef, *mut c_void) -> CGEventRef,
            user_info: *mut c_void,
        ) -> CFMachPortRef;
        fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
        fn CGEventGetFlags(event: CGEventRef) -> u64;
        fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
        fn CGEventSourceFlagsState(state_id: u32) -> u64;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFMachPortCreateRunLoopSource(allocator: *const c_void, port: CFMachPortRef, order: isize) -> CFRunLoopSourceRef;
        fn CFMachPortInvalidate(port: CFMachPortRef);
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: *const c_void);
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: CFRunLoopRef);
        fn CFRetain(cf: *const c_void) -> *const c_void;
        fn CFRelease(cf: *const c_void);
        static kCFRunLoopCommonModes: *const c_void;
    }

    struct TapContext {
        state: Arc<(Mutex<SharedState>, Condvar)>,
        tap_port: AtomicPtr<c_void>,
        last_alpha_shift: AtomicBool,
        prev_flags: Mutex<u64>,
    }

    fn keycode_for(k: ModifierKey) -> i64 {
        match k {
            ModifierKey::RightOption => KEY_RIGHT_OPTION,
            ModifierKey::LeftOption => KEY_LEFT_OPTION,
            ModifierKey::Fn => KEY_FN,
            ModifierKey::CapsLock => KEY_CAPS_LOCK,
            ModifierKey::RightCmd => KEY_RIGHT_CMD,
            ModifierKey::RightCtrl => KEY_RIGHT_CTRL,
        }
    }

    fn is_modifier_down(key: ModifierKey, flags: u64, last_alpha_shift: &AtomicBool) -> bool {
        match key {
            ModifierKey::RightOption => {
                if (flags & (NX_DEVICERALTKEYMASK | NX_DEVICELALTKEYMASK)) != 0 {
                    (flags & NX_DEVICERALTKEYMASK) != 0
                } else {
                    (flags & NX_ALTERNATEMASK) != 0
                }
            }
            ModifierKey::LeftOption => {
                if (flags & (NX_DEVICERALTKEYMASK | NX_DEVICELALTKEYMASK)) != 0 {
                    (flags & NX_DEVICELALTKEYMASK) != 0
                } else {
                    (flags & NX_ALTERNATEMASK) != 0
                }
            }
            ModifierKey::Fn => (flags & NX_SECONDARYFNMASK) != 0,
            ModifierKey::RightCmd => {
                if (flags & NX_DEVICERCMDKEYMASK) != 0 {
                    true
                } else {
                    (flags & NX_COMMANDMASK) != 0 && (flags & 0x0000_0008) == 0
                }
            }
            ModifierKey::RightCtrl => {
                if (flags & NX_DEVICERCTLKEYMASK) != 0 {
                    true
                } else {
                    (flags & NX_CONTROLMASK) != 0 && (flags & 0x0000_0001) == 0
                }
            }
            ModifierKey::CapsLock => {
                let now = (flags & NX_ALPHASHIFTMASK) != 0;
                let prev = last_alpha_shift.swap(now, Ordering::Relaxed);
                // Caps Lock flips NX_ALPHASHIFTMASK on key-down and keeps it unchanged on key-up.
                now != prev
            }
        }
    }

    unsafe extern "C" fn tap_callback(
        _proxy: CGEventTapProxy,
        event_type: u32,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef {
        if user_info.is_null() {
            return event;
        }
        let ctx = unsafe { &*(user_info as *const TapContext) };

        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT {
            let port = ctx.tap_port.load(Ordering::Acquire);
            if !port.is_null() {
                unsafe { CGEventTapEnable(port, true) };
            }
            return event;
        }

        let keycode = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
        let now = Instant::now();

        if event_type == K_CG_EVENT_KEY_DOWN {
            let (esc, cancel_ev, on_hotkey, on_cancel) = {
                let (mu, cvar) = &*ctx.state;
                let mut st = mu.lock().unwrap();
                let esc = keycode == KEY_ESCAPE && st.esc_enabled.load(Ordering::Relaxed);
                let ev = if st.active_key.is_some() { st.guard.other_key_down(now) } else { None };
                if ev.is_some() {
                    cvar.notify_all();
                }
                (esc, ev, st.on_hotkey.clone(), st.on_cancel.clone())
            };
            dispatch_events(cancel_ev.as_slice(), esc, &*on_hotkey, &*on_cancel);
            return event;
        }

        if event_type == K_CG_EVENT_FLAGS_CHANGED {
            let flags = unsafe { CGEventGetFlags(event) };
            let prev_flags = {
                let mut pf = ctx.prev_flags.lock().unwrap();
                let prev = *pf;
                *pf = flags;
                prev
            };
            let (events, on_hotkey, on_cancel) = {
                let (mu, cvar) = &*ctx.state;
                let mut st = mu.lock().unwrap();
                let mut out = Vec::new();
                if let Some(active) = st.active_key {
                    if keycode == keycode_for(active) {
                        let down = is_modifier_down(active, flags, &ctx.last_alpha_shift);
                        if down {
                            if let Some(ev) = st.guard.modifier_down(now) {
                                out.push(ev);
                            }
                        } else {
                            out.extend(st.guard.modifier_up(now));
                        }
                        cvar.notify_all();
                    } else if st.guard.is_held() {
                        let mod_mask = NX_SHIFTMASK | NX_CONTROLMASK | NX_ALTERNATEMASK | NX_COMMANDMASK | NX_SECONDARYFNMASK;
                        if (flags & mod_mask) > (prev_flags & mod_mask) {
                            if let Some(ev) = st.guard.other_key_down(now) {
                                out.push(ev);
                            }
                            cvar.notify_all();
                        }
                    }
                }
                (out, st.on_hotkey.clone(), st.on_cancel.clone())
            };
            dispatch_events(&events, false, &*on_hotkey, &*on_cancel);
        }

        event
    }

    pub struct Handle {
        run_loop: Arc<AtomicPtr<c_void>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Handle {
        pub fn stop(&mut self) {
            let rl = self.run_loop.load(Ordering::Acquire);
            if !rl.is_null() {
                unsafe { CFRunLoopStop(rl) };
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    pub fn start(state: Arc<(Mutex<SharedState>, Condvar)>) -> Result<Handle> {
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();
        let run_loop = Arc::new(AtomicPtr::new(std::ptr::null_mut()));
        let rl_ref = run_loop.clone();

        let thread = std::thread::spawn(move || {
            let initial_flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE) };
            let ctx = Box::new(TapContext {
                state,
                tap_port: AtomicPtr::new(std::ptr::null_mut()),
                last_alpha_shift: AtomicBool::new((initial_flags & NX_ALPHASHIFTMASK) != 0),
                prev_flags: Mutex::new(initial_flags),
            });
            let ctx_ptr = Box::into_raw(ctx);
            let mask = (1u64 << K_CG_EVENT_KEY_DOWN) | (1u64 << K_CG_EVENT_FLAGS_CHANGED);
            let tap = unsafe {
                CGEventTapCreate(
                    K_CG_SESSION_EVENT_TAP,
                    K_CG_HEAD_INSERT_EVENT_TAP,
                    K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                    mask,
                    tap_callback,
                    ctx_ptr as *mut c_void,
                )
            };
            if tap.is_null() {
                unsafe { drop(Box::from_raw(ctx_ptr)) };
                let _ = init_tx.send(Err(anyhow!(
                    "bare modifier keys and Esc cancel require Accessibility / Input Monitoring permission"
                )));
                return;
            }
            unsafe { (*ctx_ptr).tap_port.store(tap, Ordering::Release) };
            let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0) };
            if source.is_null() {
                unsafe {
                    CFMachPortInvalidate(tap);
                    CFRelease(tap);
                    drop(Box::from_raw(ctx_ptr));
                }
                let _ = init_tx.send(Err(anyhow!("failed to create CFRunLoopSource for event tap")));
                return;
            }
            let rl = unsafe { CFRunLoopGetCurrent() };
            unsafe {
                CFRetain(rl);
                rl_ref.store(rl, Ordering::Release);
                CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
            }
            let _ = init_tx.send(Ok(()));
            unsafe {
                CFRunLoopRun();
                rl_ref.store(std::ptr::null_mut(), Ordering::Release);
                CFMachPortInvalidate(tap);
                CFRelease(source);
                CFRelease(tap);
                CFRelease(rl);
                drop(Box::from_raw(ctx_ptr));
            }
        });

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Handle { run_loop, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!("macOS event tap thread exited unexpectedly"))
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;

    use anyhow::anyhow;

    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_QUIT: u32 = 0x0012;

    const VK_CAPITAL: u32 = 0x14;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_RWIN: u32 = 0x5C;
    const VK_RCONTROL: u32 = 0xA3;
    const VK_LMENU: u32 = 0xA4;
    const VK_RMENU: u32 = 0xA5;

    #[repr(C)]
    struct KBDLLHOOKSTRUCT {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: POINT,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            lpfn: unsafe extern "system" fn(i32, usize, isize) -> isize,
            hmod: *mut c_void,
            dw_thread_id: u32,
        ) -> *mut c_void;
        fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
        fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
        fn GetMessageW(lp_msg: *mut MSG, h_wnd: *mut c_void, min: u32, max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const MSG) -> i32;
        fn DispatchMessageW(lp_msg: *const MSG) -> isize;
        fn PostThreadMessageW(id_thread: u32, msg: u32, w_param: usize, l_param: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    static HOOK_STATE: Mutex<Option<Arc<(Mutex<SharedState>, Condvar)>>> = Mutex::new(None);

    fn vk_for(k: ModifierKey) -> Option<u32> {
        match k {
            ModifierKey::RightOption => Some(VK_RMENU),
            ModifierKey::LeftOption => Some(VK_LMENU),
            ModifierKey::CapsLock => Some(VK_CAPITAL),
            ModifierKey::RightCmd => Some(VK_RWIN),
            ModifierKey::RightCtrl => Some(VK_RCONTROL),
            ModifierKey::Fn => None, // Fn is hardware-handled on most Windows laptops
        }
    }

    unsafe extern "system" fn hook_proc(n_code: i32, w_param: usize, l_param: isize) -> isize {
        if n_code >= 0 {
            let kb = unsafe { &*(l_param as *const KBDLLHOOKSTRUCT) };
            let is_down = w_param == WM_KEYDOWN || w_param == WM_SYSKEYDOWN;
            let is_up = w_param == WM_KEYUP || w_param == WM_SYSKEYUP;
            if let Some(shared) = HOOK_STATE.lock().ok().and_then(|g| g.clone()) {
                let now = Instant::now();
                let (esc, events, on_hotkey, on_cancel) = {
                    let (mu, cvar) = &*shared;
                    let mut st = mu.lock().unwrap();
                    let esc = is_down && kb.vk_code == VK_ESCAPE && st.esc_enabled.load(Ordering::Relaxed);
                    let mut out = Vec::new();
                    if let Some(active) = st.active_key {
                        if vk_for(active) == Some(kb.vk_code) {
                            if is_down {
                                if let Some(ev) = st.guard.modifier_down(now) {
                                    out.push(ev);
                                }
                            } else if is_up {
                                out.extend(st.guard.modifier_up(now));
                            }
                            cvar.notify_all();
                        } else if is_down {
                            if let Some(ev) = st.guard.other_key_down(now) {
                                out.push(ev);
                            }
                            cvar.notify_all();
                        }
                    }
                    (esc, out, st.on_hotkey.clone(), st.on_cancel.clone())
                };
                dispatch_events(&events, esc, &*on_hotkey, &*on_cancel);
            }
        }
        unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) }
    }

    pub struct Handle {
        thread_id: Arc<AtomicU32>,
        thread: Option<JoinHandle<()>>,
    }

    impl Handle {
        pub fn stop(&mut self) {
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
            *HOOK_STATE.lock().unwrap() = None;
        }
    }

    pub fn start(state: Arc<(Mutex<SharedState>, Condvar)>) -> Result<Handle> {
        *HOOK_STATE.lock().unwrap() = Some(state);
        let thread_id = Arc::new(AtomicU32::new(0));
        let tid_ref = thread_id.clone();
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();

        let thread = std::thread::spawn(move || {
            let tid = unsafe { GetCurrentThreadId() };
            tid_ref.store(tid, Ordering::Release);
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, hook_proc, std::ptr::null_mut(), 0) };
            if hook.is_null() {
                let _ = init_tx.send(Err(anyhow!("failed to install WH_KEYBOARD_LL hook")));
                return;
            }
            let _ = init_tx.send(Ok(()));
            let mut msg = MSG {
                hwnd: std::ptr::null_mut(),
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: POINT { x: 0, y: 0 },
            };
            while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            unsafe { UnhookWindowsHookEx(hook) };
        });

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Handle { thread_id, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                *HOOK_STATE.lock().unwrap() = None;
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                *HOOK_STATE.lock().unwrap() = None;
                Err(anyhow!("Windows keyboard hook thread exited unexpectedly"))
            }
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::*;
    use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
    use std::sync::mpsc;

    use anyhow::{anyhow, bail};

    const RTLD_LAZY: c_int = 1;
    const XK_ESCAPE: c_ulong = 0xFF1B;
    const XK_CAPS_LOCK: c_ulong = 0xFFE5;
    const XK_CONTROL_R: c_ulong = 0xFFE4;
    const XK_ALT_L: c_ulong = 0xFFE9;
    const XK_ALT_R: c_ulong = 0xFFEA;
    const XK_SUPER_R: c_ulong = 0xFFEC;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    type XOpenDisplayFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type XCloseDisplayFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type XKeysymToKeycodeFn = unsafe extern "C" fn(*mut c_void, c_ulong) -> u8;
    type XQueryKeymapFn = unsafe extern "C" fn(*mut c_void, *mut u8) -> c_int;

    struct X11Api {
        lib: *mut c_void,
        open_display: XOpenDisplayFn,
        close_display: XCloseDisplayFn,
        keysym_to_keycode: XKeysymToKeycodeFn,
        query_keymap: XQueryKeymapFn,
    }

    unsafe impl Send for X11Api {}

    impl X11Api {
        fn load() -> Result<Self> {
            unsafe {
                let lib = dlopen(c"libX11.so.6".as_ptr(), RTLD_LAZY);
                if lib.is_null() {
                    bail!("libX11.so.6 unavailable");
                }
                let load_sym = |name: &CStr| -> Result<*mut c_void> {
                    let sym = dlsym(lib, name.as_ptr());
                    if sym.is_null() {
                        bail!("missing X11 symbol {}", name.to_string_lossy());
                    }
                    Ok(sym)
                };
                let res = (|| -> Result<Self> {
                    Ok(Self {
                        lib,
                        open_display: std::mem::transmute(load_sym(c"XOpenDisplay")?),
                        close_display: std::mem::transmute(load_sym(c"XCloseDisplay")?),
                        keysym_to_keycode: std::mem::transmute(load_sym(c"XKeysymToKeycode")?),
                        query_keymap: std::mem::transmute(load_sym(c"XQueryKeymap")?),
                    })
                })();
                if res.is_err() {
                    dlclose(lib);
                }
                res
            }
        }
    }

    impl Drop for X11Api {
        fn drop(&mut self) {
            unsafe { dlclose(self.lib) };
        }
    }

    fn is_wayland_session() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"))
    }

    fn keysym_for(k: ModifierKey) -> Option<c_ulong> {
        match k {
            ModifierKey::RightOption => Some(XK_ALT_R),
            ModifierKey::LeftOption => Some(XK_ALT_L),
            ModifierKey::CapsLock => Some(XK_CAPS_LOCK),
            ModifierKey::RightCmd => Some(XK_SUPER_R),
            ModifierKey::RightCtrl => Some(XK_CONTROL_R),
            ModifierKey::Fn => None,
        }
    }

    fn key_is_down(map: &[u8; 32], keycode: u8) -> bool {
        if keycode == 0 {
            return false;
        }
        let byte = (keycode / 8) as usize;
        let bit = keycode % 8;
        byte < 32 && (map[byte] & (1 << bit)) != 0
    }

    pub struct Handle {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Handle {
        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    pub fn start(state: Arc<(Mutex<SharedState>, Condvar)>) -> Result<Handle> {
        if is_wayland_session() {
            bail!("bare modifier keys and Esc cancel are not supported on Wayland; bind `cadence --toggle` and `cadence --cancel` in your compositor");
        }
        let api = X11Api::load().map_err(|_| {
            anyhow!("X11 key listener unavailable; bind `cadence --toggle` and `cadence --cancel`")
        })?;
        let display_name = std::env::var("DISPLAY").ok().and_then(|d| CString::new(d).ok());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = stop.clone();
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();

        let thread = std::thread::spawn(move || {
            let dpy = unsafe {
                (api.open_display)(display_name.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()))
            };
            if dpy.is_null() {
                let _ = init_tx.send(Err(anyhow!("cannot open X11 display; use `cadence --toggle` / `--cancel`")));
                return;
            }
            let esc_kc = unsafe { (api.keysym_to_keycode)(dpy, XK_ESCAPE) };
            let mut prev = [0u8; 32];
            unsafe { (api.query_keymap)(dpy, prev.as_mut_ptr()) };
            let _ = init_tx.send(Ok(()));

            while !stop_w.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(15));
                let mut cur = [0u8; 32];
                unsafe { (api.query_keymap)(dpy, cur.as_mut_ptr()) };
                if cur == prev {
                    continue;
                }
                let now = Instant::now();
                let esc_pressed = esc_kc != 0 && key_is_down(&cur, esc_kc) && !key_is_down(&prev, esc_kc);
                let (esc_on, events, on_hotkey, on_cancel) = {
                    let (mu, cvar) = &*state;
                    let mut st = mu.lock().unwrap();
                    let active_kc = st
                        .active_key
                        .and_then(keysym_for)
                        .map(|sym| unsafe { (api.keysym_to_keycode)(dpy, sym) })
                        .unwrap_or(0);
                    let esc_on = esc_pressed && st.esc_enabled.load(Ordering::Relaxed);
                    let mut out = Vec::new();
                    if active_kc != 0 {
                        let was_down = key_is_down(&prev, active_kc);
                        let is_down = key_is_down(&cur, active_kc);
                        if !was_down && is_down {
                            if let Some(ev) = st.guard.modifier_down(now) {
                                out.push(ev);
                            }
                            cvar.notify_all();
                        } else if was_down && !is_down {
                            out.extend(st.guard.modifier_up(now));
                            cvar.notify_all();
                        }
                        let mut other_pressed = false;
                        for byte in 0..32usize {
                            let newly_down = cur[byte] & !prev[byte];
                            if newly_down != 0 {
                                for bit in 0..8u8 {
                                    if (newly_down & (1 << bit)) != 0 {
                                        let kc = (byte as u8) * 8 + bit;
                                        if kc != active_kc {
                                            other_pressed = true;
                                        }
                                    }
                                }
                            }
                        }
                        if other_pressed {
                            if let Some(ev) = st.guard.other_key_down(now) {
                                out.push(ev);
                            }
                            cvar.notify_all();
                        }
                    }
                    (esc_on, out, st.on_hotkey.clone(), st.on_cancel.clone())
                };
                dispatch_events(&events, esc_on, &*on_hotkey, &*on_cancel);
                prev = cur;
            }
            unsafe { (api.close_display)(dpy) };
        });

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Handle { stop, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!("X11 key listener thread exited unexpectedly"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chord_guard_suppresses_early_chord() {
        let mut g = ChordGuard::new();
        let t0 = Instant::now();
        assert_eq!(g.modifier_down(t0), None);
        assert_eq!(g.other_key_down(t0 + Duration::from_millis(40)), None);
        assert!(g.is_chorded());
        assert_eq!(g.poll(t0 + Duration::from_millis(CHORD_GUARD_MS + 10)), None);
        assert!(g.modifier_up(t0 + Duration::from_millis(220)).is_empty());
    }

    #[test]
    fn chord_guard_cancels_if_already_started() {
        let mut g = ChordGuard::new();
        let t0 = Instant::now();
        assert_eq!(g.modifier_down(t0), None);
        assert_eq!(
            g.poll(t0 + Duration::from_millis(CHORD_GUARD_MS)),
            Some(ChordEvent::Hotkey(true))
        );
        assert!(g.is_started());
        assert_eq!(
            g.other_key_down(t0 + Duration::from_millis(250)),
            Some(ChordEvent::Cancel)
        );
        assert!(g.is_chorded());
        assert!(!g.is_started());
        assert!(g.modifier_up(t0 + Duration::from_millis(300)).is_empty());
    }

    #[test]
    fn chord_guard_emits_tap_and_hold_cleanly() {
        let mut g = ChordGuard::new();
        let t0 = Instant::now();
        // Quick tap before CHORD_GUARD_MS
        assert_eq!(g.modifier_down(t0), None);
        assert_eq!(
            g.modifier_up(t0 + Duration::from_millis(70)),
            vec![ChordEvent::Hotkey(true), ChordEvent::Hotkey(false)]
        );

        // Long hold past CHORD_GUARD_MS
        assert_eq!(g.modifier_down(t0 + Duration::from_millis(500)), None);
        assert_eq!(
            g.poll(t0 + Duration::from_millis(500 + CHORD_GUARD_MS)),
            Some(ChordEvent::Hotkey(true))
        );
        assert_eq!(
            g.modifier_up(t0 + Duration::from_millis(1200)),
            vec![ChordEvent::Hotkey(false)]
        );
    }

    #[test]
    fn rapid_modifier_release_never_latches_hold() {
        use crate::hotkey::{on_key, Action, Mode};
        let mut guard = ChordGuard::new();
        let start = Instant::now();
        for ms in [0, CHORD_GUARD_MS - 1, CHORD_GUARD_MS, 399, 400, 401] {
            let held = Duration::from_millis(ms);
            guard.modifier_down(start);
            let promoted = guard.poll(start + held);
            let events = promoted.into_iter().chain(guard.modifier_up(start + held));
            let mut live = false;
            for event in events {
                let ChordEvent::Hotkey(down) = event else { panic!("unexpected cancellation") };
                match on_key(Mode::Hold, live, down, held) {
                    Some(Action::Start) => live = true,
                    Some(Action::Stop) => live = false,
                    None => {}
                }
            }
            assert!(!live);
        }
    }

    #[test]
    fn chord_guard_ignores_other_keys_when_idle() {
        let mut g = ChordGuard::new();
        let t0 = Instant::now();
        assert_eq!(g.other_key_down(t0), None);
        assert!(!g.is_chorded());
        assert!(!g.is_held());
    }
}
