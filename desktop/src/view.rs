//! The window, in the website's look: near-black, cream text and amber light in Host Grotesk. A still
//! panel of light slots says what to do now; everything else is plain rounded cards. Nothing animates,
//! so an idle window never redraws.

use std::fmt::Display;
use std::time::Duration;

use cadence_notch::{bar_heights, level_from_rms, Phase};
use cpui::{Appearance, Color, FontSpec, Gradient, IconName, Options, Rect, Sizing, Theme, Ui};

use crate::history::{AudioRetention, HistoryEntry};
use crate::hotkey::{self, Mode, ModifierKey};
use crate::media::MediaAction;
use crate::{Cadence, CalibrationState, EngineState, Tab, ENROLL_TAKES, Output, Stage};

const CONTROL_WIDTH: f32 = 216.0;
const PAD: f32 = 16.0;
const CREAM: u32 = 0xf6f1eb;
const INK: u32 = 0x14100c;
const AMBER: u32 = 0xffcf99;
const GLOW: u32 = 0xff9d4c;

fn theme() -> Theme {
    let hex = Color::hex;
    Theme {
        background: hex(0x0a0908),
        foreground: hex(CREAM),
        surface: hex(0x171310),
        muted: hex(0x1d1713),
        muted_foreground: hex(0xb5aba0),
        border: hex(CREAM).alpha(0.12),
        border_strong: hex(CREAM).alpha(0.24),
        secondary: hex(0x2c241d),
        secondary_foreground: hex(CREAM),
        danger: hex(0xff9b80),
        danger_foreground: hex(INK),
        tooltip: hex(CREAM),
        tooltip_foreground: hex(INK),
        radius_sm: 13.0,
        radius: 16.0,
        radius_lg: 20.0,
        motion: 0.0,
        ..Theme::dark().with_accent(hex(AMBER)).with_font_size(14.0)
    }
}

/// The site is dark whatever the system's theme, and so is the app.
pub fn options(o: Options) -> Options {
    o.themes(theme(), theme())
        .appearance(Appearance::Dark)
        .font(FontSpec::Bytes(include_bytes!("../fonts/HostGrotesk-Latin.ttf")))
        .font(FontSpec::Bytes(include_bytes!("../fonts/HostGrotesk-LatinExt.ttf")))
}

fn engine_name(id: &str) -> &str {
    match id {
        "apple-speech" => "Apple’s speech",
        "nano-q3" => "Cadence’s speech",
        "nano-q3-gguf" => "Cadence’s speech (GGUF)",
        "nano-q4-gguf" => "Cadence’s speech, larger (GGUF)",
        "nano-q4-python" => "Cadence’s speech (Python, for testing)",
        other => other,
    }
}

fn language_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "ar" => "Arabic",
        "de" => "German",
        "el" => "Greek",
        "en" => "English",
        "es" => "Spanish",
        "fr" => "French",
        "it" => "Italian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "nl" => "Dutch",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "vi" => "Vietnamese",
        "zh" => "Chinese",
        _ => return None,
    })
}

/// The other modules' labels are lower case; here they start a line.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |first| first.to_uppercase().chain(c).collect())
}

pub fn draw(app: &mut Cadence, ui: &mut Ui<'_>) {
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

    let keys_text = hotkey::display(&app.settings.hotkey).split(' ').map(capital).collect::<Vec<_>>().join(" ");
    let prev_tab = app.tab;

    // On a Mac the window buttons share the first row, centred in the title bar's height.
    let top = if ui.title_bar_insets().height > 0.0 { 0.0 } else { PAD };
    ui.column().w_fill().h_fill().p(PAD).pt(top).gap(14).children(|ui| {
        header(app, ui);
        let tabs = Theme { surface: Color::hex(0x43362a), ..ui.theme() };
        ui.with_theme(tabs, |ui| { ui.tabs(
            &mut app.tab,
            &[(Tab::Home, "Home"), (Tab::History, "History"), (Tab::Dictionary, "Dictionary"), (Tab::Tools, "Tools")],
        ); });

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
            Tab::Home => draw_home(app, ui, &keys_text),
            Tab::History => draw_history(app, ui),
            Tab::Dictionary => draw_dictionary(app, ui),
        }
    });
}

/// The C, the name, and what the app is doing.
fn header(app: &Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
    let (colour, state) = match (&app.engine, app.listening(), app.transcribing()) {
        (EngineState::Failed(_), ..) => (t.danger, "Speech engine stopped"),
        (EngineState::Starting, ..) => (t.muted_foreground, "Starting"),
        (_, true, _) => (t.accent, "Listening"),
        (_, _, true) => (t.accent, "Writing it down"),
        _ if app.switching => (t.muted_foreground, "Getting ready"),
        _ if app.calibration != CalibrationState::Idle => (t.accent, "Learning your voice"),
        _ if app.speech.check(app.settings.language.as_deref()).is_err() => (t.danger, "Language needed"),
        (EngineState::Ready(_), ..) if app.settings.wake_word => (t.accent, "Ready, microphone open for “hey Cadence”"),
        (EngineState::Ready(_), ..) => (t.accent, "Ready"),
    };
    let bar = ui.title_bar_insets();
    ui.row().w_fill().min_h(bar.height).pl((bar.left - PAD).max(4.0)).pr(4).gap(8).items_center().drag_window().children(|ui| {
        ui.canvas(18.0, 18.0).paint(move |p| {
            let mut c = cpui::Path::new();
            c.arc((9.0, 9.0), 6.5, 0.8, std::f32::consts::TAU - 0.8);
            p.stroke_path(&c, cpui::StrokeStyle::new(3.6), t.accent);
        });
        ui.text("Cadence").text_size(16).font_medium();
        ui.spacer();
        ui.canvas(8.0, 8.0).paint(move |p| p.rounded(Rect::new(0.0, 0.0, 8.0, 8.0), 4.0, colour));
        ui.text(state).muted();
    });
}

/// A rounded group with an optional title.
fn card(ui: &mut Ui<'_>, title: &str, f: impl FnOnce(&mut Ui<'_>)) {
    ui.column().w_fill().bg_surface().rounded(20).px(16).py(14).gap(10).children(|ui| {
        if !title.is_empty() {
            ui.text(title).text_size(16).font_medium();
        }
        f(ui);
    });
}

