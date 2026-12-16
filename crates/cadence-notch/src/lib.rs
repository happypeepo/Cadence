//! Recording indicator around the MacBook camera notch, modelled on Megaphone's overlay (MIT).
//!
//! A borderless, non-activating panel at screen-saver level, as tall as the menu bar so nothing hangs below it.
//! On a notched screen it spans the notch plus a wing on each side: glowing gold mic-level bars on the left, a red dot
//! (recording) or a spinner (transcribing) on the right, black in the middle so the cutout hides the seam.
//! Without a notch the same content is a small pill centred at the top. Errors drop down as a wider pill.
//!
//! Main thread only. Off macOS every call is a no-op (desktop renders a cpui floating pill instead).
//! When constructed via `new_with_stop(Some(..))`, clicking the right wing during `Phase::Recording` invokes the callback.

use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Recording,
    Transcribing,
    /// Shown until `hide`; the caller decides how long.
    Message(String),
}

#[cfg(target_os = "macos")]
pub use mac::Notch;

#[cfg(not(target_os = "macos"))]
pub struct Notch;
#[cfg(not(target_os = "macos"))]
impl Notch {
    pub fn new_with_stop(_on_stop: Option<Arc<dyn Fn() + Send + Sync>>) -> Option<Self> {
        Some(Notch)
    }
    pub fn show(&mut self, _phase: Phase) {}
    pub fn set_level(&mut self, _level: f32) {}
    pub fn hide(&mut self) {}
}

/// Bar heights for a mic level in 0..=1: a fixed hump scaled by the level, never below `min`.
pub fn bar_heights(level: f32, max: f64, min: f64) -> [f64; 5] {
    const SHAPE: [f64; 5] = [0.45, 0.75, 1.0, 0.75, 0.45];
    SHAPE.map(|s| (s * max * level.clamp(0.0, 1.0) as f64).max(min))
}

/// Mic level for the bars from RMS amplitude: -50 dBFS..-10 dBFS mapped to 0..1.
pub fn level_from_rms(rms: f32) -> f32 {
    ((20.0 * rms.max(1e-6).log10() + 50.0) / 40.0).clamp(0.0, 1.0)
}

fn stop_active(phase: &Phase, has_stop: bool) -> bool {
    *phase == Phase::Recording && has_stop
}

fn band_mid_y(band_y: f64, menu_h: f64) -> f64 {
    band_y + menu_h / 2.0
}

fn bar_frame_y(mid_y: f64, height: f64) -> f64 {
    mid_y - height / 2.0
}

