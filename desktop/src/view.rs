//! The window, styled like a terminal coding agent: a bordered welcome banner, the last dictation shown
//! as a call and its `⎿` result, a `/config`-like settings list, and a `>` prompt box with a status line
//! under it. Monospace throughout, one green accent.

use std::sync::OnceLock;
use std::time::Duration;

use cadence_notch::{bar_heights, level_from_rms, Phase};
use cpui::{BaseColor, Color, FontSpec, Options, Theme, Ui};

use crate::history::{AudioRetention, HistoryEntry};
use crate::hotkey::{self, Mode, ModifierKey};
use crate::media::MediaAction;
use crate::{Cadence, CalibrationState, EngineState, Tab, ENROLL_TAKES, Output, Stage};

const KEY_WIDTH: f32 = 112.0;
const VALUE_WIDTH: f32 = 230.0;
const PAD: f32 = 20.0;

/// Monospace everywhere, square corners, compact rows, green accent.
pub fn options(o: Options) -> Options {
    let tune = |t: Theme, accent: u32| {
        t.with_base_color(BaseColor::Neutral)
            .with_accent(Color::hex(accent))
            .with_font_size(13.0)
            .with_radius(0.0)
            .compact()
    };
    o.themes(tune(Theme::light(), 0x2f8f46), tune(Theme::dark(), 0x5fd17a))
        .font(FontSpec::Name("SF Mono".into()))
        .font(FontSpec::Name("Menlo".into()))
        .font(FontSpec::Name("Consolas".into()))
        .font(FontSpec::Name("DejaVu Sans Mono".into()))
}

fn engine_name(id: &str) -> &str {
    match id {
        "apple-speech" => "apple speech",
        "nano-q3" => "nano",
        "nano-q3-gguf" => "nano Q3 (GGUF)",
        "nano-q4-gguf" => "nano (GGUF)",
        "nano-q4-python" => "nano (python, for testing)",
        other => other,
    }
}

pub fn draw(app: &mut Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
    let (ok, bad) = (t.accent, t.danger);

    // The hotkey recorder reads the next key press with its modifiers.
    if app.capturing_hotkey {
        if ui.key_pressed(cpui::Key::Escape) {
            app.capturing_hotkey = false;
        } else if let Some(s) = ui.input().shortcuts.first().copied() {
            match hotkey::accelerator(&s) {
                Ok(acc) => {
                    app.capturing_hotkey = false;
                    let mut next = app.settings.clone();
                    next.hotkey = acc;
                    app.apply(next);
                }
                Err(e) => app.save_error = Some(e.into()),
            }
        }
    }

    let keys_text = hotkey::display(&app.settings.hotkey);
    let prev_tab = app.tab;

    ui.column().w_fill().h_fill().p(PAD).gap(12).children(|ui| {
        ui.row().w_fill().items_center().justify_between().children(|ui| {
            wordmark(ui, ok);
        });

        ui.tabs(
            &mut app.tab,
            &[(Tab::Home, "home"), (Tab::History, "history"), (Tab::Dictionary, "dictionary"), (Tab::Tools, "tools")],
        )
        .line();

        if prev_tab != app.tab {
            match app.tab {
                Tab::History => app.refresh_clip_usage(),
                Tab::Dictionary => {
                    app.dictionary.reload_if_changed();
                }
                Tab::Home | Tab::Tools => {}
            }
        }

        match app.tab {
            Tab::Tools => draw_tools(app, ui),
            Tab::Home => draw_home(app, ui, &keys_text, &t, ok, bad),
            Tab::History => draw_history(app, ui, ok, bad),
            Tab::Dictionary => draw_dictionary(app, ui, bad),
        }
    });
}

fn draw_tools(app: &mut Cadence, ui: &mut Ui<'_>) {
    ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
        #[cfg(target_os = "macos")]
        if crate::rewrite::controls(app, ui) { return; }
        let busy = app.tools.active.is_some() || app.session.is_some();
        ui.text("File transcription").font_semibold();
        ui.text("Local mono 16 kHz PCM16 WAV · uses the Nano engine and language selected on Home.").muted();
        ui.text_input(&mut app.tools.path).placeholder("Full path to a WAV file").w_fill();
        if ui.button("Transcribe file").disabled(busy || app.tools.path.is_empty()).clicked() {
            app.start_tool(false);
        }
        #[cfg(target_os = "macos")]
        {
            ui.text("Writing preview · Apple Intelligence on this Mac").font_semibold();
            ui.text("Requires macOS 26 and an available on-device model. Check names and meaning before copying.").muted();
            if app.tools.selection.is_none() {
                if ui.button("Use last dictation").disabled(busy || app.last.is_none()).small().clicked() {
                    app.tools.source = app.last.as_ref().unwrap().text.clone();
                }
                ui.textarea(&mut app.tools.source).placeholder("Paste text to edit").multiline(4).w_fill();
            }
            ui.row().gap(4).children(|ui| {
                for (label,task) in [("Clean","Correct grammar and remove fillers."),("Shorten","Make concise."),("Bullets","Organize into bullet points."),("Email","Format as a professional email.")] {
                    if ui.button(label).small().disabled(busy).clicked() { app.tools.task=task.into(); }
                }
            });
            ui.text_input(&mut app.tools.task).placeholder("Custom instruction").w_fill();
            if app.session.as_ref().is_some_and(|s| matches!(s.output, Output::Instruction)) {
                if ui.button("Finish instruction").clicked() { app.stop_dictation(); }
                if ui.button("Discard instruction").clicked() { app.cancel_dictation(); }
            } else if ui.button("Speak instruction").disabled(busy || app.can_start(app.settings.language.as_deref()).is_err()).clicked() {
                app.begin(crate::UtteranceSource::Hotkey, app.settings.language.clone(), Output::Instruction);
            }
            if ui.button("Preview rewrite").disabled(busy || app.tools.source.is_empty() || app.tools.task.is_empty()).clicked() {
                app.start_tool(true);
            }
        }
        if app.tools.active.is_some() && ui.button("Cancel job").clicked() { app.tools.cancel(); }
        ui.text(&app.tools.status).muted();
        #[cfg(target_os = "macos")]
        let selected = app.tools.selection.is_some();
        #[cfg(not(target_os = "macos"))]
        let selected = false;
        #[cfg(target_os = "macos")]
        if selected && !busy {
            ui.textarea(&mut app.tools.result).placeholder("Replacement preview").multiline(5).w_fill();
            let invalid = app.tools.result.trim().is_empty() || app.tools.result.len() > 6000
                || app.tools.result == app.tools.source;
            if ui.button("Confirm replacement…").disabled(invalid).clicked() {
                app.arm_rewrite(true);
            }
        }
        if !app.tools.result.is_empty() {
            if !selected { ui.text(&app.tools.result).selectable(); }
            if ui.button("Copy result").clicked() { ui.copy_text(&app.tools.result); }
            ui.text_input(&mut app.tools.save_path).placeholder("New file path · .txt, .md or .json").w_fill();
            if ui.button("Save as new file").clicked() {
                app.tools.status=match app.tools.export(){ Ok(())=>"Saved".into(),Err(e)=>format!("{e:#}") };
            }
        }
        ui.text("Tools skip history. Clear to discard inputs and preview.").muted();
        if ui.button("Clear tools").clicked() {
            if app.session.as_ref().is_some_and(|s| matches!(s.output,Output::Instruction)) {app.cancel_dictation();}
            app.tools.cancel();
            app.tools=Default::default();
        }
    });
}