/// The one main action on a screen, cream like the site's.
fn main_button(ui: &mut Ui<'_>, label: &str, enabled: bool) -> bool {
    let cream = ui.theme().with_accent(Color::hex(CREAM));
    ui.with_theme(cream, |ui| ui.button(label).primary().disabled(!enabled).clicked())
}

fn icon_button(ui: &mut Ui<'_>, icon: IconName, label: &str, enabled: bool) -> bool {
    ui.button(label).icon(icon).icon_only().ghost().small().disabled(!enabled).tooltip(label).clicked()
}

/// A setting: its name and what it does on the left, its control on the right.
fn setting(ui: &mut Ui<'_>, label: &str, note: &str, control: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().min_h(32).gap(16).items_center().children(|ui| {
        ui.column().w(Sizing::FILL).gap(2).children(|ui| {
            ui.text(label);
            if !note.is_empty() {
                ui.text(note).muted().text_sm();
            }
        });
        control(ui);
    });
}

fn choice<V: Clone + PartialEq, L: Display>(ui: &mut Ui<'_>, label: &str, note: &str, value: &mut V, options: &[(V, L)]) {
    setting(ui, label, note, |ui| {
        ui.select(value, options).w(CONTROL_WIDTH).aria_label(label);
    });
}

fn toggle(ui: &mut Ui<'_>, label: &str, note: &str, on: &mut bool) {
    setting(ui, label, note, |ui| {
        ui.switch(on, "").aria_label(label);
    });
}

fn error(ui: &mut Ui<'_>, text: &str) {
    let danger = ui.theme().danger;
    ui.text(capital(text)).text_color(danger);
}

fn draw_tools(app: &mut Cadence, ui: &mut Ui<'_>) {
    ui.scroll().w_fill().h_fill().gap(12).children(|ui| {
        let busy = app.tools.active.is_some() || app.session.is_some();
        #[cfg(target_os = "macos")]
        {
            let mut waiting = false;
            card(ui, "Rewrite text in another app", |ui| waiting = crate::rewrite::controls(app, ui));
            if waiting { return; }
            card(ui, "Rewrite text here", |ui| {
                ui.text("Uses Apple Intelligence on this Mac, so it needs macOS 26. Check names and meaning before you copy.").muted();
                if app.tools.selection.is_none() {
                    ui.textarea(&mut app.tools.source).placeholder("Paste text to edit").multiline(4).w_fill();
                    if ui.button("Use last dictation").disabled(busy || app.last.is_none()).small().clicked() {
                        app.tools.source = app.last.as_ref().unwrap().text.clone();
                    }
                }
                ui.text_input(&mut app.tools.task).placeholder("What should change?").w_fill();
                ui.row().gap(6).children(|ui| {
                    for (label, task) in [("Clean", "Correct grammar and remove fillers."), ("Shorten", "Make concise."), ("Bullets", "Organize into bullet points."), ("Email", "Format as a professional email.")] {
                        if ui.button(label).small().disabled(busy).clicked() { app.tools.task = task.into(); }
                    }
                });
                ui.row().gap(8).children(|ui| {
                    if main_button(ui, "Preview rewrite", !(busy || app.tools.source.is_empty() || app.tools.task.is_empty())) {
                        app.start_tool(true);
                    }
                    if app.session.as_ref().is_some_and(|s| matches!(s.output, Output::Instruction)) {
                        if ui.button("Finish instruction").clicked() { app.stop_dictation(); }
                        if ui.button("Discard instruction").clicked() { app.cancel_dictation(); }
                    } else if ui.button("Speak instruction").disabled(busy || app.can_start(app.settings.language.as_deref()).is_err()).clicked() {
                        app.begin(crate::UtteranceSource::Hotkey, app.settings.language.clone(), Output::Instruction);
                    }
                });
            });
        }
        card(ui, "Turn a recording into text", |ui| {
            ui.text("Works with 16 kHz mono WAV files. Uses Cadence’s speech and the language you picked on Home.").muted();
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text_input(&mut app.tools.path).placeholder("Full path to a WAV file").w_fill();
                if ui.button("Transcribe").disabled(busy || app.tools.path.is_empty()).clicked() {
                    app.start_tool(false);
                }
            });
        });
        if app.tools.active.is_some() && ui.button("Cancel job").clicked() { app.tools.cancel(); }
        if !app.tools.status.is_empty() { ui.text(&app.tools.status).muted(); }
        #[cfg(target_os = "macos")]
        let selected = app.tools.selection.is_some();
        #[cfg(not(target_os = "macos"))]
        let selected = false;
        if (selected && !busy) || !app.tools.result.is_empty() {
            card(ui, "Result", |ui| {
                #[cfg(target_os = "macos")]
                if selected && !busy {
                    ui.textarea(&mut app.tools.result).placeholder("The new text will appear here").multiline(5).w_fill();
                    let invalid = app.tools.result.trim().is_empty() || app.tools.result.len() > 6000
                        || app.tools.result == app.tools.source;
                    if main_button(ui, "Confirm replacement…", !invalid) {
                        app.arm_rewrite(true);
                    }
                }
                if !app.tools.result.is_empty() {
                    if !selected { ui.text(&app.tools.result).selectable(); }
                    if ui.button("Copy result").clicked() { ui.copy_text(&app.tools.result); }
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text_input(&mut app.tools.save_path).placeholder("New file path ending in .txt, .md or .json").w_fill();
                        if ui.button("Save as new file").clicked() {
                            app.tools.status = match app.tools.export() { Ok(()) => "Saved".into(), Err(e) => format!("{e:#}") };
                        }
                    });
                }
            });
        }
        ui.row().w_fill().px(4).gap(12).items_center().children(|ui| {
            ui.text("Nothing here is saved to History.").muted().w(Sizing::FILL);
            if ui.button("Clear tools").ghost().small().clicked() {
                if app.session.as_ref().is_some_and(|s| matches!(s.output, Output::Instruction)) { app.cancel_dictation(); }
                app.tools.cancel();
                app.tools = Default::default();
            }
        });
    });
}

