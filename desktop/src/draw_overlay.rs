//! Native macOS full-screen transparent Draw overlay and draggable thumbnail dock.
//!
//! Off macOS, this module compiles to lightweight no-ops; users still view, zoom, and copy
//! captures in the main Cadence window.

use std::path::PathBuf;

use crate::draw::{DrawCapture, DrawColor, Stroke};
use crate::screen::ScreenRect;

#[derive(Clone, Debug)]
pub enum OverlayEvent {
    StrokeFinished {
        stroke: Stroke,
        screen_bounds: ScreenRect,
        exclude_window_id: Option<u32>,
    },
    ColorChanged(DrawColor),
    RequestUndo,
    RequestClose,
    DockCopy(String),
    DockCopyAll,
    DockRemove(String),
    DockDone,
}

#[derive(Clone, Debug)]
pub struct DockItem {
    pub id: String,
    pub png: Vec<u8>,
    pub temp_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
}

impl From<&DrawCapture> for DockItem {
    fn from(c: &DrawCapture) -> Self {
        Self {
            id: c.id.clone(),
            png: c.png.clone(),
            temp_path: c.temp_path.clone(),
            width: c.width,
            height: c.height,
        }
    }
}

/// Converts an AppKit point (bottom-left origin on primary display) to CoreGraphics top-left origin.
pub fn appkit_to_cg_point(ax: f64, ay: f64, primary_screen_h: f64) -> (f64, f64) {
    (ax, primary_screen_h - ay)
}

/// Converts an AppKit screen rect (bottom-left origin) to CoreGraphics top-left origin.
pub fn appkit_to_cg_rect(x: f64, y: f64, w: f64, h: f64, primary_screen_h: f64) -> ScreenRect {
    ScreenRect::new(x, primary_screen_h - (y + h), w, h)
}

pub fn toolbar_status(count: usize, color: DrawColor) -> String {
    let shot_word = if count == 1 { "shot" } else { "shots" };
    format!(
        "Draw on screen · {} {} · {} · Drag to circle · Esc done",
        count,
        shot_word,
        color.label()
    )
}

#[cfg(target_os = "macos")]
pub use mac::{DrawDock, DrawOverlay};

#[cfg(target_os = "windows")]
pub use win::DrawOverlay;

#[cfg(target_os = "linux")]
pub use linux::DrawOverlay;

#[cfg(not(target_os = "macos"))]
use std::sync::Arc;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub struct DrawOverlay;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
impl DrawOverlay {
    pub fn open(
        _color: DrawColor,
        _count: usize,
        _on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
    ) -> Option<Self> {
        None
    }
    pub fn set_state(&mut self, _color: DrawColor, _count: usize) {}
    pub fn window_id(&self) -> u32 {
        0
    }
    pub fn close(&mut self) {}
}

#[cfg(not(target_os = "macos"))]
pub struct DrawDock;