fn draw_home(app: &mut Cadence, ui: &mut Ui<'_>, keys_text: &str, t: &Theme, ok: Color, bad: Color) {
    ui.scroll().w_fill().h_fill().gap(14).scrollbar_gutter().children(|ui| {
        ui.column().w_fill().px(16).py(12).gap(6).border(1, ok).rounded(8).children(|ui| {
            let gesture = if app.settings.mode == Mode::Hold { "Hold to talk" } else { "Press to start and stop" };
            ui.text(format_args!("{gesture} · {keys_text}")).font_semibold();
            if let Some(device) = &app.actual_mic {
                ui.text(format_args!("Last input · {device}")).muted().truncate();
            }
            if let Some(notice) = app.settings.privacy_notice() {
                ui.text(notice).text_color(bad);
                if app.settings.is_damaged() && ui.button("Back up and reset settings").clicked() {
                    let mut next = app.settings.clone();
                    match next.repair(&app.settings_path) {
                        Ok(()) => app.apply(next),
                        Err(e) => app.save_error = Some(e.to_string()),
                    }
                }
            }
            if !app.settings.setup_complete {
                ui.text("1. Choose your engine, language and microphone below.");
                if let Err(reason) = app.can_start(app.settings.language.as_deref()) {
                    ui.text(reason).text_color(bad);
                }
                ui.text("2. Try a sentence. Practice stays here and skips history.");
                ui.text(format_args!("3. In a blank note, use {keys_text} and check the result."));
                ui.text("Then try a blank note. If the destination changes, use Copy.").muted();
            }
            #[cfg(target_os = "macos")]
            if !crate::insert::accessibility_trusted() {
                ui.text("Copy only. Accessibility allows typing into verified fields.").muted();
                if ui.button("Request Accessibility access").small().clicked() { crate::insert::request_accessibility(); }
            }
            #[cfg(not(target_os = "macos"))]
            ui.text(if std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref() == Some(std::ffi::OsStr::new("1")) {
                "Experimental insertion for supported plain fields. Check the destination before copying."
            } else { "Use Copy for manual insertion on this platform." }).muted();
            if app.modkey.is_none() {
                ui.text("Global Escape and modifier keys unavailable. Use Stop or Cancel here.").muted();
            }
            if app.session.is_none() {
                ui.row().gap(8).children(|ui| {
                    if ui.button("Try dictation").disabled(app.can_start(app.settings.language.as_deref()).is_err()).clicked() {
                        app.begin(crate::UtteranceSource::Hotkey, app.settings.language.clone(), Output::Practice);
                    }
                    if !app.settings.setup_complete && !app.settings.is_damaged() && ui.button("Finish setup").outline().clicked() {
                        let mut next = app.settings.clone();
                        next.setup_complete = true;
                        next.acknowledge_privacy();
                        app.apply(next);
                    }
                });
            }
        });
        let mut dismiss = false;
        if let Some(last) = &app.last {
            ui.text(&last.text).selectable();
            if app.advanced {
                if let Some(timing) = &app.last_timing { ui.text(timing).text_sm().muted(); }
            }
            ui.row().gap(8).items_center().children(|ui| {
                ui.text(format_args!("{} · {:.1}s · text ready in {:.0} ms", app.outcome, last.audio_s, last.stop_to_text_ms)).muted();
                let copied = app.copied_at.is_some_and(|at| at.elapsed() < Duration::from_millis(1500));
                if ui.button(if copied { "copied" } else { "copy" }).disabled(last.text.is_empty()).small().aria_label("Copy last dictation").clicked() {
                    ui.copy_text(&last.text);
                    app.copied_at = Some(std::time::Instant::now());
                    ui.request_repaint_after(Duration::from_millis(1600));
                }
                if last.text != last.raw_text && ui.button("copy original").ghost().small().clicked() {
                    ui.copy_text(&last.raw_text);
                    app.copied_at = None;
                }
                if app.settings.dictionary && app.correction_edit.is_none() && ui.button("teach spelling").small().clicked() {
                    app.correction_edit = Some(last.text.clone());
                }
                dismiss = ui.button("dismiss").ghost().small().clicked();
            });
        }
        if dismiss { app.last = None; app.correction_edit = None; }
        let mut learn = None;
        let mut cancel_edit = false;
        if let (Some(last), Some(edit)) = (&app.last, &mut app.correction_edit) {
            ui.text("Correct one word to teach future dictations. This leaves the original unchanged.").muted();
            ui.text_input(edit).w_fill();
            if let Some((from, to)) = crate::writing::correction(&last.text, edit) {
                if ui.button(format!("Remember {from} → {to}")).small().clicked() {
                    learn = Some((from.to_owned(), to.to_owned()));
                }
            }
            cancel_edit = ui.button("Cancel edit").small().clicked();
        }
        if cancel_edit { app.correction_edit = None; }
        if let Some((from, to)) = learn {
            app.dictionary.reload_if_changed();
            if app.dictionary.replacements().iter().chain(app.dictionary.workspace_overlay())
                .any(|r| r.from.iter().any(|w| w.eq_ignore_ascii_case(&from) || w.eq_ignore_ascii_case(&to))) {
                app.save_error = Some("A replacement already uses this word. Review Dictionary.".into());
            } else {
                app.add_dictionary_replacement(&from, &to);
                if app.save_error.is_none() { app.correction_edit = None; }
            }
        }

        // settings, like a /config list: click a value to change it
        ui.column().w_fill().gap(2).children(|ui| {
            ui.text("Settings").font_semibold();
            let mut next = app.settings.clone();

            ui.row().gap(4).items_center().children(|ui| {
                ui.text("  shortcut").muted().w(KEY_WIDTH);
                if app.capturing_hotkey {
                    ui.text("press the new keys…").text_color(ok).w(VALUE_WIDTH);
                    if ui.button("cancel").ghost().small().clicked() {
                        app.capturing_hotkey = false;
                    }
                } else {
                    ui.text(keys_text).w(VALUE_WIDTH);
                    if ui.button("change").disabled(app.session.is_some()).ghost().small().aria_label("Change the dictation shortcut").clicked() {
                        app.save_error = None;
                        app.capturing_hotkey = true;
                    }
                }
            });

            if app.capturing_hotkey {
                ui.row().gap(6).items_center().children(|ui| {
                    ui.text("  quick pick").muted().w(KEY_WIDTH);
                    for (mk, label) in [
                        (ModifierKey::RightOption, "Right ⌥"),
                        (ModifierKey::Fn, "Fn"),
                        (ModifierKey::CapsLock, "Caps Lock"),
                    ] {
                        if app.modkey.is_none() || (cfg!(windows) && mk == ModifierKey::Fn) { continue; }
                        if ui.button(label).outline().small().clicked() {
                            app.capturing_hotkey = false;
                            next.hotkey = mk.canonical().to_string();
                        }
                    }
                });
            }

            const MODES: [(Mode, &str); 2] = [
                (Mode::Hold, "hold to talk"),
                (Mode::Toggle, "press to start and stop"),
            ];
            cycle_row(ui, "mode", &mut next.mode, &MODES);

            let mics: Vec<(Option<String>, String)> = std::iter::once((None, "system default".to_string()))
                .chain(app.microphones.iter().map(|m| (Some(m.clone()), m.to_lowercase())))
                .collect();
            cycle_row(ui, "microphone", &mut next.microphone, &mics);

            if matches!(app.engine, EngineState::Ready(_)) {
                let langs = app.speech.options();
                cycle_row(ui, "language", &mut next.language, &langs);
                if let Err(reason) = app.speech.check(next.language.as_deref()) {
                    ui.text(reason).text_color(bad);
                    if app.speech.install_locale(next.language.as_deref()).is_some() &&
                        ui.button("Install language · size varies").disabled(app.switching).clicked() {
                        app.install_language();
                    }
                }
            }
            if app.engines.len() > 1 {
                let engines: Vec<_> = app.engines.iter().map(|e| (e.clone(), engine_name(e))).collect();
                cycle_row(ui, "engine", &mut next.engine, &engines);
                if next.engine != app.settings.engine { next.language = None; }
            }
            if next.engine != "apple-speech" && !app.switching {
                let size = match next.engine.as_str() {
                    "nano-q3" => "219 MB",
                    "nano-q3-gguf" => "228 MB",
                    "nano-q4-gguf" => "335 MB",
                    _ => "size varies",
                };
                if ui.button(format!("Download or repair model · {size}")).small().clicked() {
                    app.launch_checked(None, true);
                }
            }
            const TOGGLES: [(bool, &str); 2] = [(false, "off"), (true, "on")];
            cycle_row(ui, "save history", &mut next.history_enabled, &TOGGLES);
            if next.history_enabled {
                let opts = AudioRetention::ALL.map(|r| (r, r.label()));
                cycle_row(ui, "save audio", &mut next.audio_retention, &opts);
            }
            ui.text("Off stops new saves. Existing clips keep their expiry. Clear them in History.").muted().text_sm();
            if ui.button(if app.advanced { "Hide advanced settings" } else { "Advanced settings" }).outline().small().clicked() {
                app.advanced = !app.advanced;
            }
            if app.advanced {
            const IDLE_SLEEP_OPTS: [(u64, &str); 4] = [
                (0, "off"),
                (120, "2 min"),
                (300, "5 min"),
                (900, "15 min"),
            ];
            cycle_row(ui, "idle sleep", &mut next.engine_idle_sleep_secs, &IDLE_SLEEP_OPTS);

            if next.engine == "nano-q3" {
                cycle_row(ui, "quiet boost", &mut next.quiet_gain, &TOGGLES);
                ui.text("Experimental · boosts very quiet, varying audio for Nano MLX. May amplify noise.").muted().text_sm();
            }
            cycle_row(ui, "writing style", &mut next.style, &crate::writing::STYLES);
            #[cfg(target_os = "macos")]
            {
                ui.row().gap(4).children(|ui| {
                    ui.text_input(&mut app.profile_id).placeholder("Mac app ID, e.g. com.apple.Notes").small().w_fill();
                    let id = app.profile_id.trim();
                    if ui.button("add style").small().disabled(!id.contains('.') || id.len() > 255 || id.contains(char::is_whitespace)).clicked() {
                        next.profiles.entry(id.into()).or_insert(next.style);
                        app.profile_id.clear();
                    }
                });
                next.profiles.retain(|id, style| {
                    cycle_row(ui, id, style, &crate::writing::STYLES);
                    !ui.button(format!("Remove {id}")).ghost().small().clicked()
                });
            }
            cycle_row(ui, "fix day / hour", &mut next.correct_times, &TOGGLES);
            ui.text("Experimental · “meet at two, actually three” becomes “meet at three”.").text_sm().muted();
            cycle_row(ui, "remove fillers", &mut next.remove_fillers, &TOGGLES);
            cycle_row(ui, "remove false starts", &mut next.remove_restarts, &TOGGLES);
            ui.text("Choose English explicitly for cleanup. Skips snippets and dictionary replacements.").text_sm().muted();
            cycle_row(ui, "commands", &mut next.commands, &TOGGLES);
            ui.text("Local commands only switch language or disable wake listening.").text_sm().muted();
            cycle_row(ui, "clipboard", &mut next.allow_clipboard_snippets, &TOGGLES);
            ui.text("Allow matched local snippets to include clipboard text.").text_sm().muted();
            ui.text("Wake mode keeps the mic open. Calibration downloads voice assets and saves a local voice profile.").text_sm().muted();

            const WAKE_OPTS: [(bool, &str); 2] = [(false, "off"), (true, "on (hey cadence)")];
            cycle_row(ui, "wake word", &mut next.wake_word, &WAKE_OPTS);

            ui.row().gap(4).items_center().children(|ui| {
                ui.text("  voice profile").muted().w(KEY_WIDTH);
                match &app.calibration {
                    CalibrationState::Idle => {
                        let status = if app.wake_calibrated {
                            format!("calibrated ({ENROLL_TAKES} samples)")
                        } else {
                            "not calibrated".into()
                        };
                        ui.text(status).w(VALUE_WIDTH);
                        let action = if app.wake_calibrated { "recalibrate" } else { "calibrate" };
                        if ui.button(action).ghost().small().clicked() {
                            app.start_calibration();
                        }
                        if app.wake_calibrated && ui.button("clear").ghost().small().clicked() {
                            app.clear_calibration();
                        }
                    }
                    CalibrationState::Preparing => {
                        ui.text("preparing voice models…").text_color(ok).w(VALUE_WIDTH);
                        if ui.button("cancel").ghost().small().clicked() {
                            app.cancel_calibration();
                        }
                    }
                    CalibrationState::Listening { done, total, .. } => {
                        ui.text(format_args!("sample {}/{}…", done + 1, total)).text_color(ok).w(VALUE_WIDTH);
                        if ui.button("cancel").ghost().small().clicked() {
                            app.cancel_calibration();
                        }
                    }
                    CalibrationState::Saving => {
                        ui.text("saving voice profile…").text_color(ok).w(VALUE_WIDTH);
                    }
                }
            });

            cycle_row(ui, "sound cues", &mut next.sound_cues, &TOGGLES);

            const MEDIA_OPTS: [(MediaAction, &str); 3] = [
                (MediaAction::Keep, "keep"),
                (MediaAction::Duck, "duck"),
                (MediaAction::Pause, "pause"),
            ];
            cycle_row(ui, "media audio", &mut next.media_action, &MEDIA_OPTS);

            let (clip_count, clip_bytes) = app.clip_usage;
            let clip_mb = clip_bytes as f64 / 1_000_000.0;
            ui.row().gap(6).items_center().children(|ui| {
                ui.text("").w(KEY_WIDTH);
                ui.text(format_args!("{clip_count} clips · {clip_mb:.1} MB")).muted().text_sm();
                if clip_count > 0 && ui.button("clear clips").ghost().small().clicked() {
                    app.clear_history_clips();
                }
            });

            cycle_row(ui, "launch at login", &mut next.launch_at_login, &TOGGLES);
            cycle_row(ui, "external", &mut next.ipc_enabled, &TOGGLES);
            ui.text("External permissions apply to local clients under your account, including connected agents.").text_sm().muted();
            if next.ipc_enabled {
                cycle_row(ui, "mic trigger", &mut next.allow_agent_mic_trigger, &TOGGLES);
                cycle_row(ui, "insert text", &mut next.allow_external_insert, &TOGGLES);
                cycle_row(ui, "read history", &mut next.allow_history_read, &TOGGLES);
                cycle_row(ui, "read terms", &mut next.allow_vocabulary_read, &TOGGLES);
                cycle_row(ui, "edit settings", &mut next.allow_vocabulary_write, &TOGGLES);
                ui.text("Edit settings also permits vocabulary and snippet changes.").text_sm().muted();
                if !app.ipc_active { ui.text("Local control socket unavailable.").text_color(bad); }
            }
            }
            if let Some(e) = &app.save_error {
                ui.text(format_args!("  ✗ {e}")).text_color(bad);
            }
            if next != app.settings {
                app.apply(next);
            }
        });
    });

    // the prompt box: what to do right now
    ui.column().w_fill().gap(6).children(|ui| {
        if let Some(s) = &app.session {
            let can_stop = matches!(s.stage, Stage::Recording | Stage::Opening);
            ui.row().gap(8).children(|ui| {
                if can_stop && ui.button("Stop").clicked() { app.stop_dictation(); }
                if ui.button("Cancel").outline().clicked() { app.cancel_dictation(); }
            });
        }
        if let EngineState::Failed(e) = app.engine.clone() {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text(format_args!("✗ engine stopped: {e}")).text_color(bad).truncate();
                if ui.button("retry").ghost().small().clicked() {
                    app.start_engine();
                }
            });
        }
        let starting = matches!(app.engine, EngineState::Starting);
        if let Some(note) = app.note.as_ref().filter(|_| !starting) {
            ui.text(format_args!("✗ {note}")).text_color(bad);
        }
        let (border, mut prompt) = match (&app.engine, &app.calibration, app.listening(), app.transcribing(), app.settings.mode) {
            (_, CalibrationState::Preparing, ..) => (ok, "preparing wake-word calibration…".to_string()),
            (_, CalibrationState::Listening { done, total, hint }, ..) => (bad, format!("({}/{total}) {hint}", done + 1)),
            (_, CalibrationState::Saving, ..) => (ok, "saving your voice profile…".to_string()),
            (_, _, true, _, Mode::Hold) => (bad, format!("listening… let go of {keys_text} to finish")),
            (_, _, true, _, Mode::Toggle) => (bad, format!("listening… press {keys_text} to finish")),
            (_, _, _, true, _) => (ok, "turning speech into text…".to_string()),
            // the note is the model download's progress while it lasts
            (EngineState::Starting, ..) => (t.border, app.note.clone().unwrap_or_else(|| "loading the speech model…".into())),
            (EngineState::Failed(_), ..) => (t.border, "dictation is off until the engine runs".to_string()),
            (_, _, _, _, Mode::Hold) if app.settings.wake_word => (t.border_strong, format!("say \"hey cadence\" or hold {keys_text}")),
            (_, _, _, _, Mode::Toggle) if app.settings.wake_word => (t.border_strong, format!("say \"hey cadence\" or press {keys_text}")),
            (_, _, _, _, Mode::Hold) => (t.border_strong, format!("hold {keys_text} and talk")),
            (_, _, _, _, Mode::Toggle) => (t.border_strong, format!("press {keys_text} and talk")),
        };
        if let Some(s) = &app.session {
            match s.stage {
                Stage::Opening => prompt = "opening microphone…".into(),
                Stage::Stopping | Stage::Cancelling => prompt = "closing microphone…".into(),
                Stage::Recording if matches!(s.output, Output::Practice | Output::Instruction) || s.source != crate::UtteranceSource::Hotkey =>
                    prompt = "listening… choose Stop to finish".into(),
                _ => {}
            }
        } else if app.switching {
            prompt = "preparing speech engine…".into();
        } else if matches!(app.engine, EngineState::Ready(_)) && app.speech.check(app.settings.language.as_deref()).is_err() {
            prompt = "check your speech language".into();
        }
        ui.row().w_fill().px(12).py(10).gap(8).border(1, border).rounded(8).children(|ui| {
            ui.text(">").text_color(ok);
            ui.text(prompt);
        });
        if starting {
            if let Some(f) = app.startup_progress {
                ui.progress(f as f64).w_fill();
            }
        }
        let (dot, colour, state) = match (&app.engine, app.listening(), app.transcribing()) {
            (EngineState::Failed(_), ..) => ("✗", bad, "engine stopped"),
            (EngineState::Starting, ..) => ("◌", t.muted_foreground, "starting"),
            (_, true, _) => ("●", bad, "listening"),
            (_, _, true) => ("◐", ok, "transcribing"),
            _ if app.switching => ("◌", t.muted_foreground, "preparing"),
            _ if app.calibration != CalibrationState::Idle => ("●", bad, "calibrating"),
            _ if app.speech.check(app.settings.language.as_deref()).is_err() => ("◌", bad, "language required"),
            (EngineState::Ready(_), ..) => ("●", ok, "ready"),
        };
        ui.row().w_fill().px(4).justify_between().children(|ui| {
            ui.row().gap(6).children(|ui| {
                ui.text(dot).text_color(colour).text_sm();
                ui.text(state).muted().text_sm();
            });
            ui.text(if app.settings.wake_word { "wake microphone enabled" } else { "on-device speech" }).muted().text_sm();
        });
    });
}