/// What to do right now, or what is happening.
fn prompt(app: &Cadence, keys: &str) -> String {
    if let Some(s) = &app.session {
        match s.stage {
            Stage::Opening => return "Opening the microphone…".into(),
            Stage::Stopping | Stage::Cancelling => return "Closing the microphone…".into(),
            Stage::Recording if matches!(s.output, Output::Practice | Output::Instruction) || s.source != crate::UtteranceSource::Hotkey =>
                return "Listening. Choose Stop to finish.".into(),
            _ => {}
        }
    } else if app.switching {
        return "Getting the speech engine ready…".into();
    } else if matches!(app.engine, EngineState::Ready(_)) && app.speech.check(app.settings.language.as_deref()).is_err() {
        return "Choose a speech language below.".into();
    }
    let hold = app.settings.mode == Mode::Hold;
    match (&app.engine, &app.calibration) {
        (_, CalibrationState::Preparing) => "Getting ready to learn your voice…".into(),
        (_, CalibrationState::Listening { done, total, hint }) => format!("{hint} ({} of {total})", done + 1),
        (_, CalibrationState::Saving) => "Saving your voice profile…".into(),
        _ if app.listening() && hold => format!("Listening. Let go of {keys} to finish."),
        _ if app.listening() => format!("Listening. Press {keys} to finish."),
        _ if app.transcribing() => "Turning speech into text…".into(),
        // the note is the model download's progress while it lasts
        (EngineState::Starting, _) => app.note.as_deref().map_or_else(|| "Loading the speech model…".into(), capital),
        (EngineState::Failed(_), _) => "Dictation is off until the speech engine runs.".into(),
        _ => {
            let wake = if app.settings.wake_word { "Say “hey Cadence”, or " } else { "" };
            let text = format!("{wake}{} {keys} and talk.", if hold { "hold" } else { "press" });
            capital(&text)
        }
    }
}

/// The site's hall in one still picture: slots of light whose lengths are a waveform. Lit while listening.
fn slots(ui: &mut Ui<'_>, lit: bool) {
    let hall = Gradient::linear(180.0, Color::hex(if lit { 0x7a4d2a } else { 0x412d1d }), Color::hex(INK));
    ui.column().w_fill().h_fill().min_h(48).bg_gradient(hall).children(|ui| {
        ui.canvas(Sizing::FILL, Sizing::FILL).paint(move |p| {
            let (w, h) = p.size();
            let (core, glow) = (Color::hex(0xffe9cf), Color::hex(GLOW));
            let (bright, halo) = if lit { (1.0, 0.16) } else { (0.62, 0.07) };
            let n = (w / 22.0) as usize;
            for i in 0..n {
                let x = (i as f32 + 0.5) * w / n as f32;
                let wave = ((i as f32 * 0.9).sin() * (i as f32 * 0.37).cos()).abs();
                let len = h * (0.25 + 0.7 * wave);
                for (width, alpha) in [(14.0, halo * 0.5), (7.0, halo)] {
                    p.rounded(Rect::new(x - width / 2.0, -8.0, width, len + 8.0 + width / 4.0), width / 2.0, glow.alpha(alpha));
                }
                p.rounded(Rect::new(x - 1.0, -2.0, 2.0, len + 2.0), 1.0, core.alpha(bright));
            }
        });
    });
}

/// The words so far, in place of the slots. The end stays in view, and the newest words are amber until they settle.
fn spoken(app: &Cadence, ui: &mut Ui<'_>) {
    let amber = Color::hex(AMBER);
    let hall = Gradient::linear(180.0, Color::hex(0x3a2617), Color::hex(INK));
    // Far more than fits, so a long dictation costs no more to draw than a short one.
    let from = app.words.rmatch_indices(' ').nth(250).map_or(0, |(i, _)| i + 1);
    let new = app.new_words.max(from);
    ui.column().w_fill().h_fill().min_h(48).px(20).pt(21).bg_gradient(hall).children(|ui| {
        ui.scroll().w_fill().h_fill().justify_end().stick_to_end().children(|ui| {
            ui.rich_text::<()>(|t| {
                t.text(&app.words[from..new]);
                t.text(&app.words[new..]).text_color(amber);
            }).text_size(22).line_height(29).w_fill();
        });
    });
}

/// One fixed height, so nothing below it moves when the words arrive.
fn hero(app: &mut Cadence, ui: &mut Ui<'_>, keys: &str) {
    let lit = app.listening();
    let speaking = !app.words.is_empty();
    ui.column().w_fill().h(224).rounded(24).overflow_hidden().bg(Color::hex(INK)).children(|ui| {
        if speaking { spoken(app, ui) } else { slots(ui, lit) }
        ui.column().w_fill().px(20).pt(10).pb(16).gap(10).children(|ui| {
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                ui.column().w(Sizing::FILL).gap(2).children(|ui| {
                    if speaking {
                        ui.text(prompt(app, keys)).muted();
                    } else {
                        ui.text(prompt(app, keys)).text_size(20).line_height(25);
                        if let Some(device) = &app.actual_mic {
                            ui.text(format_args!("Last used {device}")).muted().text_sm().truncate();
                        }
                    }
                });
                if let Some(s) = &app.session {
                    let can_stop = matches!(s.stage, Stage::Recording | Stage::Opening);
                    if ui.button("Cancel").clicked() { app.cancel_dictation(); }
                    if can_stop && main_button(ui, "Stop", true) { app.stop_dictation(); }
                } else {
                    let ready = app.can_start(app.settings.language.as_deref()).is_ok();
                    if main_button(ui, "Try dictation", ready) {
                        app.begin(crate::UtteranceSource::Hotkey, app.settings.language.clone(), Output::Practice);
                    }
                }
            });
            if matches!(app.engine, EngineState::Starting) {
                if let Some(f) = app.startup_progress {
                    ui.progress(f as f64).w_fill();
                }
            }
        });
    });
}