fn next_level(prev: f32, input: f32) -> f32 {
    let next = input.max(prev * 0.7);
    if next < 1e-3 { 0.0 } else { next }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{band_mid_y, bar_frame_y, bar_heights, next_level, stop_active, Arc, Phase};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker};
    use objc2_app_kit::{
        NSAccessibility, NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType,
        NSButton, NSColor, NSControlSize, NSFont, NSPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSScreen,
        NSScreenSaverWindowLevel, NSShadow, NSTextAlignment, NSTextField, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use objc2_quartz_core::CACornerMask;

    const WING: f64 = 36.0;
    /// Gap between the wings on a screen without a notch.
    const GAP: f64 = 40.0;
    const MESSAGE_W: f64 = 300.0;
    const MESSAGE_H: f64 = 26.0;

    pub(super) struct StopTargetIvars {
        on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
    }

    define_class!(
        // SAFETY: `NSObject` has no subclassing requirements and `CadenceNotchTarget` does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[ivars = StopTargetIvars]
        pub(super) struct CadenceNotchTarget;

        impl CadenceNotchTarget {
            #[unsafe(method(stopClicked:))]
            fn stop_clicked(&self, _sender: Option<&AnyObject>) {
                if let Some(cb) = &self.ivars().on_stop {
                    cb();
                }
            }
        }
    );

    impl CadenceNotchTarget {
        pub(super) fn new(on_stop: Option<Arc<dyn Fn() + Send + Sync>>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(StopTargetIvars { on_stop });
            unsafe { msg_send![super(this), init] }
        }
    }

    pub struct Notch {
        mtm: MainThreadMarker,
        panel: Retained<NSPanel>,
        content: Retained<NSView>,
        bars: Vec<Retained<NSView>>,
        dot: Retained<NSView>,
        stop_square: Retained<NSView>,
        stop_button: Retained<NSButton>,
        spinner: Retained<NSProgressIndicator>,
        label: Retained<NSTextField>,
        on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
        _stop_target: Retained<CadenceNotchTarget>,
        /// Shown level: rises at once, falls smoothly.
        level: f32,
        bar_h: f64,
        bars_x: f64,
        band_mid_y: f64,
        last_bar_heights: Option<[f64; 5]>,
        phase: Option<Phase>,
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    fn layer_view(mtm: MainThreadMarker, color: &NSColor, radius: f64) -> Retained<NSView> {
        let v = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 1.0, 1.0));
        v.setWantsLayer(true);
        let layer = v.layer().expect("layer-backed view");
        layer.setBackgroundColor(Some(&color.CGColor()));
        layer.setCornerRadius(radius);
        v
    }

    impl Notch {
        /// Creates the notch overlay (`None` off the main thread), with an optional callback invoked
        /// when the right wing is clicked while recording.
        pub fn new_with_stop(on_stop: Option<Arc<dyn Fn() + Send + Sync>>) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                rect(0.0, 0.0, 100.0, 30.0),
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            panel.setLevel(NSScreenSaverWindowLevel);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            panel.setIgnoresMouseEvents(true);
            panel.setHidesOnDeactivate(false);
            panel.setOpaque(false);
            panel.setHasShadow(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            // Dark controls (spinner) on the black shape whatever the system theme.
            panel.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
            unsafe { panel.setReleasedWhenClosed(false) };

            let content = layer_view(mtm, &NSColor::blackColor(), 10.0);
            let layer = content.layer().unwrap();
            // Round only the bottom corners: the top sits flush with the screen edge.
            layer.setMaskedCorners(CACornerMask::LayerMinXMinYCorner | CACornerMask::LayerMaxXMinYCorner);
            panel.setContentView(Some(&content));

            let white = NSColor::whiteColor();
            let gold = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.75, 0.36, 1.0);
            // A still halo that follows each bar. Set on the view: AppKit clears a shadow set on its layer.
            let glow = NSShadow::new();
            glow.setShadowColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.55, 0.16, 1.0)));
            glow.setShadowBlurRadius(4.0);
            let bars: Vec<_> = (0..5).map(|_| layer_view(mtm, &gold, 1.5)).collect();
            for bar in &bars {
                bar.setShadow(Some(&glow));
            }
            let dot = layer_view(mtm, &NSColor::systemRedColor(), 4.0);
            let stop_square = layer_view(mtm, &white, 1.0);
            stop_square.setHidden(true);
            let stop_target = CadenceNotchTarget::new(on_stop.clone());
            let stop_title = NSString::from_str("Stop dictation");
            let stop_button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &stop_title,
                    Some(stop_target.as_ref()),
                    Some(sel!(stopClicked:)),
                    mtm,
                )
            };
            stop_button.setTransparent(true);
            stop_button.setBordered(false);
            stop_button.setRefusesFirstResponder(true);
            stop_button.setAccessibilityLabel(Some(&stop_title));
            stop_button.setHidden(true);
            let spinner = NSProgressIndicator::new(mtm);
            spinner.setStyle(NSProgressIndicatorStyle::Spinning);
            spinner.setControlSize(NSControlSize::Small);
            let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
            label.setTextColor(Some(&white));
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            label.setAlignment(NSTextAlignment::Center);
            for v in bars.iter().chain([&dot, &stop_square]) {
                content.addSubview(v);
            }
            content.addSubview(&spinner);
            content.addSubview(&label);
            content.addSubview(&stop_button);
            Some(Notch {
                mtm,
                panel,
                content,
                bars,
                dot,
                stop_square,
                stop_button,
                spinner,
                label,
                on_stop,
                _stop_target: stop_target,
                level: 0.0,
                bar_h: 12.0,
                bars_x: 0.0,
                band_mid_y: 15.0,
                last_bar_heights: None,
                phase: None,
            })
        }

        pub fn show(&mut self, phase: Phase) {
            let Some(screen) = NSScreen::mainScreen(self.mtm) else { return };
            let f = screen.frame();
            let menu_h = (f.origin.y + f.size.height) - (screen.visibleFrame().origin.y + screen.visibleFrame().size.height);
            let menu_h = if menu_h > 0.0 { menu_h } else { 24.0 }; // menu bar hidden (full screen): still show
            let notched = screen.safeAreaInsets().top > 0.0;
            let (left_x, mid) = if notched {
                let (l, r) = (screen.auxiliaryTopLeftArea(), screen.auxiliaryTopRightArea());
                (l.origin.x + l.size.width, r.origin.x - (l.origin.x + l.size.width))
            } else {
                (f.origin.x + (f.size.width - GAP) / 2.0, GAP)
            };
            let top = f.origin.y + f.size.height;
            let is_message = matches!(phase, Phase::Message(_));
            let (x, w, h) = if is_message {
                let w = MESSAGE_W.max(mid + 2.0 * WING);
                // Below the notch on a notched screen, inside the menu-bar height otherwise.
                (left_x + mid / 2.0 - w / 2.0, w, if notched { menu_h + MESSAGE_H } else { menu_h.max(MESSAGE_H) })
            } else {
                (left_x - WING, mid + 2.0 * WING, menu_h)
            };
            self.panel.setFrame_display(rect(x, top - h, w, h), true);
            self.content.setFrame(rect(0.0, 0.0, w, h));

            // Coordinates inside the panel: origin bottom left; the menu-bar band is the top `menu_h`.
            let band_y = h - menu_h;
            self.bar_h = (menu_h - 10.0).max(6.0);
            let bars_w = 5.0 * 3.0 + 4.0 * 2.0;
            self.bars_x = (WING - bars_w) / 2.0 + 2.0;
            self.band_mid_y = band_mid_y(band_y, menu_h);
            self.last_bar_heights = None;
            for b in &self.bars {
                b.setHidden(is_message);
            }
            let recording_stop = stop_active(&phase, self.on_stop.is_some());
            let dot_size = if recording_stop { 14.0 } else { 8.0 };
            if let Some(layer) = self.dot.layer() {
                layer.setCornerRadius(dot_size / 2.0);
            }
            self.dot.setFrame(rect(
                w - WING / 2.0 - dot_size / 2.0,
                band_y + menu_h / 2.0 - dot_size / 2.0,
                dot_size,
                dot_size,
            ));
            self.dot.setHidden(phase != Phase::Recording);
            self.stop_square.setFrame(rect(w - WING / 2.0 - 3.0, band_y + menu_h / 2.0 - 3.0, 6.0, 6.0));
            self.stop_square.setHidden(!recording_stop);
            self.stop_button.setFrame(rect(w - WING, band_y, WING, menu_h));
            self.stop_button.setHidden(!recording_stop);
            self.panel.setIgnoresMouseEvents(!(phase == Phase::Recording && self.on_stop.is_some()));
            self.spinner.setFrame(rect(w - WING / 2.0 - 8.0, band_y + menu_h / 2.0 - 8.0, 16.0, 16.0));
            self.spinner.setHidden(phase != Phase::Transcribing);
            unsafe {
                if phase == Phase::Transcribing {
                    self.spinner.startAnimation(None)
                } else {
                    self.spinner.stopAnimation(None)
                }
            }
            self.label.setHidden(!is_message);
            if let Phase::Message(text) = &phase {
                self.label.setStringValue(&NSString::from_str(text));
                let label_y = if notched { 5.0 } else { (h - 16.0) / 2.0 };
                self.label.setFrame(rect(12.0, label_y, w - 24.0, 16.0));
            }
            if phase != Phase::Recording {
                self.level = 0.0;
            }
            self.phase = Some(phase);
            self.layout_bars();
            self.panel.orderFrontRegardless();
        }

        /// Mic level in 0..=1 (see `level_from_rms`); call ~20 times a second while recording.
        pub fn set_level(&mut self, level: f32) {
            if self.phase != Some(Phase::Recording) {
                return;
            }
            self.level = next_level(self.level, level);
            self.layout_bars();
        }

        fn layout_bars(&mut self) {
            let heights = bar_heights(self.level, self.bar_h, 3.0);
            let prev = self.last_bar_heights;
            for (i, (b, bh)) in self.bars.iter().zip(heights).enumerate() {
                if prev.is_some_and(|p| p[i] == bh) {
                    continue;
                }
                b.setFrame(rect(self.bars_x + i as f64 * 5.0, bar_frame_y(self.band_mid_y, bh), 3.0, bh));
            }
            self.last_bar_heights = Some(heights);
        }

        pub fn hide(&mut self) {
            self.panel.setIgnoresMouseEvents(true);
            self.stop_button.setHidden(true);
            self.stop_square.setHidden(true);
            self.panel.orderOut(None);
            unsafe { self.spinner.stopAnimation(None) };
            self.phase = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_follow_level_with_a_floor() {
        assert_eq!(bar_heights(0.0, 14.0, 3.0), [3.0; 5]);
        let full = bar_heights(1.0, 14.0, 3.0);
        assert_eq!(full[2], 14.0);
        assert!(full[0] < full[1] && full[1] < full[2]);
        assert_eq!(bar_heights(7.0, 14.0, 3.0), full); // clamped
    }

    #[test]
    fn level_maps_dbfs_range() {
        assert_eq!(level_from_rms(0.0), 0.0);
        assert!((level_from_rms(0.1) - 0.75).abs() < 1e-5); // -20 dBFS
        assert_eq!(level_from_rms(1.0), 1.0);
    }

    #[test]
    fn stop_active_only_while_recording_with_callback() {
        assert!(stop_active(&Phase::Recording, true));
        assert!(!stop_active(&Phase::Recording, false));
        assert!(!stop_active(&Phase::Transcribing, true));
        assert!(!stop_active(&Phase::Message("err".into()), true));
    }

    #[test]
    fn bar_frame_centers_on_band_mid_y() {
        let mid_y = band_mid_y(26.0, 32.0);
        assert_eq!(mid_y, 42.0);
        for h in [3.0, 8.5, 14.0] {
            let y = bar_frame_y(mid_y, h);
            assert_eq!(y + h / 2.0, mid_y);
        }
    }

    #[test]
    fn level_decay_snaps_to_zero() {
        assert_eq!(next_level(0.001, 0.0), 0.0);
        assert_eq!(next_level(0.0, 0.0), 0.0);
        assert_eq!(next_level(0.5, 0.0), 0.35);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_target_invokes_callback_on_click() {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let target = mac::CadenceNotchTarget::new(Some(Arc::new(move || {
            calls_clone.fetch_add(1, Ordering::SeqCst);
        })));
        let _: () = unsafe { msg_send![&*target, stopClicked: None::<&AnyObject>] };
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let noop = mac::CadenceNotchTarget::new(None);
        let _: () = unsafe { msg_send![&*noop, stopClicked: None::<&AnyObject>] };
    }
}