fn draw_history(app: &mut Cadence, ui: &mut Ui<'_>, ok: Color, bad: Color) {
    let (entries, total): (Vec<HistoryEntry>, usize) = match &app.history {
        Some(h) => {
            let guard = h.lock().unwrap();
            let items = guard.search(&app.history_query, 200).into_iter().cloned().collect();
            (items, guard.entries().len())
        }
        None => (Vec::new(), 0),
    };

    let mut count = 0;
    let mut words = 0;
    let mut seconds = 0.;
    for entry in entries.iter().filter(|e| !e.is_command && e.audio_s > 0.) {
        count += 1;
        words += entry.effective_text().split_whitespace().count();
        seconds += entry.audio_s;
    }
    if count > 0 {
        ui.text(format_args!("Shown · {count} dictations · {words} words · {:.1} min · ~{:.0} WPM", seconds/60., words as f64*60./seconds)).muted();
    }
    ui.row().w_fill().gap(6).items_center().children(|ui| {
        ui.text_input(&mut app.history_query)
            .placeholder("search history…")
            .small()
            .clearable()
            .w_fill();
        if ui.button("clear clips").ghost().small().disabled(app.clip_usage.0 == 0).clicked() {
            app.clear_history_clips();
        }
        if ui.button("clear all").ghost().small().disabled(total == 0 && app.last.is_none()).clicked() {
            app.clear_history_all();
        }
    });

    if let Some(note) = &app.note {
        ui.text(format_args!("✗ {note}")).text_color(bad).text_sm();
    }

    let engine_ready = matches!(app.engine, EngineState::Ready(_));
    let any_retranscribing = app.retranscribing_id.is_some();

    ui.scroll().w_fill().h_fill().gap(8).scrollbar_gutter().children(|ui| {
        if entries.is_empty() {
            let msg = if app.history_query.trim().is_empty() {
                "no dictation history yet"
            } else {
                "no matching transcripts"
            };
            ui.text(msg).muted();
            return;
        }

        for entry in &entries {
            let id = entry.id.clone();
            let text = entry.effective_text().to_string();
            let has_clip = entry.clip_file.is_some();
            let is_playing = app.playing_clip_id.as_deref() == Some(id.as_str());
            let is_retranscribing = app.retranscribing_id.as_deref() == Some(id.as_str());
            let copied = app
                .history_copied_id
                .as_ref()
                .is_some_and(|(cid, at)| cid == &id && at.elapsed() < Duration::from_millis(1500));

            ui.key(&id, |ui| {
                ui.column().w_fill().px(10).py(8).gap(4).bordered().children(|ui| {
                    ui.row().w_fill().gap(8).items_center().justify_between().children(|ui| {
                        let ts = format_timestamp_ms(entry.created_at_ms);
                        let lang = entry.effective_language().unwrap_or("default");
                        let mut meta = format!("{ts} · {} · {lang}", engine_name(entry.effective_engine()));
                        if let Some(delivery) = &entry.delivery {
                            meta.push_str(" · ");
                            meta.push_str(delivery);
                        } else if entry.is_command {
                            meta.push_str(" · cmd");
                        } else if entry.paste_failed {
                            meta.push_str(" · manual copy");
                        }
                        ui.text(meta).muted().text_sm().truncate();
                        if is_retranscribing {
                            ui.text("re-transcribing…").text_color(ok).text_sm();
                        }
                    });

                    let display_text = if text.is_empty() { "(no speech heard)" } else { text.as_str() };
                    ui.text(display_text).selectable();
                    if has_clip && !entry.clip_complete() {
                        ui.text("Partial or unverified recording · replay only").text_sm().muted();
                    }
                    if entry.revision.is_some() {
                        ui.text(format_args!("Original · {}", entry.text)).selectable();
                        if ui.button("Restore original").small().clicked() { app.set_revision(&id, None); }
                    }
                    if let Some((_, rev)) = app.preview.as_ref().filter(|(key, _)| key == &id).cloned() {
                        ui.text(format_args!("Retry · {} · {}", rev.engine, rev.text)).selectable();
                        ui.row().gap(6).children(|ui| {
                            if ui.button("Use retry").small().clicked() { app.set_revision(&id, Some(rev.clone())); }
                            if ui.button("Copy retry").small().clicked() { ui.copy_text(&rev.text); }
                            if ui.button("Discard").small().clicked() { app.invalidate_retry(); }
                        });
                    }

                    ui.row().w_fill().gap(4).items_center().children(|ui| {
                        if ui.button(if copied { "copied" } else { "copy" }).ghost().small().clicked() {
                            ui.copy_text(&text);
                            app.history_copied_id = Some((id.clone(), std::time::Instant::now()));
                            ui.request_repaint_after(Duration::from_millis(1600));
                        }
                        if has_clip {
                            let play_label = if is_playing { "■" } else { "▶" };
                            if ui
                                .button(play_label)
                                .ghost()
                                .small()
                                .aria_label(if is_playing { "Stop replay" } else { "Replay clip" })
                                .clicked()
                            {
                                app.toggle_replay(&id);
                            }
                            if ui
                                .button("↻")
                                .ghost()
                                .small()
                                .disabled(!entry.clip_complete() || !engine_ready || any_retranscribing || app.session.is_some())
                                .aria_label("Re-transcribe clip")
                                .clicked()
                            {
                                app.retranscribe_entry(&id);
                            }
                        }
                        ui.spacer();
                        if ui.button("×").ghost().small().aria_label("Delete entry").clicked() {
                            app.delete_history_entry(&id);
                        }
                    });
                });
            });
        }
    });
}