/// Setup, and anything that needs the user's attention. Draws nothing when all is well.
fn notices(app: &mut Cadence, ui: &mut Ui<'_>, keys: &str) {
    if let EngineState::Failed(e) = app.engine.clone() {
        card(ui, "The speech engine stopped", |ui| {
            error(ui, &e);
            if ui.button("Try again").clicked() { app.start_engine(); }
        });
    }
    if let Some(note) = app.note.as_ref().filter(|_| !matches!(app.engine, EngineState::Starting)) {
        card(ui, "", |ui| error(ui, note));
    }
    if let Some(notice) = app.settings.privacy_notice() {
        card(ui, "Check your settings", |ui| {
            error(ui, &notice);
            if app.settings.is_damaged() && ui.button("Back up and reset settings").clicked() {
                let mut next = app.settings.clone();
                match next.repair(&app.settings_path) {
                    Ok(()) => app.apply(next),
                    Err(e) => app.save_error = Some(e.to_string()),
                }
            }
        });
    }
    if !app.settings.setup_complete {
        card(ui, "Set up Cadence", |ui| {
            ui.text("1. Choose your speech engine, language and microphone below.");
            if let Err(reason) = app.can_start(app.settings.language.as_deref()) {
                if !matches!(app.engine, EngineState::Starting) { error(ui, &reason); }
            }
            ui.text("2. Choose Try dictation and say a sentence. Practice stays here and skips History.");
            ui.text(format_args!("3. Open a blank note, use {keys} and check the result. If it lands in the wrong place, use Copy."));
            if app.session.is_none() && !app.settings.is_damaged() && ui.button("Finish setup").clicked() {
                let mut next = app.settings.clone();
                next.setup_complete = true;
                next.acknowledge_privacy();
                app.apply(next);
            }
        });
    }
    #[cfg(target_os = "macos")]
    if !crate::insert::accessibility_trusted() {
        card(ui, "Cadence can only copy for now", |ui| {
            ui.text("Allow Accessibility and it can type straight into the text fields it can check.").muted();
            if ui.button("Allow Accessibility").clicked() { crate::insert::request_accessibility(); }
        });
    }
    #[cfg(not(target_os = "macos"))]
    ui.row().w_fill().px(4).children(|ui| {
        ui.text(if std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref() == Some(std::ffi::OsStr::new("1")) {
            "Experimental: types into supported plain fields. Check where the text went before copying."
        } else { "On this computer, copy the text and paste it where you want it." }).muted();
    });
    if app.modkey.is_none() {
        ui.row().w_fill().px(4).children(|ui| {
            ui.text("Escape and single-key shortcuts aren’t available outside this window. Use Stop or Cancel here.").muted();
        });
    }
}

fn last_dictation(app: &mut Cadence, ui: &mut Ui<'_>) {
    let Some(last) = &app.last else { return };
    let mut dismiss = false;
    let mut learn = None;
    let mut cancel_edit = false;
    card(ui, "", |ui| {
        ui.text(if last.text.is_empty() { "No speech heard." } else { &last.text }).text_size(17).line_height(24).selectable();
        ui.text(format_args!("{}. {:.1} s of speech, text ready in {:.0} ms.", capital(app.outcome), last.audio_s, last.stop_to_text_ms)).muted().text_sm();
        if app.advanced {
            if let Some(timing) = &app.last_timing { ui.text(timing).text_sm().muted(); }
        }
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            let copied = app.copied_at.is_some_and(|at| at.elapsed() < Duration::from_millis(1500));
            if ui.button(if copied { "Copied" } else { "Copy" }).disabled(last.text.is_empty()).small().aria_label("Copy last dictation").clicked() {
                ui.copy_text(&last.text);
                app.copied_at = Some(std::time::Instant::now());
                ui.request_repaint_after(Duration::from_millis(1600));
            }
            if last.text != last.raw_text && ui.button("Copy original").small().clicked() {
                ui.copy_text(&last.raw_text);
                app.copied_at = None;
            }
            if app.settings.dictionary && app.correction_edit.is_none() && ui.button("Fix a spelling").small().clicked() {
                app.correction_edit = Some(last.text.clone());
            }
            ui.spacer();
            dismiss = ui.button("Dismiss").ghost().small().clicked();
        });
        if let Some(edit) = &mut app.correction_edit {
            ui.text("Correct one word and Cadence will remember it. This dictation stays as it is.").muted();
            ui.text_input(edit).w_fill();
            ui.row().gap(6).children(|ui| {
                if let Some((from, to)) = crate::writing::correction(&last.text, edit) {
                    if ui.button(format_args!("Remember {from} → {to}")).small().clicked() {
                        learn = Some((from.to_owned(), to.to_owned()));
                    }
                }
                cancel_edit = ui.button("Cancel edit").ghost().small().clicked();
            });
        }
    });
    if dismiss { app.last = None; }
    if dismiss || cancel_edit { app.correction_edit = None; }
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
}

/// The banner stays put; what needs attention, the last result and the settings scroll under it.
fn draw_home(app: &mut Cadence, ui: &mut Ui<'_>, keys_text: &str) {
    hero(app, ui, keys_text);
    ui.scroll().w_fill().h_fill().gap(12).children(|ui| {
        notices(app, ui, keys_text);
        if let Some(e) = &app.save_error {
            card(ui, "", |ui| error(ui, e));
        }
        // The last result would only compete with the words being spoken.
        if app.session.is_none() { last_dictation(app, ui); }
        let mut next = app.settings.clone();
        dictation_settings(app, ui, &mut next, keys_text);
        card(ui, "Privacy", |ui| {
            toggle(ui, "Save history", "Turning this off stops new saves. Clear old ones in History.", &mut next.history_enabled);
            if next.history_enabled {
                let opts = AudioRetention::ALL.map(|r| (r, capital(r.label())));
                choice(ui, "Keep recordings for", "", &mut next.audio_retention, &opts);
            }
            let (clips, bytes) = app.clip_usage;
            if clips > 0 {
                setting(ui, "Saved recordings", &format!("{clips} using {:.1} MB", bytes as f64 / 1_000_000.0), |ui| {
                    if ui.button("Clear").small().aria_label("Clear saved recordings").clicked() { app.clear_history_clips(); }
                });
            }
        });
        if ui.button(if app.advanced { "Hide advanced settings" } else { "Show advanced settings" }).w_fill().clicked() {
            app.advanced = !app.advanced;
        }
        if app.advanced {
            advanced_settings(app, ui, &mut next);
        }
        if next != app.settings {
            app.apply(next);
        }
    });
}