#[cfg(not(target_os = "macos"))]
impl DrawDock {
    pub fn new(_on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>) -> Option<Self> {
        None
    }
    pub fn update(&mut self, _items: &[DockItem], _copied_id: Option<&str>) {}
    pub fn hide(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayShortcut {
    Close,
    Undo,
    Color(DrawColor),
}

/// Maps a key event (macOS virtual key code + optional unshifted characters + Command flag)
/// to an overlay action.
pub fn map_overlay_shortcut(
    key_code: u16,
    chars: Option<&str>,
    cmd: bool,
) -> Option<OverlayShortcut> {
    if key_code == 53 || key_code == 36 || key_code == 76 {
        return Some(OverlayShortcut::Close);
    }
    let c = chars?;
    if cmd && c.eq_ignore_ascii_case("z") {
        return Some(OverlayShortcut::Undo);
    }
    if !cmd {
        return match c {
            "1" => Some(OverlayShortcut::Color(DrawColor::Amber)),
            "2" => Some(OverlayShortcut::Color(DrawColor::Coral)),
            "3" => Some(OverlayShortcut::Color(DrawColor::Mint)),
            "4" => Some(OverlayShortcut::Color(DrawColor::Sky)),
            _ => None,
        };
    }
    None
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
fn color_from_digit(digit: u8) -> Option<DrawColor> {
    match digit {
        1 => Some(DrawColor::Amber),
        2 => Some(DrawColor::Coral),
        3 => Some(DrawColor::Mint),
        4 => Some(DrawColor::Sky),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicUsize, Ordering};
    use std::sync::mpsc::channel;
    use std::thread::JoinHandle;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    use crate::draw::{OneEuroFilter, StrokePoint, DEFAULT_STROKE_WIDTH_PT};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
        LineTo, MoveToEx, SelectObject, SetBkMode, SetTextColor, TextOutW, PAINTSTRUCT, PS_SOLID,
        TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, GetWindowLongPtrW, LoadCursorW, PostMessageW, PostQuitMessage,
        RegisterClassExW, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
        SetWindowLongPtrW, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
        IDC_CROSS, LWA_ALPHA, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNA, WDA_EXCLUDEFROMCAPTURE,
        WM_APP, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_PAINT, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const WM_SYNC_STATE: u32 = WM_APP + 1;

    struct SharedState {
        color: AtomicU8,
        count: AtomicUsize,
        closed: AtomicBool,
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
    }

    struct WindowState {
        shared: Arc<SharedState>,
        points: Vec<StrokePoint>,
        filter: OneEuroFilter,
        last_sample: Option<Instant>,
        drawing: bool,
        bounds: ScreenRect,
    }

    pub struct DrawOverlay {
        hwnd: Arc<AtomicIsize>,
        shared: Arc<SharedState>,
        worker: Option<JoinHandle<()>>,
    }

    fn color_ref(c: DrawColor) -> u32 {
        let [r, g, b, _] = c.rgba();
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn color_from_idx(idx: u8) -> DrawColor {
        DrawColor::ALL
            .get(idx as usize)
            .copied()
            .unwrap_or(DrawColor::Amber)
    }

    fn color_to_idx(c: DrawColor) -> u8 {
        DrawColor::ALL.iter().position(|&x| x == c).unwrap_or(0) as u8
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
        if msg == WM_DESTROY {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            PostQuitMessage(0);
            return 0;
        }
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let st = &mut *ptr;
        let x = ((lparam as usize) & 0xFFFF) as i16 as f64;
        let y = (((lparam as usize) >> 16) & 0xFFFF) as i16 as f64;

        match msg {
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_SYNC_STATE => {
                InvalidateRect(hwnd, null_mut(), 1);
                0
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                st.drawing = true;
                st.points.clear();
                st.filter.reset();
                st.last_sample = Some(Instant::now());
                let p = st.filter.filter(StrokePoint { x, y }, 0.0);
                st.points.push(p);
                InvalidateRect(hwnd, null_mut(), 0);
                0
            }
            WM_MOUSEMOVE if st.drawing => {
                let now = Instant::now();
                let dt = st
                    .last_sample
                    .replace(now)
                    .map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f64())
                    .clamp(1e-3, 0.25);
                let sp = st.filter.filter(StrokePoint { x, y }, dt);
                let last = st.points.last().copied();
                let push = last.is_none_or(|p| (p.x - sp.x).hypot(p.y - sp.y) >= 2.0);
                if push {
                    st.points.push(sp);
                    InvalidateRect(hwnd, null_mut(), 0);
                }
                0
            }
            WM_LBUTTONUP if st.drawing => {
                ReleaseCapture();
                st.drawing = false;
                st.points.push(StrokePoint { x, y });
                let pts = std::mem::take(&mut st.points);
                InvalidateRect(hwnd, null_mut(), 1);
                if pts.len() >= 2 {
                    let color = color_from_idx(st.shared.color.load(Ordering::Relaxed));
                    (st.shared.on_event)(OverlayEvent::StrokeFinished {
                        stroke: Stroke {
                            points: pts,
                            color,
                            width_pt: DEFAULT_STROKE_WIDTH_PT,
                            finished_at_ms: now_ms(),
                        },
                        screen_bounds: st.bounds,
                        exclude_window_id: Some(hwnd as usize as u32),
                    });
                }
                0
            }
            WM_KEYDOWN => {
                let vk = wparam as u16;
                if vk == VK_ESCAPE || vk == b'\r' as u16 {
                    (st.shared.on_event)(OverlayEvent::RequestClose);
                    DestroyWindow(hwnd);
                    return 0;
                }
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                if ctrl && vk == b'Z' as u16 {
                    (st.shared.on_event)(OverlayEvent::RequestUndo);
                    return 0;
                }
                if (b'1'..=b'4').contains(&(vk as u8)) {
                    if let Some(c) = color_from_digit(vk as u8 - b'0') {
                        st.shared.color.store(color_to_idx(c), Ordering::Relaxed);
                        (st.shared.on_event)(OverlayEvent::ColorChanged(c));
                        InvalidateRect(hwnd, null_mut(), 1);
                    }
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let bg = CreateSolidBrush(0x000D0D0D);
                let fill_rect = RECT {
                    left: 0,
                    top: 0,
                    right: st.bounds.w as i32,
                    bottom: st.bounds.h as i32,
                };
                FillRect(hdc, &fill_rect, bg);
                DeleteObject(bg);

                let color = color_from_idx(st.shared.color.load(Ordering::Relaxed));
                let count = st.shared.count.load(Ordering::Relaxed);
                let status: Vec<u16> = toolbar_status(count, color).encode_utf16().collect();
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, 0x00EBF3FB);
                TextOutW(hdc, 24, 20, status.as_ptr(), status.len() as i32);

                if st.points.len() >= 2 {
                    let pen = CreatePen(PS_SOLID, 4, color_ref(color));
                    let old = SelectObject(hdc, pen);
                    MoveToEx(
                        hdc,
                        st.points[0].x.round() as i32,
                        st.points[0].y.round() as i32,
                        null_mut(),
                    );
                    for p in &st.points[1..] {
                        LineTo(hdc, p.x.round() as i32, p.y.round() as i32);
                    }
                    SelectObject(hdc, old);
                    DeleteObject(pen);
                }
                EndPaint(hwnd, &ps);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    impl DrawOverlay {
        pub fn open(
            color: DrawColor,
            count: usize,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Option<Self> {
            let shared = Arc::new(SharedState {
                color: AtomicU8::new(color_to_idx(color)),
                count: AtomicUsize::new(count),
                closed: AtomicBool::new(false),
                on_event,
            });
            let hwnd_cell = Arc::new(AtomicIsize::new(0));
            let (ready_tx, ready_rx) = channel::<bool>();

            let sh = shared.clone();
            let hc = hwnd_cell.clone();
            let worker = std::thread::spawn(move || unsafe {
                let hinst = GetModuleHandleW(null_mut());
                let cls: Vec<u16> = "CadenceDrawOverlayWin\0".encode_utf16().collect();
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst,
                    hCursor: LoadCursorW(null_mut(), IDC_CROSS),
                    lpszClassName: cls.as_ptr(),
                    ..Default::default()
                };
                let _ = RegisterClassExW(&wc);

                let w = GetSystemMetrics(SM_CXSCREEN).max(1);
                let h = GetSystemMetrics(SM_CYSCREEN).max(1);
                let title: Vec<u16> = "Cadence Draw\0".encode_utf16().collect();
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                    cls.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    w,
                    h,
                    null_mut(),
                    null_mut(),
                    hinst,
                    null_mut(),
                );
                if hwnd.is_null() {
                    let _ = ready_tx.send(false);
                    return;
                }
                SetLayeredWindowAttributes(hwnd, 0, 36, LWA_ALPHA);
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                let state = Box::new(WindowState {
                    shared: sh.clone(),
                    points: Vec::new(),
                    filter: OneEuroFilter::default(),
                    last_sample: None,
                    drawing: false,
                    bounds: ScreenRect::new(0.0, 0.0, w as f64, h as f64),
                });
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
                hc.store(hwnd as isize, Ordering::Release);
                ShowWindow(hwnd, SW_SHOWNA);
                let _ = ready_tx.send(true);

                let mut msg: MSG = std::mem::zeroed();
                while !sh.closed.load(Ordering::Relaxed)
                    && GetMessageW(&mut msg, null_mut(), 0, 0) > 0
                {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                hc.store(0, Ordering::Release);
            });

            if ready_rx.recv().ok() != Some(true) {
                let _ = worker.join();
                return None;
            }
            Some(Self {
                hwnd: hwnd_cell,
                shared,
                worker: Some(worker),
            })
        }

        pub fn set_state(&mut self, color: DrawColor, count: usize) {
            self.shared.color.store(color_to_idx(color), Ordering::Relaxed);
            self.shared.count.store(count, Ordering::Relaxed);
            let raw = self.hwnd.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    PostMessageW(raw as HWND, WM_SYNC_STATE, 0, 0);
                }
            }
        }

        pub fn window_id(&self) -> u32 {
            self.hwnd.load(Ordering::Acquire) as usize as u32
        }

        pub fn close(&mut self) {
            self.shared.closed.store(true, Ordering::Release);
            let raw = self.hwnd.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    PostMessageW(raw as HWND, WM_CLOSE, 0, 0);
                }
            }
            if let Some(h) = self.worker.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for DrawOverlay {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
    use std::sync::mpsc::channel;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use crate::draw::{OneEuroFilter, StrokePoint, DEFAULT_STROKE_WIDTH_PT};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        self, CapStyle, CreateGCAux, CreateWindowAux, EventMask, GrabMode, JoinStyle, Segment,
        WindowClass,
    };
    use x11rb::protocol::Event;

    struct SharedState {
        color: AtomicU8,
        count: AtomicUsize,
        closed: AtomicBool,
        dirty: AtomicBool,
        window_id: AtomicU32,
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
    }

    pub struct DrawOverlay {
        shared: Arc<SharedState>,
        worker: Option<JoinHandle<()>>,
    }

    fn color_pixel(c: DrawColor) -> u32 {
        let [r, g, b, _] = c.rgba();
        ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
    }

    fn color_from_idx(idx: u8) -> DrawColor {
        DrawColor::ALL
            .get(idx as usize)
            .copied()
            .unwrap_or(DrawColor::Amber)
    }

    fn color_to_idx(c: DrawColor) -> u8 {
        DrawColor::ALL.iter().position(|&x| x == c).unwrap_or(0) as u8
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    impl DrawOverlay {
        pub fn open(
            color: DrawColor,
            count: usize,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Option<Self> {
            let shared = Arc::new(SharedState {
                color: AtomicU8::new(color_to_idx(color)),
                count: AtomicUsize::new(count),
                closed: AtomicBool::new(false),
                dirty: AtomicBool::new(false),
                window_id: AtomicU32::new(0),
                on_event,
            });
            let (ready_tx, ready_rx) = channel::<bool>();

            let sh = shared.clone();
            let worker = std::thread::spawn(move || {
                let Ok((conn, screen_num)) = x11rb::connect(None) else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let Some(screen) = conn.setup().roots.get(screen_num).cloned() else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let (w, h) = (screen.width_in_pixels.max(1), screen.height_in_pixels.max(1));
                let bounds = ScreenRect::new(0.0, 0.0, w as f64, h as f64);

                let Ok(wid) = conn.generate_id() else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let Ok(gc) = conn.generate_id() else {
                    let _ = ready_tx.send(false);
                    return;
                };

                let mask = EventMask::EXPOSURE
                    | EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::POINTER_MOTION
                    | EventMask::KEY_PRESS;
                if xproto::create_window(
                    &conn,
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    wid,
                    screen.root,
                    0,
                    0,
                    w,
                    h,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    screen.root_visual,
                    &CreateWindowAux::new()
                        .background_pixel(screen.black_pixel)
                        .override_redirect(1)
                        .event_mask(mask),
                )
                .is_err()
                {
                    let _ = ready_tx.send(false);
                    return;
                }

                let _ = xproto::create_gc(
                    &conn,
                    gc,
                    wid,
                    &CreateGCAux::new()
                        .foreground(color_pixel(color))
                        .line_width(4)
                        .cap_style(CapStyle::ROUND)
                        .join_style(JoinStyle::ROUND),
                );
                let _ = xproto::map_window(&conn, wid);
                let _ = xproto::grab_pointer(
                    &conn,
                    false,
                    wid,
                    EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    x11rb::NONE,
                    x11rb::NONE,
                    x11rb::CURRENT_TIME,
                );
                let _ = xproto::grab_keyboard(
                    &conn,
                    false,
                    wid,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                );
                let _ = conn.flush();

                sh.window_id.store(wid, Ordering::Release);
                let _ = ready_tx.send(true);

                let mut points: Vec<StrokePoint> = Vec::new();
                let mut filter = OneEuroFilter::default();
                let mut last_sample: Option<Instant> = None;
                let mut drawing = false;

                while !sh.closed.load(Ordering::Relaxed) {
                    if sh.dirty.swap(false, Ordering::AcqRel) {
                        let c = color_from_idx(sh.color.load(Ordering::Relaxed));
                        let _ = xproto::change_gc(
                            &conn,
                            gc,
                            &xproto::ChangeGCAux::new().foreground(color_pixel(c)),
                        );
                        let _ = xproto::clear_area(&conn, true, wid, 0, 0, w, h);
                        let _ = conn.flush();
                    }
                    match conn.poll_for_event() {
                        Ok(Some(ev)) => match ev {
                            Event::Expose(_) => {
                                let c = color_from_idx(sh.color.load(Ordering::Relaxed));
                                let status = toolbar_status(sh.count.load(Ordering::Relaxed), c);
                                let _ = xproto::image_text8(&conn, wid, gc, 24, 30, status.as_bytes());
                                if points.len() >= 2 {
                                    let segs: Vec<Segment> = points
                                        .windows(2)
                                        .map(|pair| Segment {
                                            x1: pair[0].x.round() as i16,
                                            y1: pair[0].y.round() as i16,
                                            x2: pair[1].x.round() as i16,
                                            y2: pair[1].y.round() as i16,
                                        })
                                        .collect();
                                    let _ = xproto::poly_segment(&conn, wid, gc, &segs);
                                }
                                let _ = conn.flush();
                            }
                            Event::ButtonPress(e) if e.detail == 1 => {
                                drawing = true;
                                points.clear();
                                filter.reset();
                                last_sample = Some(Instant::now());
                                let p = filter.filter(
                                    StrokePoint {
                                        x: e.event_x as f64,
                                        y: e.event_y as f64,
                                    },
                                    0.0,
                                );
                                points.push(p);
                            }
                            Event::MotionNotify(e) if drawing => {
                                let now = Instant::now();
                                let dt = last_sample
                                    .replace(now)
                                    .map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f64())
                                    .clamp(1e-3, 0.25);
                                let sp = filter.filter(
                                    StrokePoint {
                                        x: e.event_x as f64,
                                        y: e.event_y as f64,
                                    },
                                    dt,
                                );
                                if let Some(&prev) = points.last() {
                                    if (prev.x - sp.x).hypot(prev.y - sp.y) >= 2.0 {
                                        let seg = [Segment {
                                            x1: prev.x.round() as i16,
                                            y1: prev.y.round() as i16,
                                            x2: sp.x.round() as i16,
                                            y2: sp.y.round() as i16,
                                        }];
                                        let _ = xproto::poly_segment(&conn, wid, gc, &seg);
                                        let _ = conn.flush();
                                        points.push(sp);
                                    }
                                }
                            }
                            Event::ButtonRelease(e) if drawing && e.detail == 1 => {
                                drawing = false;
                                points.push(StrokePoint {
                                    x: e.event_x as f64,
                                    y: e.event_y as f64,
                                });
                                let pts = std::mem::take(&mut points);
                                let _ = xproto::clear_area(&conn, true, wid, 0, 0, w, h);
                                let _ = conn.flush();
                                if pts.len() >= 2 {
                                    let c = color_from_idx(sh.color.load(Ordering::Relaxed));
                                    (sh.on_event)(OverlayEvent::StrokeFinished {
                                        stroke: Stroke {
                                            points: pts,
                                            color: c,
                                            width_pt: DEFAULT_STROKE_WIDTH_PT,
                                            finished_at_ms: now_ms(),
                                        },
                                        screen_bounds: bounds,
                                        exclude_window_id: Some(wid),
                                    });
                                }
                            }
                            Event::KeyPress(e) => {
                                // Standard X11 keycodes on evdev: Escape=9, Return=36, 1..4=10..13, Z=52
                                match e.detail {
                                    9 | 36 => {
                                        (sh.on_event)(OverlayEvent::RequestClose);
                                        break;
                                    }
                                    10..=13 => {
                                        if let Some(c) = color_from_digit(e.detail - 9) {
                                            sh.color.store(color_to_idx(c), Ordering::Relaxed);
                                            sh.dirty.store(true, Ordering::Release);
                                            (sh.on_event)(OverlayEvent::ColorChanged(c));
                                        }
                                    }
                                    52 if u16::from(e.state) & 0x4 != 0 => {
                                        (sh.on_event)(OverlayEvent::RequestUndo);
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        },
                        Ok(None) => std::thread::sleep(Duration::from_millis(12)),
                        Err(_) => break,
                    }
                }

                let _ = xproto::ungrab_keyboard(&conn, x11rb::CURRENT_TIME);
                let _ = xproto::ungrab_pointer(&conn, x11rb::CURRENT_TIME);
                let _ = xproto::destroy_window(&conn, wid);
                let _ = conn.flush();
                sh.window_id.store(0, Ordering::Release);
            });

            if ready_rx.recv().ok() != Some(true) {
                let _ = worker.join();
                return None;
            }
            Some(Self {
                shared,
                worker: Some(worker),
            })
        }

        pub fn set_state(&mut self, color: DrawColor, count: usize) {
            self.shared.color.store(color_to_idx(color), Ordering::Relaxed);
            self.shared.count.store(count, Ordering::Relaxed);
            self.shared.dirty.store(true, Ordering::Release);
        }

        pub fn window_id(&self) -> u32 {
            self.shared.window_id.load(Ordering::Acquire)
        }

        pub fn close(&mut self) {
            self.shared.closed.store(true, Ordering::Release);
            if let Some(h) = self.worker.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for DrawOverlay {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
    use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType,
        NSBezierPath, NSButton, NSColor, NSCursor, NSDragOperation, NSDraggingContext, NSDraggingItem,
        NSDraggingSession, NSDraggingSource, NSEvent, NSEventModifierFlags, NSFont, NSImage,
        NSImageScaling, NSImageView, NSLineCapStyle, NSLineJoinStyle, NSPanel, NSScreen,
        NSScreenSaverWindowLevel, NSTextAlignment, NSTextField, NSView,
        NSWindowCollectionBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{NSArray, NSData, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

    use super::{
        appkit_to_cg_point, appkit_to_cg_rect, map_overlay_shortcut, toolbar_status, DockItem,
        OverlayEvent, OverlayShortcut,
    };
    use crate::draw::{now_ms, DrawColor, OneEuroFilter, Stroke, StrokePoint, DEFAULT_STROKE_WIDTH_PT};
    use crate::screen::ScreenRect;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    fn nscolor_from_draw(c: DrawColor) -> Retained<NSColor> {
        let [r, g, b, _] = c.rgba();
        NSColor::colorWithSRGBRed_green_blue_alpha(
            r as f64 / 255.0,
            g as f64 / 255.0,
            b as f64 / 255.0,
            1.0,
        )
    }

    /// The screen under the mouse pointer. `mainScreen` follows Cadence's own key window,
    /// which a menu-bar app usually lacks, so it picked the wrong display.
    fn pointer_screen(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
        let p = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        let hit = screens.iter().find(|s| {
            let f = s.frame();
            p.x >= f.origin.x && p.x < f.origin.x + f.size.width && p.y >= f.origin.y && p.y < f.origin.y + f.size.height
        });
        hit.or_else(|| NSScreen::mainScreen(mtm))
    }

    fn primary_screen_height(mtm: MainThreadMarker) -> f64 {
        let screens = NSScreen::screens(mtm);
        if screens.count() > 0 {
            screens.objectAtIndex(0).frame().size.height
        } else {
            NSScreen::mainScreen(mtm).map_or(900.0, |s| s.frame().size.height)
        }
    }

    // -------------------------------------------------------------------------
    // DrawOverlay: full-screen transparent annotation panel
    // -------------------------------------------------------------------------

    pub(super) struct DrawViewState {
        points: Vec<NSPoint>,
        cg_points: Vec<StrokePoint>,
        filter: OneEuroFilter,
        last_sample: Option<Instant>,
        color: DrawColor,
        capture_count: usize,
        screen_bounds: ScreenRect,
        primary_h: f64,
        overlay_wid: u32,
        dragging: bool,
    }

    pub(super) struct DrawViewIvars {
        state: RefCell<DrawViewState>,
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = DrawViewIvars]
        pub(super) struct CadenceDrawView;

        impl CadenceDrawView {
            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
                true
            }

            #[unsafe(method(isOpaque))]
            fn is_opaque(&self) -> bool {
                false
            }

            #[unsafe(method(resetCursorRects))]
            fn reset_cursor_rects(&self) {
                let bounds = self.bounds();
                let cursor = NSCursor::crosshairCursor();
                self.addCursorRect_cursor(bounds, &cursor);
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, event: &NSEvent) {
                let win_pt = event.locationInWindow();
                let local = self.convertPoint_fromView(win_pt, None);
                let Some(win) = self.window() else { return };
                let screen_pt = win.convertPointToScreen(win_pt);
                let mut st = self.ivars().state.borrow_mut();
                let (cx, cy) = appkit_to_cg_point(screen_pt.x, screen_pt.y, st.primary_h);
                st.dragging = true;
                st.points.clear();
                st.cg_points.clear();
                st.filter.reset();
                st.last_sample = Some(Instant::now());
                let start = st.filter.filter(StrokePoint { x: cx, y: cy }, 0.0);
                st.points.push(local);
                st.cg_points.push(start);
                drop(st);
                self.setNeedsDisplay(true);
            }

            #[unsafe(method(mouseDragged:))]
            fn mouse_dragged(&self, event: &NSEvent) {
                let win_pt = event.locationInWindow();
                let local = self.convertPoint_fromView(win_pt, None);
                let Some(win) = self.window() else { return };
                let screen_pt = win.convertPointToScreen(win_pt);
                let mut st = self.ivars().state.borrow_mut();
                if !st.dragging {
                    return;
                }
                let (cx, cy) = appkit_to_cg_point(screen_pt.x, screen_pt.y, st.primary_h);
                let now = Instant::now();
                let dt = st
                    .last_sample
                    .replace(now)
                    .map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f64())
                    .clamp(1e-3, 0.25);
                let smoothed = st.filter.filter(StrokePoint { x: cx, y: cy }, dt);
                let smoothed_local = NSPoint::new(
                    local.x + (smoothed.x - cx),
                    local.y - (smoothed.y - cy),
                );
                if let Some(prev) = st.points.last() {
                    let dx = smoothed_local.x - prev.x;
                    let dy = smoothed_local.y - prev.y;
                    if dx * dx + dy * dy < 4.0 {
                        return;
                    }
                }
                st.points.push(smoothed_local);
                st.cg_points.push(smoothed);
                drop(st);
                self.setNeedsDisplay(true);
            }

            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, event: &NSEvent) {
                let win_pt = event.locationInWindow();
                let Some(win) = self.window() else { return };
                let screen_pt = win.convertPointToScreen(win_pt);
                let (stroke, bounds, wid) = {
                    let mut st = self.ivars().state.borrow_mut();
                    if !st.dragging {
                        return;
                    }
                    st.dragging = false;
                    let (cx, cy) = appkit_to_cg_point(screen_pt.x, screen_pt.y, st.primary_h);
                    st.cg_points.push(StrokePoint { x: cx, y: cy });
                    let pts = std::mem::take(&mut st.cg_points);
                    st.points.clear();
                    let stroke = Stroke {
                        points: pts,
                        color: st.color,
                        width_pt: DEFAULT_STROKE_WIDTH_PT,
                        finished_at_ms: now_ms(),
                    };
                    (stroke, st.screen_bounds, st.overlay_wid)
                };
                self.setNeedsDisplay(true);
                (self.ivars().on_event)(OverlayEvent::StrokeFinished {
                    stroke,
                    screen_bounds: bounds,
                    exclude_window_id: (wid != 0).then_some(wid),
                });
            }

            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) {
                let code = event.keyCode();
                let cmd = event.modifierFlags().contains(NSEventModifierFlags::Command);
                let chars = event.charactersIgnoringModifiers().map(|s| s.to_string());
                match map_overlay_shortcut(code, chars.as_deref(), cmd) {
                    Some(OverlayShortcut::Close) => {
                        (self.ivars().on_event)(OverlayEvent::RequestClose);
                    }
                    Some(OverlayShortcut::Undo) => {
                        (self.ivars().on_event)(OverlayEvent::RequestUndo);
                    }
                    Some(OverlayShortcut::Color(c)) => {
                        self.ivars().state.borrow_mut().color = c;
                        self.setNeedsDisplay(true);
                        (self.ivars().on_event)(OverlayEvent::ColorChanged(c));
                    }
                    None => {}
                }
            }

            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: NSRect) {
                let bounds = self.bounds();
                let st = self.ivars().state.borrow();

                // Subtle 2pt warm amber screen-edge frame so active Draw mode is unmistakable.
                let edge_color = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.81, 0.60, 0.48);
                edge_color.setStroke();
                let frame_path = NSBezierPath::bezierPathWithRect(rect(
                    1.5,
                    1.5,
                    (bounds.size.width - 3.0).max(1.0),
                    (bounds.size.height - 3.0).max(1.0),
                ));
                frame_path.setLineWidth(3.0);
                frame_path.stroke();

                if st.points.len() >= 2 {
                    let halo = NSBezierPath::bezierPath();
                    halo.moveToPoint(st.points[0]);
                    for &pt in &st.points[1..] {
                        halo.lineToPoint(pt);
                    }
                    halo.setLineCapStyle(NSLineCapStyle::Round);
                    halo.setLineJoinStyle(NSLineJoinStyle::Round);
                    halo.setLineWidth(DEFAULT_STROKE_WIDTH_PT as f64 + 3.6);
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.06, 0.05, 0.78).setStroke();
                    halo.stroke();

                    let core = NSBezierPath::bezierPath();
                    core.moveToPoint(st.points[0]);
                    for &pt in &st.points[1..] {
                        core.lineToPoint(pt);
                    }
                    core.setLineCapStyle(NSLineCapStyle::Round);
                    core.setLineJoinStyle(NSLineJoinStyle::Round);
                    core.setLineWidth(DEFAULT_STROKE_WIDTH_PT as f64);
                    nscolor_from_draw(st.color).setStroke();
                    core.stroke();
                }
            }
        }
    );

    impl CadenceDrawView {
        fn new(
            mtm: MainThreadMarker,
            frame: NSRect,
            color: DrawColor,
            capture_count: usize,
            screen_bounds: ScreenRect,
            primary_h: f64,
            overlay_wid: u32,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Retained<Self> {
            let ivars = DrawViewIvars {
                state: RefCell::new(DrawViewState {
                    points: Vec::new(),
                    cg_points: Vec::new(),
                    filter: OneEuroFilter::default(),
                    last_sample: None,
                    color,
                    capture_count,
                    screen_bounds,
                    primary_h,
                    overlay_wid,
                    dragging: false,
                }),
                on_event,
            };
            let this = mtm.alloc::<Self>().set_ivars(ivars);
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }
    }

    pub(super) struct OverlayActionIvars {
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        view: Retained<CadenceDrawView>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = OverlayActionIvars]
        pub(super) struct OverlayTarget;

        impl OverlayTarget {
            #[unsafe(method(pickAmber:))]
            fn pick_amber(&self, _: Option<&AnyObject>) { self.set_color(DrawColor::Amber); }
            #[unsafe(method(pickCoral:))]
            fn pick_coral(&self, _: Option<&AnyObject>) { self.set_color(DrawColor::Coral); }
            #[unsafe(method(pickMint:))]
            fn pick_mint(&self, _: Option<&AnyObject>) { self.set_color(DrawColor::Mint); }
            #[unsafe(method(pickSky:))]
            fn pick_sky(&self, _: Option<&AnyObject>) { self.set_color(DrawColor::Sky); }
            #[unsafe(method(undoShot:))]
            fn undo_shot(&self, _: Option<&AnyObject>) {
                (self.ivars().on_event)(OverlayEvent::RequestUndo);
            }
            #[unsafe(method(closeOverlay:))]
            fn close_overlay(&self, _: Option<&AnyObject>) {
                (self.ivars().on_event)(OverlayEvent::RequestClose);
            }
        }
    );

    impl OverlayTarget {
        fn new(
            mtm: MainThreadMarker,
            view: Retained<CadenceDrawView>,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(OverlayActionIvars { on_event, view });
            unsafe { msg_send![super(this), init] }
        }

        fn set_color(&self, c: DrawColor) {
            self.ivars().view.ivars().state.borrow_mut().color = c;
            self.ivars().view.setNeedsDisplay(true);
            (self.ivars().on_event)(OverlayEvent::ColorChanged(c));
        }
    }

    // Non-activating NSPanel never becomes key window, so install NSEvent keyDown monitors
    // (local + global) while the overlay is open and remove them on close.
    mod key_monitor {
        use std::ffi::c_void;
        use std::mem::size_of;
        use std::ptr;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        use objc2::msg_send;
        use objc2::rc::Retained;
        use objc2::runtime::{AnyClass, AnyObject};
        use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};

        use super::{map_overlay_shortcut, OverlayEvent, OverlayShortcut};

        const BLOCK_HAS_COPY_DISPOSE: i32 = 1 << 25;

        extern "C" {
            static _NSConcreteStackBlock: c_void;
            fn _Block_copy(block: *const c_void) -> *mut c_void;
            fn _Block_release(block: *const c_void);
        }

        pub(super) struct MonitorState {
            active: AtomicBool,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        }

        #[repr(C)]
        struct BlockDescriptor {
            reserved: usize,
            size: usize,
            copy_helper: extern "C" fn(*mut MonitorBlock, *const MonitorBlock),
            dispose_helper: extern "C" fn(*mut MonitorBlock),
        }

        #[repr(C)]
        struct MonitorBlock {
            isa: *const c_void,
            flags: i32,
            reserved: i32,
            invoke: *const c_void,
            descriptor: *const BlockDescriptor,
            state: *const MonitorState,
        }

        extern "C" fn copy_helper(dst: *mut MonitorBlock, src: *const MonitorBlock) {
            unsafe {
                let ptr = (*src).state;
                if !ptr.is_null() {
                    Arc::increment_strong_count(ptr);
                    (*dst).state = ptr;
                }
            }
        }

        extern "C" fn dispose_helper(block: *mut MonitorBlock) {
            unsafe {
                let ptr = (*block).state;
                if !ptr.is_null() {
                    drop(Arc::from_raw(ptr));
                    (*block).state = ptr::null();
                }
            }
        }

        static DESCRIPTOR: BlockDescriptor = BlockDescriptor {
            reserved: 0,
            size: size_of::<MonitorBlock>(),
            copy_helper,
            dispose_helper,
        };

        fn dispatch_shortcut(state: &MonitorState, event: &NSEvent) -> bool {
            if !state.active.load(Ordering::Acquire) {
                return false;
            }
            let code = event.keyCode();
            let cmd = event.modifierFlags().contains(NSEventModifierFlags::Command);
            let chars = event.charactersIgnoringModifiers().map(|s| s.to_string());
            match map_overlay_shortcut(code, chars.as_deref(), cmd) {
                Some(OverlayShortcut::Close) => {
                    (state.on_event)(OverlayEvent::RequestClose);
                    true
                }
                Some(OverlayShortcut::Undo) => {
                    (state.on_event)(OverlayEvent::RequestUndo);
                    true
                }
                Some(OverlayShortcut::Color(c)) => {
                    (state.on_event)(OverlayEvent::ColorChanged(c));
                    true
                }
                None => false,
            }
        }

        extern "C" fn local_invoke(block: *mut MonitorBlock, event: *mut NSEvent) -> *mut NSEvent {
            if block.is_null() || event.is_null() {
                return event;
            }
            let handled = unsafe { dispatch_shortcut(&*(*block).state, &*event) };
            if handled { ptr::null_mut() } else { event }
        }

        extern "C" fn global_invoke(block: *mut MonitorBlock, event: *mut NSEvent) {
            if block.is_null() || event.is_null() {
                return;
            }
            unsafe {
                let _ = dispatch_shortcut(&*(*block).state, &*event);
            }
        }

        fn make_block(invoke: *const c_void, state: &Arc<MonitorState>) -> *mut c_void {
            let raw = Arc::into_raw(state.clone());
            let stack = MonitorBlock {
                isa: unsafe { &_NSConcreteStackBlock },
                flags: BLOCK_HAS_COPY_DISPOSE,
                reserved: 0,
                invoke,
                descriptor: &DESCRIPTOR,
                state: raw,
            };
            let copied = unsafe { _Block_copy((&stack as *const MonitorBlock).cast()) };
            unsafe { Arc::decrement_strong_count(raw) };
            copied
        }

        pub(super) struct OverlayKeyMonitors {
            state: Arc<MonitorState>,
            local: Option<Retained<AnyObject>>,
            global: Option<Retained<AnyObject>>,
        }

        impl OverlayKeyMonitors {
            pub(super) fn install(on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>) -> Self {
                let state = Arc::new(MonitorState {
                    active: AtomicBool::new(true),
                    on_event,
                });
                let mask = NSEventMask::KeyDown;
                let cls = AnyClass::get(c"NSEvent").expect("NSEvent class");

                let local_blk = make_block(local_invoke as *const c_void, &state);
                let local: Option<Retained<AnyObject>> = unsafe {
                    let obj: Option<Retained<AnyObject>> = msg_send![
                        cls,
                        addLocalMonitorForEventsMatchingMask: mask,
                        handler: local_blk
                    ];
                    _Block_release(local_blk);
                    obj
                };

                let global_blk = make_block(global_invoke as *const c_void, &state);
                let global: Option<Retained<AnyObject>> = unsafe {
                    let obj: Option<Retained<AnyObject>> = msg_send![
                        cls,
                        addGlobalMonitorForEventsMatchingMask: mask,
                        handler: global_blk
                    ];
                    _Block_release(global_blk);
                    obj
                };

                Self { state, local, global }
            }

            pub(super) fn remove(&mut self) {
                self.state.active.store(false, Ordering::Release);
                if let Some(cls) = AnyClass::get(c"NSEvent") {
                    if let Some(m) = self.local.take() {
                        let _: () = unsafe { msg_send![cls, removeMonitor: &*m] };
                    }
                    if let Some(m) = self.global.take() {
                        let _: () = unsafe { msg_send![cls, removeMonitor: &*m] };
                    }
                }
            }
        }

        impl Drop for OverlayKeyMonitors {
            fn drop(&mut self) {
                self.remove();
            }
        }
    }

    pub struct DrawOverlay {
        panel: Retained<NSPanel>,
        view: Retained<CadenceDrawView>,
        status_label: Retained<NSTextField>,
        _target: Retained<OverlayTarget>,
        key_monitors: key_monitor::OverlayKeyMonitors,
        window_id: u32,
    }

    impl DrawOverlay {
        pub fn open(
            color: DrawColor,
            count: usize,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let screen = pointer_screen(mtm)?;
            let frame = screen.frame();
            let primary_h = primary_screen_height(mtm);
            let bounds = appkit_to_cg_rect(
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
                primary_h,
            );

            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            panel.setLevel(NSScreenSaverWindowLevel - 1);
            // A clear window passes clicks on its transparent pixels to the app below, so strokes never reached us.
            panel.setIgnoresMouseEvents(false);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            panel.setHidesOnDeactivate(false);
            panel.setOpaque(false);
            panel.setHasShadow(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setAppearance(
                NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref(),
            );
            unsafe { panel.setReleasedWhenClosed(false) };

            let wid = panel.windowNumber().max(0) as u32;
            let view = CadenceDrawView::new(
                mtm,
                rect(0.0, 0.0, frame.size.width, frame.size.height),
                color,
                count,
                bounds,
                primary_h,
                wid,
                on_event.clone(),
            );
            panel.setContentView(Some(&view));

            // Compact floating toolbar pill at bottom-center.
            let pill_w = 560.0_f64.min((frame.size.width - 40.0).max(320.0));
            let pill_h = 38.0;
            let pill_x = (frame.size.width - pill_w) / 2.0;
            let pill_y = (screen.visibleFrame().origin.y - frame.origin.y) + 20.0;
            let pill = NSView::initWithFrame(mtm.alloc(), rect(pill_x, pill_y, pill_w, pill_h));
            pill.setWantsLayer(true);
            if let Some(layer) = pill.layer() {
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.09, 0.075, 0.063, 0.94);
                let border = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.81, 0.60, 0.45);
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setCornerRadius(19.0);
                layer.setBorderWidth(1.0);
                layer.setBorderColor(Some(&border.CGColor()));
            }

            let status_label = NSTextField::labelWithString(
                &NSString::from_str(&toolbar_status(count, color)),
                mtm,
            );
            status_label.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                0.96, 0.94, 0.92, 1.0,
            )));
            status_label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            status_label.setAlignment(NSTextAlignment::Left);
            status_label.setFrame(rect(16.0, 10.0, pill_w - 220.0, 18.0));
            pill.addSubview(&status_label);

            let target = OverlayTarget::new(mtm, view.clone(), on_event.clone());
            let swatches = [
                (DrawColor::Amber, sel!(pickAmber:), pill_w - 196.0),
                (DrawColor::Coral, sel!(pickCoral:), pill_w - 172.0),
                (DrawColor::Mint, sel!(pickMint:), pill_w - 148.0),
                (DrawColor::Sky, sel!(pickSky:), pill_w - 124.0),
            ];
            for (c, action, sx) in swatches {
                let btn = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str(""),
                        Some(target.as_ref()),
                        Some(action),
                        mtm,
                    )
                };
                btn.setBordered(false);
                btn.setRefusesFirstResponder(true);
                btn.setWantsLayer(true);
                btn.setFrame(rect(sx, 11.0, 16.0, 16.0));
                if let Some(layer) = btn.layer() {
                    layer.setBackgroundColor(Some(&nscolor_from_draw(c).CGColor()));
                    layer.setCornerRadius(8.0);
                }
                pill.addSubview(&btn);
            }

            let undo_btn = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Undo"),
                    Some(target.as_ref()),
                    Some(sel!(undoShot:)),
                    mtm,
                )
            };
            undo_btn.setRefusesFirstResponder(true);
            undo_btn.setFrame(rect(pill_w - 100.0, 6.0, 46.0, 26.0));
            pill.addSubview(&undo_btn);

            let done_btn = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Done"),
                    Some(target.as_ref()),
                    Some(sel!(closeOverlay:)),
                    mtm,
                )
            };
            done_btn.setRefusesFirstResponder(true);
            done_btn.setFrame(rect(pill_w - 52.0, 6.0, 44.0, 26.0));
            pill.addSubview(&done_btn);

            view.addSubview(&pill);
            panel.orderFrontRegardless();
            panel.invalidateCursorRectsForView(&view);
            let key_monitors = key_monitor::OverlayKeyMonitors::install(on_event);

            Some(Self {
                panel,
                view,
                status_label,
                _target: target,
                key_monitors,
                window_id: wid,
            })
        }

        pub fn set_state(&mut self, color: DrawColor, count: usize) {
            {
                let mut st = self.view.ivars().state.borrow_mut();
                st.color = color;
                st.capture_count = count;
            }
            self.status_label
                .setStringValue(&NSString::from_str(&toolbar_status(count, color)));
            self.view.setNeedsDisplay(true);
        }

        pub fn window_id(&self) -> u32 {
            self.window_id
        }

        pub fn close(&mut self) {
            self.key_monitors.remove();
            self.panel.orderOut(None);
        }
    }

    impl Drop for DrawOverlay {
        fn drop(&mut self) {
            self.close();
        }
    }

    // -------------------------------------------------------------------------
    // DrawDock: native draggable thumbnail dock (bottom-left above Dock)
    // -------------------------------------------------------------------------

    pub(super) struct ThumbViewIvars {
        id: String,
        png: Vec<u8>,
        temp_path: Option<PathBuf>,
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        down_pt: RefCell<Option<NSPoint>>,
        did_drag: RefCell<bool>,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = ThumbViewIvars]
        pub(super) struct CadenceThumbView;

        unsafe impl NSObjectProtocol for CadenceThumbView {}

        unsafe impl NSDraggingSource for CadenceThumbView {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn dragging_session_mask(
                &self,
                _session: &NSDraggingSession,
                _context: NSDraggingContext,
            ) -> NSDragOperation {
                NSDragOperation::Copy
            }
        }

        impl CadenceThumbView {
            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
                true
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, event: &NSEvent) {
                *self.ivars().down_pt.borrow_mut() = Some(event.locationInWindow());
                *self.ivars().did_drag.borrow_mut() = false;
            }

            #[unsafe(method(mouseDragged:))]
            fn mouse_dragged(&self, event: &NSEvent) {
                if *self.ivars().did_drag.borrow() {
                    return;
                }
                let Some(start) = *self.ivars().down_pt.borrow() else {
                    return;
                };
                let cur = event.locationInWindow();
                let dx = cur.x - start.x;
                let dy = cur.y - start.y;
                if dx * dx + dy * dy < 16.0 {
                    return;
                }
                *self.ivars().did_drag.borrow_mut() = true;
                let bounds = self.bounds();
                let data = NSData::with_bytes(&self.ivars().png);
                let img = NSImage::initWithData(NSImage::alloc(), &data);
                let item = if let Some(path) = &self.ivars().temp_path {
                    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                    let writer = ProtocolObject::from_ref(&*url);
                    NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer)
                } else if let Some(ref im) = img {
                    let writer = ProtocolObject::from_ref(&**im);
                    NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer)
                } else {
                    return;
                };
                if let Some(ref im) = img {
                    unsafe {
                        item.setDraggingFrame_contents(bounds, Some((&**im as *const NSImage as *const AnyObject).as_ref().unwrap()));
                    }
                } else {
                    item.setDraggingFrame(bounds);
                }
                let arr = NSArray::from_slice(&[&*item]);
                let source = ProtocolObject::from_ref(self);
                let _session = self.beginDraggingSessionWithItems_event_source(&arr, event, source);
            }

            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, _event: &NSEvent) {
                let dragged = *self.ivars().did_drag.borrow();
                *self.ivars().down_pt.borrow_mut() = None;
                *self.ivars().did_drag.borrow_mut() = false;
                if !dragged {
                    (self.ivars().on_event)(OverlayEvent::DockCopy(self.ivars().id.clone()));
                }
            }
        }
    );

    impl CadenceThumbView {
        fn new(
            mtm: MainThreadMarker,
            frame: NSRect,
            item: &DockItem,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Retained<Self> {
            let ivars = ThumbViewIvars {
                id: item.id.clone(),
                png: item.png.clone(),
                temp_path: item.temp_path.clone(),
                on_event,
                down_pt: RefCell::new(None),
                did_drag: RefCell::new(false),
            };
            let this = mtm.alloc::<Self>().set_ivars(ivars);
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setWantsLayer(true);
            if let Some(layer) = view.layer() {
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.06, 0.05, 1.0);
                let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.94, 0.92, 0.20);
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setCornerRadius(10.0);
                layer.setMasksToBounds(true);
                layer.setBorderWidth(1.0);
                layer.setBorderColor(Some(&border.CGColor()));
            }
            let data = NSData::with_bytes(&item.png);
            if let Some(ns_img) = NSImage::initWithData(NSImage::alloc(), &data) {
                let iv = NSImageView::imageViewWithImage(&ns_img, mtm);
                iv.setFrame(rect(2.0, 2.0, frame.size.width - 4.0, frame.size.height - 4.0));
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                view.addSubview(&iv);
            }
            view
        }
    }

    pub(super) struct DockActionIvars {
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        remove_ids: RefCell<Vec<String>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = DockActionIvars]
        pub(super) struct DockTarget;

        impl DockTarget {
            #[unsafe(method(copyAll:))]
            fn copy_all(&self, _: Option<&AnyObject>) {
                (self.ivars().on_event)(OverlayEvent::DockCopyAll);
            }
            #[unsafe(method(doneDock:))]
            fn done_dock(&self, _: Option<&AnyObject>) {
                (self.ivars().on_event)(OverlayEvent::DockDone);
            }
            #[unsafe(method(removeTile:))]
            fn remove_tile(&self, sender: Option<&NSButton>) {
                if let Some(btn) = sender {
                    let tag = btn.tag();
                    if tag >= 0 {
                        if let Some(id) = self.ivars().remove_ids.borrow().get(tag as usize) {
                            (self.ivars().on_event)(OverlayEvent::DockRemove(id.clone()));
                        }
                    }
                }
            }
        }
    );

    impl DockTarget {
        fn new(
            mtm: MainThreadMarker,
            on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
        ) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(DockActionIvars {
                on_event,
                remove_ids: RefCell::new(Vec::new()),
            });
            unsafe { msg_send![super(this), init] }
        }
    }

    pub struct DrawDock {
        mtm: MainThreadMarker,
        panel: Retained<NSPanel>,
        content: Retained<NSView>,
        target: Retained<DockTarget>,
        on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
    }

    impl DrawDock {
        pub fn new(on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                rect(20.0, 90.0, 200.0, 120.0),
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            // Above the Draw overlay (which takes every click while open), so Copy all and Done stay usable.
            panel.setLevel(NSScreenSaverWindowLevel);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            panel.setHidesOnDeactivate(false);
            panel.setOpaque(false);
            panel.setHasShadow(true);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setAppearance(
                NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref(),
            );
            unsafe { panel.setReleasedWhenClosed(false) };

            let content = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 200.0, 120.0));
            content.setWantsLayer(true);
            if let Some(layer) = content.layer() {
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.09, 0.075, 0.063, 0.96);
                let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.94, 0.92, 0.22);
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setCornerRadius(16.0);
                layer.setBorderWidth(1.0);
                layer.setBorderColor(Some(&border.CGColor()));
            }
            panel.setContentView(Some(&content));
            let target = DockTarget::new(mtm, on_event.clone());
            Some(Self {
                mtm,
                panel,
                content,
                target,
                on_event,
            })
        }

        pub fn update(&mut self, items: &[DockItem], copied_id: Option<&str>) {
            if items.is_empty() {
                self.hide();
                return;
            }
            let Some(screen) = pointer_screen(self.mtm) else {
                return;
            };
            let vis = screen.visibleFrame();
            let subviews = self.content.subviews();
            for v in subviews.iter() {
                v.removeFromSuperview();
            }

            let tile_w = 104.0;
            let tile_h = 72.0;
            let gap = 8.0;
            let pad = 12.0;
            let header_h = 28.0;
            let cols = items.len().min(4) as f64;
            let rows = ((items.len() + 3) / 4) as f64;
            let w = (pad * 2.0 + cols * tile_w + (cols - 1.0).max(0.0) * gap).max(300.0); // room for the title beside Copy all and Done
            let h = pad * 2.0 + header_h + rows * tile_h + (rows - 1.0).max(0.0) * gap;

            self.panel.setFrame_display(
                rect(vis.origin.x + 18.0, vis.origin.y + 18.0, w, h),
                true,
            );
            self.content.setFrame(rect(0.0, 0.0, w, h));

            let title = if let Some(cid) = copied_id {
                let _ = cid;
                "Copied · drag or paste".to_string()
            } else {
                format!(
                    "{} {} · drag or click",
                    items.len(),
                    if items.len() == 1 { "shot" } else { "shots" }
                )
            };
            let lbl = NSTextField::labelWithString(&NSString::from_str(&title), self.mtm);
            lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                0.96, 0.94, 0.92, 1.0,
            )));
            lbl.setFont(Some(&NSFont::systemFontOfSize(11.5)));
            lbl.setFrame(rect(pad, h - pad - 20.0, w - 2.0 * pad - 124.0, 18.0));
            self.content.addSubview(&lbl);

            let copy_btn = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Copy all"),
                    Some(self.target.as_ref()),
                    Some(sel!(copyAll:)),
                    self.mtm,
                )
            };
            copy_btn.setRefusesFirstResponder(true);
            copy_btn.setFrame(rect(w - pad - 120.0, h - pad - 24.0, 70.0, 22.0));
            self.content.addSubview(&copy_btn);

            let done_btn = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Done"),
                    Some(self.target.as_ref()),
                    Some(sel!(doneDock:)),
                    self.mtm,
                )
            };
            done_btn.setRefusesFirstResponder(true);
            done_btn.setFrame(rect(w - pad - 46.0, h - pad - 24.0, 46.0, 22.0));
            self.content.addSubview(&done_btn);

            let mut ids = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let col = (idx % 4) as f64;
                let row = (idx / 4) as f64;
                let tx = pad + col * (tile_w + gap);
                let ty = h - pad - header_h - (row + 1.0) * tile_h - row * gap;
                let thumb = CadenceThumbView::new(
                    self.mtm,
                    rect(tx, ty, tile_w, tile_h),
                    item,
                    self.on_event.clone(),
                );
                self.content.addSubview(&thumb);

                let rm = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str("×"),
                        Some(self.target.as_ref()),
                        Some(sel!(removeTile:)),
                        self.mtm,
                    )
                };
                rm.setRefusesFirstResponder(true);
                rm.setTag(idx as isize);
                rm.setFrame(rect(tx + tile_w - 20.0, ty + tile_h - 20.0, 18.0, 18.0));
                self.content.addSubview(&rm);
                ids.push(item.id.clone());
            }
            *self.target.ivars().remove_ids.borrow_mut() = ids;
            self.panel.orderFrontRegardless();
        }

        pub fn hide(&mut self) {
            self.panel.orderOut(None);
        }
    }

    impl Drop for DrawDock {
        fn drop(&mut self) {
            self.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_coordinates_convert_to_coregraphics_top_left() {
        assert_eq!(appkit_to_cg_point(100.0, 800.0, 900.0), (100.0, 100.0));
        let r = appkit_to_cg_rect(0.0, 0.0, 1440.0, 900.0, 900.0);
        assert_eq!(r, ScreenRect::new(0.0, 0.0, 1440.0, 900.0));
        let bottom_band = appkit_to_cg_rect(50.0, 100.0, 200.0, 150.0, 900.0);
        assert_eq!(bottom_band, ScreenRect::new(50.0, 650.0, 200.0, 150.0));
    }

    #[test]
    fn toolbar_status_formats_singular_and_plural() {
        assert!(toolbar_status(1, DrawColor::Amber).contains("1 shot · Amber"));
        assert!(toolbar_status(3, DrawColor::Mint).contains("3 shots · Mint"));
    }

    #[test]
    fn color_digit_mapping_handles_valid_and_out_of_range() {
        assert_eq!(color_from_digit(1), Some(DrawColor::Amber));
        assert_eq!(color_from_digit(2), Some(DrawColor::Coral));
        assert_eq!(color_from_digit(3), Some(DrawColor::Mint));
        assert_eq!(color_from_digit(4), Some(DrawColor::Sky));
        assert_eq!(color_from_digit(0), None);
        assert_eq!(color_from_digit(5), None);
    }

    #[test]
    fn overlay_shortcut_mapping_handles_undo_colors_return_and_esc() {
        assert_eq!(map_overlay_shortcut(53, None, false), Some(OverlayShortcut::Close));
        assert_eq!(map_overlay_shortcut(36, Some("\r"), false), Some(OverlayShortcut::Close));
        assert_eq!(map_overlay_shortcut(76, Some("\r"), false), Some(OverlayShortcut::Close));
        assert_eq!(map_overlay_shortcut(6, Some("z"), true), Some(OverlayShortcut::Undo));
        assert_eq!(map_overlay_shortcut(6, Some("Z"), true), Some(OverlayShortcut::Undo));
        assert_eq!(map_overlay_shortcut(6, Some("z"), false), None);
        assert_eq!(map_overlay_shortcut(18, Some("1"), false), Some(OverlayShortcut::Color(DrawColor::Amber)));
        assert_eq!(map_overlay_shortcut(19, Some("2"), false), Some(OverlayShortcut::Color(DrawColor::Coral)));
        assert_eq!(map_overlay_shortcut(20, Some("3"), false), Some(OverlayShortcut::Color(DrawColor::Mint)));
        assert_eq!(map_overlay_shortcut(21, Some("4"), false), Some(OverlayShortcut::Color(DrawColor::Sky)));
        assert_eq!(map_overlay_shortcut(18, Some("1"), true), None);
        assert_eq!(map_overlay_shortcut(0, Some("a"), false), None);
    }
}