fn draw_dictionary(app: &mut Cadence, ui: &mut Ui<'_>, bad: Color) {
    let overlay_count = app.dictionary.workspace_overlay().len();
    ui.row().w_fill().gap(8).items_center().justify_between().children(|ui| {
        let ws_label = match &app.workspace_vocab_name {
            Some(ws) => format!("workspace overlay: {overlay_count} rules ({ws})"),
            None => format!("workspace overlay: {overlay_count} rules"),
        };
        ui.text(ws_label).muted().text_sm().truncate();
        if ui.button("open dictionary.toml").outline().small().clicked() {
            app.open_dictionary_file();
        }
    });

    if let Some(e) = &app.save_error {
        ui.text(format_args!("✗ {e}")).text_color(bad).text_sm();
    }

    let replacements = app.dictionary.replacements().to_vec();
    let snippets = app.dictionary.snippets().to_vec();

    ui.scroll().w_fill().h_fill().gap(14).scrollbar_gutter().children(|ui| {
        ui.column().w_fill().gap(6).children(|ui| {
            ui.text("Replacements").font_semibold();
            let mut add_rep = false;
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.text_input(&mut app.dict_from_input)
                    .placeholder("spoken (a, b)")
                    .small()
                    .w_fill();
                ui.text("→").muted();
                if ui
                    .text_input(&mut app.dict_to_input)
                    .placeholder("written")
                    .small()
                    .w_fill()
                    .submitted()
                {
                    add_rep = true;
                }
                if ui.button("add").outline().small().clicked() {
                    add_rep = true;
                }
            });
            if add_rep {
                let from = std::mem::take(&mut app.dict_from_input);
                let to = std::mem::take(&mut app.dict_to_input);
                app.add_dictionary_replacement(&from, &to);
            }

            if replacements.is_empty() {
                ui.text("no custom replacements yet").muted().text_sm();
            } else {
                for (idx, rule) in replacements.iter().enumerate() {
                    ui.key(("rep", idx), |ui| {
                        ui.row().w_fill().px(8).py(4).gap(8).items_center().bordered().children(|ui| {
                            let from_str = rule.from.join(", ");
                            ui.text(format_args!("{from_str} → {}", rule.to)).truncate().w_fill();
                            if ui.button("×").ghost().small().aria_label("Remove replacement").clicked() {
                                app.remove_dictionary_replacement(idx);
                            }
                        });
                    });
                }
            }
        });

        ui.column().w_fill().gap(6).children(|ui| {
            ui.text("Snippets").font_semibold();
            let mut add_snip = false;
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.text_input(&mut app.snippet_trigger_input)
                    .placeholder("trigger")
                    .small()
                    .w(140);
                if ui
                    .text_input(&mut app.snippet_body_input)
                    .placeholder("body ({{date}}, {{clipboard}})")
                    .small()
                    .w_fill()
                    .submitted()
                {
                    add_snip = true;
                }
                if ui.button("add").outline().small().clicked() {
                    add_snip = true;
                }
            });
            if add_snip {
                let trigger = std::mem::take(&mut app.snippet_trigger_input);
                let body = std::mem::take(&mut app.snippet_body_input);
                app.add_dictionary_snippet(&trigger, &body);
            }

            if snippets.is_empty() {
                ui.text("no voice snippets yet").muted().text_sm();
            } else {
                for (idx, snip) in snippets.iter().enumerate() {
                    ui.key(("snip", idx), |ui| {
                        ui.row().w_fill().px(8).py(4).gap(8).items_center().bordered().children(|ui| {
                            ui.text(format_args!("{} → {}", snip.trigger, snip.body)).truncate().w_fill();
                            if ui.button("×").ghost().small().aria_label("Remove snippet").clicked() {
                                app.remove_dictionary_snippet(idx);
                            }
                        });
                    });
                }
            }
        });
    });
}