fn dictation_settings(app: &mut Cadence, ui: &mut Ui<'_>, next: &mut crate::Settings, keys_text: &str) {
    card(ui, "Dictation", |ui| {
        let recording = app.capturing_hotkey;
        setting(ui, "Shortcut", if recording { "Press the new keys now." } else { "" }, |ui| {
            if recording {
                if ui.button("Cancel").small().clicked() { app.capturing_hotkey = false; }
            } else {
                ui.text(keys_text).font_medium();
                if ui.button("Change").disabled(app.session.is_some()).small().aria_label("Change the dictation shortcut").clicked() {
                    app.save_error = None;
                    app.capturing_hotkey = true;
                }
            }
        });
        if app.capturing_hotkey && app.modkey.is_some() {
            setting(ui, "Or use one key", "", |ui| {
                for (mk, label) in [(ModifierKey::RightOption, "Right ⌥"), (ModifierKey::Fn, "Fn"), (ModifierKey::CapsLock, "Caps Lock")] {
                    if cfg!(windows) && mk == ModifierKey::Fn { continue; }
                    if ui.button(label).small().clicked() {
                        app.capturing_hotkey = false;
                        next.hotkey = mk.canonical().to_string();
                    }
                }
            });
        }
        choice(ui, "How it works", "", &mut next.mode, &[(Mode::Hold, "Hold to talk"), (Mode::Toggle, "Press to start and stop")]);

        let mics: Vec<(Option<String>, &str)> = std::iter::once((None, "System default"))
            .chain(app.microphones.iter().map(|m| (Some(m.clone()), m.as_str())))
            .collect();
        choice(ui, "Microphone", "", &mut next.microphone, &mics);

        if matches!(app.engine, EngineState::Ready(_)) {
            let langs: Vec<_> = app.speech.options().into_iter().map(|(code, label)| {
                let name = code.as_deref().and_then(language_name);
                let label = match (name, &code) {
                    (Some(name), Some(code)) => label.replacen(code.as_str(), name, 1),
                    _ => capital(&label),
                };
                (code, label)
            }).collect();
            choice(ui, "Language", "", &mut next.language, &langs);
            if let Err(reason) = app.speech.check(next.language.as_deref()) {
                error(ui, &reason);
                if app.speech.install_locale(next.language.as_deref()).is_some() &&
                    ui.button("Install language (size varies)").disabled(app.switching).clicked() {
                    app.install_language();
                }
            }
        }
        if app.engines.len() > 1 {
            let engines: Vec<_> = app.engines.iter().map(|e| (e.clone(), engine_name(e))).collect();
            choice(ui, "Speech engine", "", &mut next.engine, &engines);
            if next.engine != app.settings.engine { next.language = None; }
        }
        if next.engine != "apple-speech" && !app.switching {
            let size = match next.engine.as_str() {
                "nano-q3" => "219 MB",
                "nano-q3-gguf" => "228 MB",
                "nano-q4-gguf" => "335 MB",
                _ => "Size varies",
            };
            setting(ui, "Speech files", size, |ui| {
                if ui.button("Download or repair").small().clicked() { app.launch_checked(None, true); }
            });
        }
    });
}

fn advanced_settings(app: &mut Cadence, ui: &mut Ui<'_>, next: &mut crate::Settings) {
    let styles = crate::writing::STYLES.map(|(s, label)| (s, capital(label)));
    card(ui, "Writing", |ui| {
        choice(ui, "Writing style", "", &mut next.style, &styles);
        #[cfg(target_os = "macos")]
        {
            next.profiles.retain(|id, style| {
                let mut keep = true;
                ui.key(id, |ui| setting(ui, id, "", |ui| {
                    ui.select(style, &styles).w(CONTROL_WIDTH - 40.0).aria_label(format_args!("Writing style in {id}"));
                    keep = !icon_button(ui, IconName::Close, &format!("Remove {id}"), true);
                }));
                keep
            });
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text_input(&mut app.profile_id).placeholder("A different style for one app, e.g. com.apple.Notes").w_fill();
                let id = app.profile_id.trim();
                if ui.button("Add").aria_label("Add a style for this app").disabled(!id.contains('.') || id.len() > 255 || id.contains(char::is_whitespace)).clicked() {
                    next.profiles.entry(id.into()).or_insert(next.style);
                    app.profile_id.clear();
                }
            });
        }
        toggle(ui, "Fix days and times", "Experimental. “Meet at two, actually three” becomes “meet at three”.", &mut next.correct_times);
        toggle(ui, "Remove fillers", "Pick English as your language to use this.", &mut next.remove_fillers);
        toggle(ui, "Remove false starts", "Pick English as your language. Snippets and replacements are left alone.", &mut next.remove_restarts);
        toggle(ui, "Clipboard in snippets", "Lets your snippets include what you last copied.", &mut next.allow_clipboard_snippets);
    });
    card(ui, "Hands-free", |ui| {
        toggle(ui, "Listen for “hey Cadence”", "Keeps the microphone open.", &mut next.wake_word);
        let (status, busy) = match &app.calibration {
            CalibrationState::Idle if app.wake_calibrated => (format!("Learned from {ENROLL_TAKES} samples."), false),
            CalibrationState::Idle => ("Not set up. Downloads voice files and saves a profile on this computer.".into(), false),
            CalibrationState::Preparing => ("Getting the voice files ready…".into(), true),
            CalibrationState::Listening { done, total, .. } => (format!("Sample {} of {total}…", done + 1), true),
            CalibrationState::Saving => ("Saving…".into(), false),
        };
        setting(ui, "Your voice", &status, |ui| {
            if busy {
                if ui.button("Cancel").small().aria_label("Cancel voice setup").clicked() { app.cancel_calibration(); }
            } else if app.calibration == CalibrationState::Idle {
                if ui.button(if app.wake_calibrated { "Redo" } else { "Set up" }).small().aria_label("Set up your voice").clicked() { app.start_calibration(); }
                if app.wake_calibrated && ui.button("Clear").ghost().small().aria_label("Clear your voice profile").clicked() { app.clear_calibration(); }
            }
        });
        toggle(ui, "Voice commands", "Only switches language or turns off “hey Cadence”.", &mut next.commands);
    });
    card(ui, "Sound and startup", |ui| {
        toggle(ui, "Sound cues", "", &mut next.sound_cues);
        choice(ui, "While you dictate, music", "", &mut next.media_action, &[
            (MediaAction::Keep, "Keeps playing"), (MediaAction::Duck, "Gets quieter"), (MediaAction::Pause, "Pauses")]);
        toggle(ui, "Open at login", "", &mut next.launch_at_login);
        choice(ui, "Free memory after", "Unloads the speech model while you’re not using it.", &mut next.engine_idle_sleep_secs, &[
            (0, "Never"), (120, "2 minutes"), (300, "5 minutes"), (900, "15 minutes")]);
        if next.engine == "nano-q3" {
            toggle(ui, "Boost quiet speech", "Experimental. May also make background noise louder.", &mut next.quiet_gain);
        }
    });
    card(ui, "Other apps and agents", |ui| {
        toggle(ui, "Let other apps control Cadence", "Applies to every app and agent running under your account.", &mut next.ipc_enabled);
        if next.ipc_enabled {
            toggle(ui, "Start the microphone", "", &mut next.allow_agent_mic_trigger);
            toggle(ui, "Insert text", "", &mut next.allow_external_insert);
            toggle(ui, "Read history", "", &mut next.allow_history_read);
            toggle(ui, "Read your dictionary", "", &mut next.allow_vocabulary_read);
            toggle(ui, "Change settings", "Includes your dictionary and snippets.", &mut next.allow_vocabulary_write);
            if !app.ipc_active { error(ui, "Other apps can’t connect right now."); }
        }
    });
}

