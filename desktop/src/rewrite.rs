//! One-shot shortcut. Both reading and replacing happen in the user's focused app.
use super::*;

const TTL: Duration = Duration::from_secs(20);

pub(crate) fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Control + Option + R"
    } else {
        "Ctrl + Alt + R"
    }
}

pub(crate) fn capture_error_message() -> &'static str {
    if cfg!(target_os = "macos") {
        "Select editable text (up to 6,000 bytes) and check Accessibility permission."
    } else if cfg!(windows) {
        "Select editable text (up to 6,000 bytes) and set CADENCE_EXPERIMENTAL_INSERT=1."
    } else {
        "Select editable text (up to 6,000 bytes), enable AT-SPI, and set CADENCE_EXPERIMENTAL_INSERT=1."
    }
}

impl Cadence {
    pub(super) fn arm_rewrite(&mut self, replace: bool) {
        if let Some(m) = privacy::is_ai_blocked(&self.settings) {
            self.tools.status = format!(
                "Privacy mode ({}): AI/BYOK rewrites are blocked.",
                m.app_label
            );
            return;
        }
        if self.session.is_some() || self.tools.active.is_some() || self.rewrite_key.is_some() {
            return;
        }
        let key = HotKey::from_str("Control+Alt+KeyR").expect("valid rewrite shortcut");
        if self.hotkey.is_some_and(|k| k.id() == key.id())
            || !self
                .hotkeys
                .as_ref()
                .is_some_and(|m| m.register(key).is_ok())
        {
            self.tools.status =
                format!("{} unavailable. Check your shortcut settings.", shortcut_label());
            return;
        }
        let start = Instant::now();
        self.rewrite_key = Some((key, start, replace));
        // The Tools window can be hidden before the next repaint.
        let send = self.send();
        std::thread::spawn(move || {
            std::thread::sleep(TTL);
            send(Msg::RewriteExpired(start));
        });
        self.tools.status.clear();
    }

    pub(super) fn disarm_rewrite(&mut self) {
        if let Some((key, _, _)) = self.rewrite_key.take() {
            if let Some(m) = &self.hotkeys {
                let _ = m.unregister(key);
            }
        }
    }

    pub(super) fn rewrite_shortcut(&mut self, app: &mut AppControl<'_>) {
        let Some((_, started, replace)) = self.rewrite_key else {
            return;
        };
        self.disarm_rewrite();
        if started.elapsed() >= TTL || self.session.is_some() || self.tools.active.is_some() {
            self.tools.status = "Selection shortcut expired or Cadence is busy.".into();
            return;
        }
        if let Some(m) = privacy::is_ai_blocked(&self.settings) {
            self.tools.status = format!(
                "Privacy mode ({}): selection capture/rewrite blocked.",
                m.app_label
            );
            return;
        }
        self.tab = Tab::Tools;
        if replace {
            let Some((target, original)) = self.tools.selection.take() else {
                return;
            };
            let outcome = insert::replace_selection(&target, &original, &self.tools.result);
            self.tools.status = match &outcome {
                Ok(()) => "Replaced in the original field.",
                Err(e) => e.message(),
            }
            .into();
            self.notch_message(if outcome.is_ok() {
                "Check replacement"
            } else {
                "Check field · see Tools"
            });
            if outcome.is_ok() {
                self.tools.source.clear();
                self.tools.result.clear();
                self.tools.task.clear();
            } else {
                self.focus_main_window(app);
            }
        } else {
            match insert::capture_selection() {
                Some((target, text)) => {
                    self.tools.selection = Some((target, text.clone()));
                    self.tools.source = text;
                    self.tools.result.clear();
                    self.tools.status =
                        "Selection captured. Review or edit a preview before replacing.".into();
                }
                None => self.tools.status = capture_error_message().into(),
            }
            self.focus_main_window(app);
        }
    }
}

pub(super) fn controls(app: &mut Cadence, ui: &mut cpui::Ui<'_>) -> bool {
    if let Some((_, start, replace)) = app.rewrite_key {
        if start.elapsed() >= TTL {
            app.disarm_rewrite();
            app.tools.status = "Shortcut expired. No changes made.".into();
            return false;
        }
        ui.text(if replace {
            format!(
                "Return to the unchanged selection. {} replaces it once.",
                shortcut_label()
            )
        } else {
            format!(
                "Select text in the original app. Press {} to bring it here.",
                shortcut_label()
            )
        });
        ui.text(format_args!(
            "{} seconds left",
            20 - start.elapsed().as_secs().min(20)
        ))
        .muted();
        ui.request_repaint_after(Duration::from_millis(250));
        if ui.button("Cancel shortcut").clicked() {
            app.disarm_rewrite();
        }
        return true;
    }
    let busy = app.tools.active.is_some() || app.session.is_some();
    if app.tools.selection.is_none() {
        if ui.button("Capture selection").disabled(busy).clicked() {
            app.arm_rewrite(false);
            return true;
        }
    } else {
        ui.text("Original selection").font_semibold();
        ui.text(&app.tools.source).selectable();
        if ui.button("Edit manually").disabled(busy).clicked() {
            app.tools.result = app.tools.source.clone();
        }
        if ui.button("Discard selection").disabled(busy).clicked() {
            app.tools = Default::default();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcut_is_valid_and_unrelated_keys_do_not_start_recording() {
        let key = HotKey::from_str("Control+Alt+KeyR").unwrap();
        let mut app = Cadence::new();
        app.hotkey = Some(HotKey::from_str("Alt+Space").unwrap());
        app.handle_state(Msg::GlobalKey(key.id(), true));
        assert!(app.session.is_none() && app.pressed_at.is_none());
        let start = Instant::now();
        app.rewrite_key = Some((key, start, true));
        app.handle_state(Msg::RewriteExpired(start - TTL));
        assert!(app.rewrite_key.is_some());
        app.handle_state(Msg::RewriteExpired(start));
        assert!(app.rewrite_key.is_none());
    }

    #[test]
    fn rewrite_copy_uses_platform_shortcut_label() {
        let label = shortcut_label();
        if cfg!(target_os = "macos") {
            assert_eq!(label, "Control + Option + R");
        } else {
            assert_eq!(label, "Ctrl + Alt + R");
        }
        assert!(capture_error_message().contains("6,000 bytes"));
    }
}