fn format_timestamp_ms(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    #[cfg(unix)]
    if let Some(formatted) = unix_format_ts(secs) {
        return formatted;
    }
    utc_format_ts(secs)
}

#[cfg(unix)]
fn unix_format_ts(secs: i64) -> Option<String> {
    use std::ffi::{c_char, c_int, c_long};
    #[repr(C)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
        tm_gmtoff: c_long,
        tm_zone: *const c_char,
    }
    unsafe extern "C" {
        fn localtime_r(timep: *const c_long, result: *mut Tm) -> *mut Tm;
    }
    let timep = c_long::try_from(secs).ok()?;
    let mut out = std::mem::MaybeUninit::<Tm>::zeroed();
    let ptr = unsafe { localtime_r(&timep, out.as_mut_ptr()) };
    if ptr.is_null() {
        return None;
    }
    let tm = unsafe { out.assume_init() };
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    ))
}

fn utc_format_ts(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let hour = day_secs / 3600;
    let min = (day_secs % 3600) / 60;
    let sec = day_secs % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}")
}

/// CADENCE in 5-row block letters: `#` is a filled cell.
const LETTERS: [[&str; 5]; 7] = [
    ["####", "#...", "#...", "#...", "####"], // C
    ["####", "#..#", "####", "#..#", "#..#"], // A
    ["###.", "#..#", "#..#", "#..#", "###."], // D
    ["####", "#...", "###.", "#...", "####"], // E
    ["#..#", "##.#", "#.##", "#..#", "#..#"], // N
    ["####", "#...", "#...", "#...", "####"], // C
    ["####", "#...", "###.", "#...", "####"], // E
];