fn draw_history(app: &mut Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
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
    ui.text_input(&mut app.history_query).placeholder("Search your dictations").icon(IconName::Search).clearable().w_fill();
    ui.row().w_fill().px(4).gap(6).items_center().children(|ui| {
        if count > 0 {
            ui.text(format_args!("{count} dictations, {words} words, about {:.0} a minute", words as f64*60./seconds))
                .muted().text_sm().w(Sizing::FILL);
        } else {
            ui.spacer();
        }
        if ui.button("Clear recordings").ghost().small().disabled(app.clip_usage.0 == 0).clicked() {
            app.clear_history_clips();
        }
        if ui.button("Clear all").ghost().small().disabled(total == 0 && app.last.is_none()).clicked() {
            app.clear_history_all();
        }
    });

    if let Some(note) = &app.note {
        error(ui, note);
    }

    let engine_ready = matches!(app.engine, EngineState::Ready(_));
    let any_retranscribing = app.retranscribing_id.is_some();

    ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
        if entries.is_empty() {
            card(ui, "", |ui| {
                ui.text(if !app.history_query.trim().is_empty() {
                    "Nothing matches that search."
                } else if app.settings.history_enabled {
                    "Nothing here yet. Your next dictation will show up here."
                } else {
                    "History is off. Turn on Save history on Home to keep your dictations here."
                }).muted();
            });
            return;
        }

        for entry in &entries {
            let id = entry.id.clone();
            let text = entry.effective_text();
            let is_playing = app.playing_clip_id.as_deref() == Some(id.as_str());
            let copied = app
                .history_copied_id
                .as_ref()
                .is_some_and(|(cid, at)| cid == &id && at.elapsed() < Duration::from_millis(1500));

            let mut start_learn = false;
            let mut promote_cand: Option<crate::learn::LearnCandidate> = None;
            let mut dismiss_cand: Option<crate::learn::LearnCandidate> = None;
            let mut cancel_learn = false;

            ui.key(&id, |ui| card(ui, "", |ui| {
                ui.text(if text.is_empty() { "No speech heard." } else { text }).line_height(21).selectable();
                if entry.clip_file.is_some() && !entry.clip_complete() {
                    ui.text("Part of this recording is missing, so it can only be replayed.").text_sm().muted();
                }
                if entry.revision.is_some() {
                    ui.text(format_args!("Original: {}", entry.text)).muted().selectable();
                    if ui.button("Restore original").small().clicked() { app.set_revision(&id, None); }
                }
                if let Some((_, rev)) = app.preview.as_ref().filter(|(key, _)| key == &id).cloned() {
                    ui.text(format_args!("New try with {}: {}", engine_name(&rev.engine), rev.text)).selectable();
                    ui.row().gap(6).children(|ui| {
                        if ui.button("Use this").small().clicked() { app.set_revision(&id, Some(rev.clone())); }
                        if ui.button("Copy this").small().clicked() { ui.copy_text(&rev.text); }
                        if ui.button("Discard").ghost().small().clicked() { app.invalidate_retry(); }
                    });
                }

                if app.tools.learn.is_editing(&id) {
                    let existing: Vec<crate::dictionary::ReplacementRule> = app.dictionary.replacements().iter()
                        .chain(app.dictionary.workspace_overlay())
                        .cloned()
                        .collect();
                    ui.text("Edit words below, then confirm each spelling to add it to Dictionary.").text_sm().muted();
                    ui.text_input(&mut app.tools.learn.draft).w_fill();
                    let candidates = app.tools.learn.candidates(&existing);
                    for cand in candidates {
                        ui.row().gap(6).items_center().children(|ui| {
                            if ui.button(format_args!("Learn {} → {}", cand.from, cand.to)).small().clicked() {
                                promote_cand = Some(cand.clone());
                            }
                            if ui.button("Dismiss").ghost().small().clicked() {
                                dismiss_cand = Some(cand.clone());
                            }
                        });
                    }
                    if ui.button("Done").ghost().small().clicked() {
                        cancel_learn = true;
                    }
                }

                ui.row().w_fill().gap(4).items_center().children(|ui| {
                    let mut meta = format!("{}, {}", format_timestamp_ms(entry.created_at_ms), engine_name(entry.effective_engine()));
                    if let Some(code) = entry.effective_language() {
                        meta.push_str(", ");
                        meta.push_str(language_name(code).unwrap_or(code));
                    }
                    if let Some(extra) = entry.delivery.as_deref()
                        .or(entry.is_command.then_some("voice command"))
                        .or(entry.paste_failed.then_some("copied by hand")) {
                        meta.push_str(", ");
                        meta.push_str(extra);
                    }
                    ui.text(meta).muted().text_sm().truncate().w(Sizing::FILL);
                    if app.retranscribing_id.as_deref() == Some(id.as_str()) {
                        ui.text("Trying again…").text_color(t.accent).text_sm();
                    }
                    if app.settings.dictionary && !text.is_empty() && !app.tools.learn.is_editing(&id)
                        && ui.button("Learn").small().clicked()
                    {
                        start_learn = true;
                    }
                    if ui.button(if copied { "Copied" } else { "Copy" }).small().clicked() {
                        ui.copy_text(text);
                        app.history_copied_id = Some((id.clone(), std::time::Instant::now()));
                        ui.request_repaint_after(Duration::from_millis(1600));
                    }
                    if entry.clip_file.is_some() {
                        let (icon, label) = if is_playing { (IconName::Stop, "Stop replay") } else { (IconName::Play, "Play recording") };
                        if icon_button(ui, icon, label, true) {
                            app.toggle_replay(&id);
                        }
                        if icon_button(ui, IconName::Refresh, "Transcribe again",
                            entry.clip_complete() && engine_ready && !any_retranscribing && app.session.is_none()) {
                            app.retranscribe_entry(&id);
                        }
                    }
                    if icon_button(ui, IconName::Trash, "Delete", true) {
                        if app.tools.learn.is_editing(&id) {
                            app.tools.learn.cancel();
                        }
                        app.delete_history_entry(&id);
                    }
                });
            }));
            if start_learn {
                app.tools.learn.start(&id, text);
            }
            if let Some(cand) = promote_cand {
                app.promote_learned_candidate(&cand);
            }
            if let Some(cand) = dismiss_cand {
                app.tools.learn.dismiss(&cand);
            }
            if cancel_learn {
                app.tools.learn.cancel();
            }
        }
    });
}

