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

#[cfg(not(target_os = "macos"))]
use std::sync::Arc;

#[cfg(not(target_os = "macos"))]
pub struct DrawOverlay;

#[cfg(not(target_os = "macos"))]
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

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::Arc;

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

    use super::{appkit_to_cg_point, appkit_to_cg_rect, toolbar_status, DockItem, OverlayEvent};
    use crate::draw::{now_ms, DrawColor, Stroke, StrokePoint, DEFAULT_STROKE_WIDTH_PT};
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
                st.points.push(local);
                st.cg_points.push(StrokePoint { x: cx, y: cy });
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
                if let Some(prev) = st.points.last() {
                    let dx = local.x - prev.x;
                    let dy = local.y - prev.y;
                    if dx * dx + dy * dy < 4.0 {
                        return;
                    }
                }
                let (cx, cy) = appkit_to_cg_point(screen_pt.x, screen_pt.y, st.primary_h);
                st.points.push(local);
                st.cg_points.push(StrokePoint { x: cx, y: cy });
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
                if code == 53 || code == 36 {
                    // Esc or Return
                    (self.ivars().on_event)(OverlayEvent::RequestClose);
                    return;
                }
                let flags = event.modifierFlags();
                if let Some(chars) = event.charactersIgnoringModifiers() {
                    let s = chars.to_string();
                    if flags.contains(NSEventModifierFlags::Command) && s.eq_ignore_ascii_case("z") {
                        (self.ivars().on_event)(OverlayEvent::RequestUndo);
                        return;
                    }
                    let next_color = match s.as_str() {
                        "1" => Some(DrawColor::Amber),
                        "2" => Some(DrawColor::Coral),
                        "3" => Some(DrawColor::Mint),
                        "4" => Some(DrawColor::Sky),
                        _ => None,
                    };
                    if let Some(c) = next_color {
                        self.ivars().state.borrow_mut().color = c;
                        self.setNeedsDisplay(true);
                        (self.ivars().on_event)(OverlayEvent::ColorChanged(c));
                    }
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

    pub struct DrawOverlay {
        panel: Retained<NSPanel>,
        view: Retained<CadenceDrawView>,
        status_label: Retained<NSTextField>,
        _target: Retained<OverlayTarget>,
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

            let target = OverlayTarget::new(mtm, view.clone(), on_event);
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

            Some(Self {
                panel,
                view,
                status_label,
                _target: target,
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
}