/// The filled cells of the wordmark as (column, row), letters one empty column apart.
fn wordmark_cells() -> Vec<(usize, usize)> {
    let mut cells = Vec::new();
    for (l, rows) in LETTERS.iter().enumerate() {
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                if c == '#' {
                    cells.push((l * 5 + x, y));
                }
            }
        }
    }
    cells
}

struct WordmarkGeom {
    width: f32,
    height: f32,
    outline: Vec<((f32, f32), (f32, f32))>,
    blocks: Vec<cpui::Rect>,
}

fn wordmark_geom() -> &'static WordmarkGeom {
    const CELL: f32 = 13.0;
    static GEOM: OnceLock<WordmarkGeom> = OnceLock::new();
    GEOM.get_or_init(|| {
        let cells = wordmark_cells();
        let filled = |x: isize, y: isize| x >= 0 && y >= 0 && cells.contains(&(x as usize, y as usize));
        let mut outline = Vec::new();
        let mut blocks = Vec::with_capacity(cells.len());
        for &(cx, cy) in &cells {
            let (x, y) = (cx as f32 * CELL, cy as f32 * CELL);
            let (ix, iy) = (cx as isize, cy as isize);
            if !filled(ix, iy - 1) { outline.push(((x, y), (x + CELL, y))); }
            if !filled(ix, iy + 1) { outline.push(((x, y + CELL), (x + CELL, y + CELL))); }
            if !filled(ix - 1, iy) { outline.push(((x, y), (x, y + CELL))); }
            if !filled(ix + 1, iy) { outline.push(((x + CELL, y), (x + CELL, y + CELL))); }
            let w = if filled(ix + 1, iy) { CELL } else { CELL - 1.5 };
            blocks.push(cpui::Rect::new(x, y, w, CELL - 2.0));
        }
        let width = (LETTERS.len() * 5 - 1) as f32 * CELL + CELL;
        WordmarkGeom { width, height: 5.0 * CELL + CELL, outline, blocks }
    })
}