/// `left → right` with a remove button; true when it was pressed.
fn pair(ui: &mut Ui<'_>, left: &str, right: &str, label: &str) -> bool {
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text(format_args!("{left} → {right}")).truncate().w(Sizing::FILL);
        icon_button(ui, IconName::Close, label, true)
    })
}

fn draw_dictionary(app: &mut Cadence, ui: &mut Ui<'_>) {
    let replacements = app.dictionary.replacements().to_vec();
    let snippets = app.dictionary.snippets().to_vec();

    ui.scroll().w_fill().h_fill().gap(12).children(|ui| {
        if let Some(e) = &app.save_error {
            card(ui, "", |ui| error(ui, e));
        }
        card(ui, "Spellings", |ui| {
            ui.text("When Cadence hears the first, it writes the second. Separate several with commas.").muted();
            let mut add = false;
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                add |= ui.text_input(&mut app.dict_from_input).placeholder("Heard").w_fill().submitted();
                add |= ui.text_input(&mut app.dict_to_input).placeholder("Written").w_fill().submitted();
                add |= ui.button("Add").aria_label("Add spelling").clicked();
            });
            if add {
                let from = std::mem::take(&mut app.dict_from_input);
                let to = std::mem::take(&mut app.dict_to_input);
                app.add_dictionary_replacement(&from, &to);
            }
            for (idx, rule) in replacements.iter().enumerate() {
                if ui.key(("rep", idx), |ui| pair(ui, &rule.from.join(", "), &rule.to, "Remove spelling")) {
                    app.remove_dictionary_replacement(idx);
                }
            }
        });

        card(ui, "Snippets", |ui| {
            ui.text("Say a short phrase and get the whole text. {{date}} and {{clipboard}} fill themselves in.").muted();
            let mut add = false;
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                add |= ui.text_input(&mut app.snippet_trigger_input).placeholder("You say").w(140).submitted();
                add |= ui.text_input(&mut app.snippet_body_input).placeholder("Cadence writes").w_fill().submitted();
                add |= ui.button("Add").aria_label("Add snippet").clicked();
            });
            if add {
                let trigger = std::mem::take(&mut app.snippet_trigger_input);
                let body = std::mem::take(&mut app.snippet_body_input);
                app.add_dictionary_snippet(&trigger, &body);
            }
            for (idx, snip) in snippets.iter().enumerate() {
                if ui.key(("snip", idx), |ui| pair(ui, &snip.trigger, &snip.body, "Remove snippet")) {
                    app.remove_dictionary_snippet(idx);
                }
            }
        });

        ui.row().w_fill().px(4).gap(12).items_center().children(|ui| {
            let rules = app.dictionary.workspace_overlay().len();
            let label = match &app.workspace_vocab_name {
                Some(ws) => format!("Plus {rules} spellings from {ws}"),
                None => "Everything here is kept in one file you can edit.".into(),
            };
            ui.text(label).muted().truncate().w(Sizing::FILL);
            if ui.button("Open dictionary.toml").ghost().small().clicked() {
                app.open_dictionary_file();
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

/// Text displayed inside the cross-platform floating recording pill.
pub fn pill_text(phase: &Phase) -> String {
    match phase {
        Phase::Recording => "Listening".into(),
        Phase::Transcribing => "Writing it down…".into(),
        Phase::Message(m) => m.clone(),
    }
}

/// Floating recording/status pill for Windows and Linux (`cadence-notch` covers macOS).
pub fn draw_pill(app: &mut Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
    let bad = t.danger;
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
                        p.rounded(Rect::new(i as f32 * 5.0 - 1.5, y - 1.5, 6.0, *h as f32 + 3.0), 3.0, Color::hex(GLOW).alpha(0.35));
                        p.rounded(Rect::new(i as f32 * 5.0, y, 3.0, *h as f32), 1.5, Color::hex(AMBER));
                    }
                });
                let secs = app.session.as_ref().map_or(0, |s| s.started.elapsed().as_secs());
                ui.text(format_args!("{:02}:{:02}", secs / 60, secs % 60)).muted().text_sm();
                if ui.button("Cancel").ghost().small().aria_label("Discard dictation").clicked() {
                    app.cancel_dictation();
                }
                ui.spacer();
                if ui.button("Stop").ghost().small().aria_label("Stop dictation").clicked() {
                    app.stop_dictation();
                }
            }
            Phase::Transcribing => {
                                ui.text(pill_text(&phase)).text_sm();
            }
            Phase::Message(_) => {
                ui.text(pill_text(&phase)).text_color(bad).text_sm().truncate();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws every tab in memory; `CADENCE_SHOTS=<dir>` also saves them as PPM images.
    #[test]
    fn every_tab_draws_then_rests() {
        use crate::Last;
        struct Screen { app: Cadence, pill: bool }
        impl cpui::App for Screen {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if self.pill { draw_pill(&mut self.app, ui) } else { draw(&mut self.app, ui) }
            }
        }
        let options = options(Options::new(""));
        let mut app = Cadence::new();
        app.engines = vec!["apple-speech".into(), "nano-q3".into()];
        app.microphones = vec!["MacBook Air Microphone".into()];
        app.settings.setup_complete = true;
        app.engine = EngineState::Ready("nano-q3".into());
        app.speech.languages = crate::LANGUAGES.map(String::from).to_vec();
        app.last = Some(Last { text: "Let’s meet on Thursday at three.".into(), raw_text: "let’s meet on Thursday at three".into(),
            audio_s: 3.2, engine_ms: 80.0, stop_to_text_ms: 94.0, tail_ms: 0.0, segments: 1 });
        app.outcome = "Copied";
        app.add_dictionary_replacement("cadance", "Cadence");
        app.add_dictionary_snippet("my sign off", "Thanks, talk soon");
        for (i, (text, clip)) in [("Send the notes to Maya before lunch.", false), ("The blue bicycle is by the door.", true)].into_iter().enumerate() {
            let entry = serde_json::json!({ "id": format!("e{i}"), "created_at_ms": 1_780_000_000_000u64, "raw_text": text, "text": text, "engine": "nano-q3",
                "language": "en", "audio_s": 3.0, "engine_ms": 80.0, "stop_to_text_ms": 94.0, "source": "hotkey", "is_command": false,
                "paste_failed": false, "capture_gap": false, "clip_file": clip.then_some("e1.wav"), "captured_samples": 48_000, "retained_samples": 48_000 });
            app.history.as_ref().unwrap().lock().unwrap().append(serde_json::from_value(entry).unwrap(), clip.then_some(&[0.0f32; 48_000][..]), crate::AudioRetention::OneWeek, 200).unwrap();
        }
        let mut screen = Screen { app, pill: false };
        for (name, tab, height) in [("home", Tab::Home, 700.0), ("settings", Tab::Home, 1000.0), ("advanced", Tab::Home, 1900.0), ("speaking", Tab::Home, 700.0), ("long", Tab::Home, 660.0), ("history", Tab::History, 700.0),
            ("dictionary", Tab::Dictionary, 700.0), ("tools", Tab::Tools, 700.0), ("listening", Tab::Home, 700.0),
            ("failed", Tab::Home, 700.0), ("first-run", Tab::Home, 700.0), ("pill", Tab::Home, 36.0)] {
            screen.pill = name == "pill";
            let app = &mut screen.app;
            app.tab = tab;
            app.advanced = name == "advanced";
            app.actual_mic = (name != "first-run").then(|| "MacBook Air Microphone".into());
            let said = "Hi Nora, Thursday works well. I’ll bring the drawings, and we can walk the site at ten. ";
            app.words = match name { "speaking" => said.trim_end().into(), "long" => said.repeat(40), _ => String::new() };
            app.new_words = app.words.trim_end().rfind("at ten").unwrap_or(0);
            app.session = matches!(name, "listening" | "speaking" | "long").then(|| crate::tests::session(1, Stage::Recording));
            match name {
                "failed" => app.engine = EngineState::Failed("the speech model file is missing".into()),
                "first-run" => {
                    app.engine = EngineState::Starting;
                    app.note = Some("downloading the speech model, 92 of 219 MB".into());
                    app.startup_progress = Some(0.42);
                    app.settings.setup_complete = false;
                    app.last = None;
                }
                "pill" => {
                    app.indicator = Some(Phase::Recording);
                    app.session = Some(crate::tests::session(1, Stage::Recording));
                }
                _ => {}
            }
            let mut target = cpui::Offscreen::with_fonts(if name == "pill" { 270.0 } else { 540.0 }, height, 2.0, &options.fonts).unwrap();
            let mut ctx = cpui::Context::new(options.themes.1);
            if cfg!(target_os = "macos") && name != "pill" { ctx.set_title_bar_insets(cpui::TitleBarInsets::new(78.0, 0.0, 28.0)); }
            for _ in 0..3 { ctx.frame(&mut target, &mut screen); }
            let time = |full: bool, target: &mut cpui::Offscreen, ctx: &mut cpui::Context, screen: &mut Screen| {
                let at = std::time::Instant::now();
                for _ in 0..100 {
                    if full { target.invalidate(); }
                    ctx.frame(target, screen);
                }
                at.elapsed() / 100
            };
            let idle = time(false, &mut target, &mut ctx, &mut screen);
            eprintln!("{name}: {idle:?} unchanged, {:?} redrawn in full", time(true, &mut target, &mut ctx, &mut screen));
            assert_eq!(ctx.frame(&mut target, &mut screen).damaged, 0.0, "{name} keeps redrawing");
            if let Some(dir) = std::env::var_os("CADENCE_SHOTS") {
                let shot = target.snapshot();
                let mut ppm = format!("P6 {} {} 255\n", shot.width, shot.height).into_bytes();
                for p in &shot.pixels { ppm.extend_from_slice(&p.to_be_bytes()[1..]); }
                std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), ppm).unwrap();
            }
        }
    }

    #[test]
    fn pill_text_formats_all_phases() {
        assert_eq!(super::pill_text(&Phase::Recording), "Listening");
        assert_eq!(super::pill_text(&Phase::Transcribing), "Writing it down…");
        assert_eq!(super::pill_text(&Phase::Message("Engine not ready".into())), "Engine not ready");
    }
}
