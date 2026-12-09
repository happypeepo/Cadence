//! Recording indicator around the MacBook camera notch, modelled on Megaphone's overlay (MIT).
//!
//! A borderless, non-activating panel at screen-saver level, as tall as the menu bar so nothing hangs below it.
//! On a notched screen it spans the notch plus a wing on each side: mic-level bars on the left, a red dot
//! (recording) or a spinner (transcribing) on the right, black in the middle so the cutout hides the seam.
//! Without a notch the same content is a small pill centred at the top. Errors drop down as a wider pill.
//!
//! Main thread only. Off macOS every call is a no-op (plan: a floating pill there, not built yet).
//!
//! shortcut: no stop button (needs an Objective-C target class); the panel ignores the mouse. Add it with
//! `define_class!` when toggle mode needs a way to stop without the hotkey.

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
    pub fn new() -> Option<Self> {
        Some(Notch)
    }
    pub fn show(&mut self, _phase: Phase) {}
    pub fn set_level(&mut self, _level: f32) {}
    pub fn hide(&mut self) {}
    pub fn phase(&self) -> Option<&Phase> {
        None
    }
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

#[cfg(target_os = "macos")]
mod mac {
    use super::{bar_heights, Phase};
    use objc2::rc::Retained;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType, NSColor, NSControlSize,
        NSFont, NSPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSScreenSaverWindowLevel,
        NSTextAlignment, NSTextField, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use objc2_quartz_core::CACornerMask;

    const WING: f64 = 36.0;
    /// Gap between the wings on a screen without a notch.
    const GAP: f64 = 40.0;
    const MESSAGE_W: f64 = 300.0;
    const MESSAGE_H: f64 = 26.0;

    pub struct Notch {
        mtm: MainThreadMarker,
        panel: Retained<NSPanel>,
        content: Retained<NSView>,
        bars: Vec<Retained<NSView>>,
        dot: Retained<NSView>,
        spinner: Retained<NSProgressIndicator>,
        label: Retained<NSTextField>,
        /// Shown level: rises at once, falls smoothly.
        level: f32,
        bar_h: f64,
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
        /// None off the main thread.
        pub fn new() -> Option<Self> {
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
            let bars: Vec<_> = (0..5).map(|_| layer_view(mtm, &white, 1.5)).collect();
            let dot = layer_view(mtm, &NSColor::systemRedColor(), 4.0);
            let spinner = NSProgressIndicator::new(mtm);
            spinner.setStyle(NSProgressIndicatorStyle::Spinning);
            spinner.setControlSize(NSControlSize::Small);
            let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
            label.setTextColor(Some(&white));
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            label.setAlignment(NSTextAlignment::Center);
            for v in bars.iter().chain([&dot]) {
                content.addSubview(v);
            }
            content.addSubview(&spinner);
            content.addSubview(&label);
            Some(Notch { mtm, panel, content, bars, dot, spinner, label, level: 0.0, bar_h: 12.0, phase: None })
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
            let bars_x = (WING - bars_w) / 2.0 + 2.0;
            for (i, b) in self.bars.iter().enumerate() {
                b.setFrame(rect(bars_x + i as f64 * 5.0, band_y + menu_h / 2.0, 3.0, 3.0));
                b.setHidden(is_message);
            }
            self.dot.setFrame(rect(w - WING / 2.0 - 4.0, band_y + menu_h / 2.0 - 4.0, 8.0, 8.0));
            self.dot.setHidden(phase != Phase::Recording);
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
            self.level = level.max(self.level * 0.7);
            self.layout_bars();
        }

        fn layout_bars(&self) {
            for (b, bh) in self.bars.iter().zip(bar_heights(self.level, self.bar_h, 3.0)) {
                let f = b.frame();
                let mid_y = f.origin.y + f.size.height / 2.0;
                b.setFrame(rect(f.origin.x, mid_y - bh / 2.0, 3.0, bh));
            }
        }

        pub fn phase(&self) -> Option<&Phase> {
            self.phase.as_ref()
        }

        pub fn hide(&mut self) {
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
}