/// Block letters with a doubled outline offset down and right, like a terminal app's ASCII banner.
fn wordmark(ui: &mut Ui<'_>, color: Color) {
    const CELL: f32 = 13.0;
    let geom = wordmark_geom();
    ui.canvas(geom.width, geom.height).paint(move |p| {
        // the outline of the whole shape, drawn twice, behind the blocks
        for (offset, alpha) in [(0.6 * CELL, 0.45), (0.35 * CELL, 0.8)] {
            let line = color.alpha(alpha);
            for &((x0, y0), (x1, y1)) in &geom.outline {
                p.line((x0 + offset, y0 + offset), (x1 + offset, y1 + offset), 1.0, line);
            }
        }
        // the blocks: cells in a row join into bars, rows sit a hairline apart
        for &rect in &geom.blocks {
            p.rect(rect, color);
        }
    });
}

/// `  key        value   ‹ ›`: the arrows step through `options`, wrapping around.
fn cycle_row<V: Clone + PartialEq, L: AsRef<str>>(ui: &mut Ui<'_>, key: &str, value: &mut V, options: &[(V, L)]) {
    let i = options.iter().position(|(v, _)| v == value).unwrap_or(0);
    let n = options.len();
    ui.row().gap(4).items_center().children(|ui| {
        ui.text(format_args!("  {key}")).muted().w(KEY_WIDTH);
        ui.text(options[i].1.as_ref()).truncate().w(VALUE_WIDTH);
        if ui.button("‹").ghost().small().aria_label(format!("Previous {key}")).clicked() {
            *value = options[step(i, n, false)].0.clone();
        }
        if ui.button("›").ghost().small().aria_label(format!("Next {key}")).clicked() {
            *value = options[step(i, n, true)].0.clone();
        }
    });
}

/// The next or previous index in a list of `n`, wrapping around.
fn step(i: usize, n: usize, forward: bool) -> usize {
    if forward { (i + 1) % n } else { (i + n - 1) % n }
}

/// Text displayed inside the cross-platform floating recording pill.
pub fn pill_text(phase: &Phase) -> String {
    match phase {
        Phase::Recording => "listening".into(),
        Phase::Transcribing => "transcribing…".into(),
        Phase::Message(m) => m.clone(),
    }
}

/// Floating recording/status pill for Windows and Linux (`cadence-notch` covers macOS).
pub fn draw_pill(app: &mut Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
    let (ok, bad) = (t.accent, t.danger);
    if matches!(app.indicator, Some(Phase::Recording)) {
        app.indicator_level = app.current_rms();
        ui.request_repaint_after(Duration::from_millis(50));
    }
    let phase = app.indicator.clone().unwrap_or(Phase::Recording);
    let bars = bar_heights(level_from_rms(app.indicator_level), 16.0, 3.0);

    ui.row()
        .w_fill()
        .h_fill()
        .bg_surface()
        .border(1, t.border_strong)
        .rounded(18)
        .px(12)
        .py(6)
        .gap(10)
        .items_center()
        .children(|ui| match &phase {
            Phase::Recording => {
                ui.canvas(26.0, 18.0).paint(move |p| {
                    for (i, h) in bars.iter().enumerate() {
                        let y = (18.0 - *h as f32) / 2.0;
                        p.rect(cpui::Rect::new(i as f32 * 5.0, y, 3.0, *h as f32), t.foreground);
                    }
                });
                let secs = app.session.as_ref().map_or(0, |s| s.started.elapsed().as_secs());
                ui.text(format_args!("{:02}:{:02}", secs / 60, secs % 60)).muted().text_sm();
                if ui.button("cancel").ghost().small().aria_label("Discard dictation").clicked() {
                    app.cancel_dictation();
                }
                ui.spacer();
                if ui.button("stop").ghost().small().aria_label("Stop dictation").clicked() {
                    app.stop_dictation();
                }
            }
            Phase::Transcribing => {
                ui.text("◐").text_color(ok).text_sm();
                ui.text(pill_text(&phase)).text_sm();
            }
            Phase::Message(_) => {
                ui.text("✗").text_color(bad).text_sm();
                ui.text(pill_text(&phase)).text_color(bad).text_sm().truncate();
            }
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn pill_text_formats_all_phases() {
        use cadence_notch::Phase;
        assert_eq!(super::pill_text(&Phase::Recording), "listening");
        assert_eq!(super::pill_text(&Phase::Transcribing), "transcribing…");
        assert_eq!(super::pill_text(&Phase::Message("Engine not ready".into())), "Engine not ready");
    }

    #[test]
    fn step_wraps_both_ways() {
        assert_eq!(super::step(0, 3, false), 2);
        assert_eq!(super::step(2, 3, true), 0);
        assert_eq!(super::step(1, 3, true), 2);
        assert_eq!(super::step(0, 1, true), 0);
    }

    #[test]
    fn wordmark_letters_are_four_by_five() {
        for rows in super::LETTERS {
            assert!(rows.iter().all(|r| r.len() == 4), "{rows:?}");
        }
        let cells = super::wordmark_cells();
        assert!(cells.contains(&(0, 0)) && cells.contains(&(5, 2))); // C's corner, A's bar
        assert!(cells.iter().all(|&(x, y)| x < 34 && y < 5));
    }
}
