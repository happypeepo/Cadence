//! The window, in the website's look: near-black, cream text and amber light in Host Grotesk. A still
//! panel of light slots says what to do now; everything else is plain rounded cards. Nothing animates,
//! so an idle window never redraws.

use std::fmt::Display;
use std::time::Duration;

use cadence_notch::{bar_heights, level_from_rms, Phase};
use cpui::{Appearance, ClipboardImage, Color, FontSpec, Gradient, IconName, Options, Rect, Sizing, Theme, Ui};

use crate::draw::DrawColor;
use crate::history::{AudioRetention, HistoryEntry};
use crate::hotkey::{self, Mode, ModifierKey};
use crate::media::MediaAction;
use crate::notetaker::{align_timeline, export_markdown, to_markdown, NoteSession, ShotTrigger, TimelineItem};
use crate::screen::format_offset;
use crate::visual_diff::CaptureSensitivity;
use crate::{Cadence, CalibrationState, EngineState, LightboxImage, NoteSubtab, Output, Stage, Tab, ENROLL_TAKES};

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
    if app.capturing_draw_hotkey {
        if ui.key_pressed(cpui::Key::Escape) {
            app.capturing_draw_hotkey = false;
        } else if let Some(s) = ui.input().shortcuts.first().copied() {
            match hotkey::accelerator(&s) {
                Ok(acc) => {
                    app.capturing_draw_hotkey = false;
                    let mut next = app.settings.clone();
                    next.draw_hotkey = acc;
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
        if app.lightbox.is_some() {
            draw_lightbox(app, ui);
            return;
        }
        let tabs = Theme { surface: Color::hex(0x43362a), ..ui.theme() };
        ui.with_theme(tabs, |ui| { ui.tabs(
            &mut app.tab,
            &[(Tab::Home, "Home"), (Tab::Notes, "Notes"), (Tab::History, "History"), (Tab::Dictionary, "Dictionary"), (Tab::Tools, "Tools")],
        ); });

        if prev_tab != app.tab {
            match app.tab {
                Tab::Notes => {
                    app.refresh_note_usage();
                    app.refresh_audio_apps();
                }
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
            Tab::Notes => draw_notes(app, ui),
            Tab::History => draw_history(app, ui),
            Tab::Dictionary => draw_dictionary(app, ui),
        }
    });
}

/// The C, the name, and what the app is doing.
fn header(app: &Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
    let wake_label = {
        let p = app.settings.wake_phrase.trim();
        if p.is_empty() { "hey Cadence".to_string() } else { p.to_string() }
    };
    let ready_wake_text = format!("Ready, microphone open for “{wake_label}”");
    let (colour, state): (Color, &str) = match (&app.engine, app.listening(), app.transcribing()) {
        (EngineState::Failed(_), ..) => (t.danger, "Speech engine stopped"),
        (EngineState::Starting, ..) => (t.muted_foreground, "Starting"),
        _ if app.draw_active => (t.accent, "Listening · Drawing"),
        _ if app.privacy_paused_app.is_some() => (t.muted_foreground, "Paused (private app)"),
        _ if app.active_note.as_ref().is_some_and(|n| !n.stopping) => (t.accent, "Taking notes"),
        (_, true, _) => (t.accent, "Listening"),
        (_, _, true) => (t.accent, "Writing it down"),
        _ if app.switching => (t.muted_foreground, "Getting ready"),
        _ if app.calibration != CalibrationState::Idle => (t.accent, "Learning your voice"),
        _ if app.speech.check(app.settings.language.as_deref()).is_err() => (t.danger, "Language needed"),
        (EngineState::Ready(_), ..) if app.settings.wake_word => (t.accent, ready_wake_text.as_str()),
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

fn custom_triggers(
    app: &mut Cadence,
    ui: &mut Ui<'_>,
    rules: &mut Vec<crate::commands::CustomCommand>,
) {
    use crate::commands::{CustomAction, CustomCommand};

    let mut remove = None;
    for (i, rule) in rules.iter().enumerate() {
        let action = match &rule.action {
            CustomAction::StopListening => "Stop listening".to_string(),
            CustomAction::SwitchLanguage(Some(code)) => {
                format!("Switch to {}", language_name(code).unwrap_or(code))
            }
            CustomAction::SwitchLanguage(None) => "Switch to Auto".to_string(),
        };
        let note = match rule.language.as_deref() {
            Some(code) => format!("{action} · {}", language_name(code).unwrap_or(code)),
            None => format!("{action} · Any language"),
        };
        ui.key(i, |ui| {
            setting(ui, &rule.phrase, &note, |ui| {
                if icon_button(ui, IconName::Close, &format!("Remove custom trigger {}", rule.phrase), true) {
                    remove = Some(i);
                }
            });
        });
    }
    if let Some(i) = remove {
        rules.remove(i);
    }

    let mut targets = Vec::with_capacity(crate::LANGUAGES.len() + 1);
    targets.push((None, "Auto"));
    let mut scopes = Vec::with_capacity(crate::LANGUAGES.len() + 1);
    scopes.push((None, "Any language"));
    for code in crate::LANGUAGES {
        let label = language_name(code).unwrap_or(code);
        targets.push((Some(code.to_string()), label));
        scopes.push((Some(code.to_string()), label));
    }

    ui.text("Custom triggers").muted().text_sm();
    ui.row().w_fill().gap(8).children(|ui| {
        ui.text_input(&mut app.custom_cmd_phrase)
            .placeholder("Trigger phrase (e.g. take a break)")
            .w_fill();
        let phrase = app.custom_cmd_phrase.trim();
        let duplicate = rules.iter().any(|r| {
            r.phrase.eq_ignore_ascii_case(phrase) && r.language == app.custom_cmd_scope
        });
        if ui
            .button("Add")
            .aria_label("Add custom voice trigger")
            .disabled(phrase.is_empty() || duplicate || phrase.len() > 120)
            .clicked()
        {
            let action = if app.custom_cmd_switch {
                CustomAction::SwitchLanguage(app.custom_cmd_target.clone())
            } else {
                CustomAction::StopListening
            };
            rules.push(CustomCommand {
                phrase: phrase.to_string(),
                action,
                language: app.custom_cmd_scope.clone(),
            });
            app.custom_cmd_phrase.clear();
        }
    });
    ui.row().w_fill().gap(8).children(|ui| {
        ui.select(
            &mut app.custom_cmd_switch,
            &[(false, "Stop listening"), (true, "Switch language")],
        )
        .w(156.0)
        .aria_label("Custom trigger action");
        if app.custom_cmd_switch {
            ui.select(&mut app.custom_cmd_target, &targets)
                .w(140.0)
                .aria_label("Target language");
        }
        ui.select(&mut app.custom_cmd_scope, &scopes)
            .w(148.0)
            .aria_label("Language scope");
    });
}

fn draw_tools(app: &mut Cadence, ui: &mut Ui<'_>) {
    ui.scroll().w_fill().h_fill().gap(12).children(|ui| {
        let busy = app.tools.active.is_some() || app.session.is_some();
        let mut waiting = false;
        card(ui, "Rewrite text in another app", |ui| waiting = crate::rewrite::controls(app, ui));
        if waiting { return; }
        #[cfg(target_os = "macos")]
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
        card(ui, "Turn a recording into text", |ui| {
            ui.text("Supports WAV, MP3, M4A, MP4, MOV, FLAC, OGG, WebM, and MKV (non-WAV formats use afconvert or ffmpeg). Uses Cadence’s speech and the language you picked on Home.").muted();
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text_input(&mut app.tools.path).placeholder("Full path to an audio or video file").w_fill();
                if ui.button("Transcribe").disabled(busy || app.tools.path.is_empty()).clicked() {
                    app.start_tool(false);
                }
            });
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                let mut diarize = app.tools.diarize;
                if ui.switch(&mut diarize, "Identify speakers (diarization)").clicked() {
                    app.tools.diarize = diarize;
                    if diarize {
                        app.ensure_diarize_model_async();
                    }
                }
                if app.diarize_downloading {
                    ui.text("Downloading diarizer (26.5 MB)…").muted().text_sm();
                }
            });
        });
        if app.tools.active.is_some() && ui.button("Cancel job").clicked() { app.tools.cancel(); }
        if !app.tools.status.is_empty() { ui.text(&app.tools.status).muted(); }
        let selected = app.tools.selection.is_some();
        if (selected && !busy) || !app.tools.result.is_empty() {
            card(ui, "Result", |ui| {
                if selected && !busy {
                    ui.textarea(&mut app.tools.result).placeholder("The new text will appear here").multiline(5).w_fill();
                    let invalid = app.tools.result.trim().is_empty()
                        || app.tools.result.len() > crate::insert::MAX_SELECTION_BYTES
                        || app.tools.result == app.tools.source;
                    if main_button(ui, "Confirm replacement…", !invalid) {
                        app.arm_rewrite(true);
                    }
                }
                if !app.tools.result.is_empty() {
                    if !selected { ui.text(&app.tools.result).selectable(); }
                    if ui.button("Copy result").clicked() { ui.copy_text(&app.tools.result); }
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text_input(&mut app.tools.save_path).placeholder("New file path ending in .txt, .md, .srt, .vtt or .json").w_fill();
                        if ui.button("Save as new file").clicked() {
                            app.tools.status = match app.tools.export() { Ok(()) => "Saved".into(), Err(e) => format!("{e:#}") };
                        }
                    });
                    ui.text(".srt and .vtt cues align to speech when Silero VAD is installed (otherwise approximate 6–30 s segment boundaries).").muted();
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
    if let Some(active) = &app.active_note {
        return if active.stopping {
            "Finishing meeting note…".into()
        } else {
            format!(
                "Taking notes ({} segments, {} shots). Manage in Notes.",
                active.note.segments.len(),
                active.note.screenshots.len()
            )
        };
    }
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
        (_, CalibrationState::Listening { phrase, done, total, hint }) => {
            format!("{hint} (“{phrase}” · {} of {total})", done + 1)
        }
        (_, CalibrationState::NegativeSpeech { remaining_s, hint }) => {
            format!("{hint} ({remaining_s}s left)")
        }
        (_, CalibrationState::Saving) => "Training your wake-word profile locally…".into(),
        (_, CalibrationState::Verifying { phrase, score, passed }) => match (passed, score) {
            (true, Some(sc)) => format!("Verified “{phrase}” ({:.0}% match)!", sc * 100.0),
            _ => format!("Say “{phrase}” once to verify…"),
        },
        _ if app.listening() && hold => format!("Listening. Let go of {keys} to finish."),
        _ if app.listening() => format!("Listening. Press {keys} to finish."),
        _ if app.transcribing() => "Turning speech into text…".into(),
        // the note is the model download's progress while it lasts
        (EngineState::Starting, _) => app.note.as_deref().map_or_else(|| "Loading the speech model…".into(), capital),
        (EngineState::Failed(_), _) => "Dictation is off until the speech engine runs.".into(),
        _ => {
            let p = app.settings.wake_phrase.trim();
            let phrase = if p.is_empty() { "hey Cadence" } else { p };
            let wake = if app.settings.wake_word {
                format!("Say “{phrase}”, or ")
            } else {
                String::new()
            };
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
                    if app.settings.draw_enabled && can_stop {
                        let label = if app.draw_active {
                            "Stop draw".to_string()
                        } else if app.draw_session.is_empty() {
                            "Draw".to_string()
                        } else {
                            format!("Draw ({})", app.draw_session.len())
                        };
                        if ui.button(label).tooltip("Circle anything on screen while speaking").clicked() {
                            if app.draw_active { app.close_draw_overlay(); } else { app.open_draw_overlay(); }
                        }
                    }
                    if ui.button("Cancel").clicked() { app.cancel_dictation(); }
                    if can_stop && main_button(ui, "Stop", true) { app.stop_dictation(); }
                } else if app.active_note.is_some() {
                    if ui.button("Open Notes").clicked() {
                        app.refresh_audio_apps();
                        app.tab = Tab::Notes;
                    }
                    if main_button(ui, "Stop note", true) { app.stop_notetaker(); }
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
    #[cfg(target_os = "macos")]
    if (app.settings.draw_enabled
        || (app.settings.notetaker_enabled && app.settings.notetaker_auto_screenshots))
        && !crate::screen::has_screen_permission()
    {
        card(ui, "Screen capture is off for now", |ui| {
            ui.text("Allow Screen Recording so Draw and Notetaker auto-screenshots can capture your screen locally.").muted();
            if ui.button("Allow Screen Recording").clicked() {
                crate::screen::request_screen_permission();
            }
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
    let has_last = app.last.is_some();
    let has_draws = !app.last_draw_captures.is_empty();
    if !has_last && !has_draws {
        return;
    }
    let mut dismiss = false;
    let mut dismiss_draws = false;
    let mut learn = None;
    let mut cancel_edit = false;
    let mut remove_draw_id: Option<String> = None;
    let mut open_lb_idx: Option<usize> = None;
    let draw_meta: Vec<(String, Vec<u8>, Option<std::path::PathBuf>, u32, u32)> = app
        .last_draw_captures
        .iter()
        .map(|c| (c.id.clone(), c.png.clone(), c.temp_path.clone(), c.width, c.height))
        .collect();
    let mut draw_thumbs: Vec<(String, cpui::Bitmap, Vec<u8>, Option<std::path::PathBuf>)> = Vec::new();
    for (id, png, tp, _, _) in &draw_meta {
        let key = format!("draw:{id}:{}", png.len());
        if let Some(bmp) = app.cached_thumb(&key, || Some(png.clone())) {
            draw_thumbs.push((id.clone(), bmp, png.clone(), tp.clone()));
        }
    }

    let last_snapshot = app.last.clone();
    card(ui, "", |ui| {
        if let Some(last) = &last_snapshot {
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
        }
        if !draw_thumbs.is_empty() {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text(format_args!("Annotated screenshots ({})", draw_thumbs.len())).font_medium().w(Sizing::FILL);
                if ui.button("Copy all").small().clicked() {
                    let _ = crate::draw::copy_all_captures_to_clipboard(&app.last_draw_captures);
                    if let Some(first) = draw_thumbs.first() {
                        if let Some(clip) = ClipboardImage::from_png(first.2.clone()) {
                            ui.copy_image(clip);
                        }
                    }
                }
                if !has_last {
                    dismiss_draws = ui.button("Dismiss").ghost().small().clicked();
                }
            });
            ui.row().w_fill().gap(8).children(|ui| {
                for (idx, (cid, bmp, png, path)) in draw_thumbs.iter().enumerate() {
                    let (bw, bh) = bmp.size();
                    let scale = (112.0 / bw as f32).min(76.0 / bh as f32).min(1.0);
                    let (dw, dh) = ((bw as f32 * scale).max(24.0), (bh as f32 * scale).max(24.0));
                    ui.key(cid, |ui| ui.column().bg(Color::hex(INK)).rounded(10).p(6).gap(4).children(|ui| {
                        if ui.image(bmp).size(dw, dh).alt(format!("Draw screenshot {}", idx + 1)).clicked() {
                            open_lb_idx = Some(idx);
                        }
                        ui.row().gap(4).children(|ui| {
                            let copied = app.draw_copied_id.as_ref().is_some_and(|(id, at)| id == cid && at.elapsed() < Duration::from_millis(1500));
                            if ui.button(if copied { "Copied" } else { "Copy" }).small().clicked() {
                                if let Some(clip) = ClipboardImage::from_png(png.clone()) {
                                    ui.copy_image(clip);
                                }
                                let _ = crate::draw::copy_png_bytes_to_clipboard(png, path.as_deref());
                                app.draw_copied_id = Some((cid.clone(), std::time::Instant::now()));
                                ui.request_repaint_after(Duration::from_millis(1600));
                            }
                            if ui.button("Zoom").ghost().small().clicked() {
                                open_lb_idx = Some(idx);
                            }
                            if icon_button(ui, IconName::Close, "Remove screenshot", true) {
                                remove_draw_id = Some(cid.clone());
                            }
                        });
                    }));
                }
            });
        }
    });
    if let Some(idx) = open_lb_idx {
        let images = draw_meta
            .into_iter()
            .enumerate()
            .map(|(i, (id, png, path, w, h))| LightboxImage {
                key: format!("draw:{id}:{}", png.len()),
                title: format!("Draw screenshot {}", i + 1),
                caption: format!("{w} × {h} px"),
                png: Some(png),
                path,
            })
            .collect();
        app.open_lightbox(images, idx);
    }
    if let Some(id) = remove_draw_id {
        app.last_draw_captures.retain(|c| c.id != id);
        app.sync_draw_dock();
    }
    if dismiss || dismiss_draws {
        crate::draw::discard_captures(&mut app.last_draw_captures);
        app.sync_draw_dock();
    }
    if dismiss { app.last = None; }
    if dismiss || cancel_edit { app.correction_edit = None; }
    if let (Some((from, to)), Some(last)) = (learn, &last_snapshot) {
        let _ = last;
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
        screen_and_notes_settings(app, ui, &mut next);
        if ui.button(if app.advanced { "Hide advanced settings" } else { "Show advanced settings" }).w_fill().clicked() {
            app.advanced = !app.advanced;
        }
        if app.advanced {
            advanced_settings(app, ui, &mut next);
        }
        if next != app.settings {
            let enabling_diarize = next.notetaker_diarize && !app.settings.notetaker_diarize;
            app.apply(next);
            if enabling_diarize {
                app.ensure_diarize_model_async();
            }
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
        next.profiles.retain(|id, style| {
            let mut keep = true;
            ui.key(id, |ui| setting(ui, id, "", |ui| {
                ui.select(style, &styles).w(CONTROL_WIDTH - 40.0).aria_label(format_args!("Writing style in {id}"));
                keep = !icon_button(ui, IconName::Close, &format!("Remove {id}"), true);
            }));
            keep
        });
        ui.row().w_fill().gap(8).children(|ui| {
            let placeholder = if cfg!(target_os = "macos") {
                "A different style for one app, e.g. com.apple.Notes"
            } else if cfg!(windows) {
                "A different style for one app, e.g. Code.exe"
            } else {
                "A different style for one app, e.g. slack"
            };
            ui.text_input(&mut app.profile_id).placeholder(placeholder).w_fill();
            let id = app.profile_id.trim();
            if ui.button("Add").aria_label("Add a style for this app").disabled(id.is_empty() || id.len() > 255 || id.contains(char::is_whitespace)).clicked() {
                next.profiles.entry(id.into()).or_insert(next.style);
                app.profile_id.clear();
            }
        });
        toggle(ui, "Fix days and times", "Experimental. “Meet at two, actually three” becomes “meet at three”.", &mut next.correct_times);
        toggle(ui, "Remove fillers", "Pick English as your language to use this.", &mut next.remove_fillers);
        toggle(ui, "Remove false starts", "Pick English as your language. Snippets and replacements are left alone.", &mut next.remove_restarts);
        toggle(ui, "Clipboard in snippets", "Lets your snippets include what you last copied.", &mut next.allow_clipboard_snippets);
    });
    card(ui, "Hands-free", |ui| {
        let phrase = {
            let p = next.wake_phrase.trim();
            if p.is_empty() { "hey cadence" } else { p }
        };
        let listen_title = format!("Listen for “{phrase}”");
        toggle(ui, &listen_title, "Keeps the microphone open (bundled ONNX default or your custom 60s enrolled phrase).", &mut next.wake_word);
        setting(ui, "Custom wake phrase", "Set any phrase, then enroll your voice in 60s.", |ui| {
            ui.text_input(&mut next.wake_phrase)
                .placeholder("hey cadence")
                .w(CONTROL_WIDTH);
        });
        let (status, busy) = match &app.calibration {
            CalibrationState::Idle if app.wake_calibrated => (format!("Enrolled ({ENROLL_TAKES} takes + room calibration)."), false),
            CalibrationState::Idle => ("Defaults to bundled “hey cadence”. Enroll in 60s for your voice or a custom phrase.".into(), false),
            CalibrationState::Preparing => ("Getting the voice files ready…".into(), true),
            CalibrationState::Listening { phrase, done, total, .. } => (format!("Step 1/3 · Say “{phrase}” ({} of {total})…", done + 1), true),
            CalibrationState::NegativeSpeech { remaining_s, .. } => (format!("Step 2/3 · Speak normally / pause ({remaining_s}s left)…"), true),
            CalibrationState::Saving => ("Training personal wake classifier locally…".into(), false),
            CalibrationState::Verifying { phrase, passed, .. } => {
                let s = if *passed { format!("Verified “{phrase}”!") } else { format!("Step 3/3 · Say “{phrase}” once to verify…") };
                (s, true)
            }
        };
        setting(ui, "60s voice enrollment", &status, |ui| {
            if busy {
                if ui.button("Cancel").small().aria_label("Cancel voice setup").clicked() { app.cancel_calibration(); }
            } else if app.calibration == CalibrationState::Idle {
                if ui.button(if app.wake_calibrated { "Redo (60s)" } else { "Enroll (60s)" }).small().aria_label("Enroll wake phrase in 60 seconds").clicked() { app.start_calibration(); }
                if app.wake_calibrated && ui.button("Clear").ghost().small().aria_label("Clear your voice profile").clicked() { app.clear_calibration(); }
            }
        });
        toggle(ui, "Voice commands", "Only switches language or turns off wake listening.", &mut next.commands);
        if next.commands {
            custom_triggers(app, ui, &mut next.custom_commands);
        }
    });
    card(ui, "Sound and startup", |ui| {
        toggle(ui, "Sound cues", "", &mut next.sound_cues);
        choice(ui, "While you dictate, music", "", &mut next.media_action, &[
            (MediaAction::Keep, "Keeps playing"), (MediaAction::Duck, "Gets quieter"), (MediaAction::Pause, "Pauses")]);
        toggle(ui, "Open at login", "", &mut next.launch_at_login);
        choice(ui, "Free memory after", "Unloads the speech model while you’re not using it.", &mut next.engine_idle_sleep_secs, &[
            (0, "Never"), (120, "2 minutes"), (300, "5 minutes"), (900, "15 minutes")]);
        toggle(ui, "Whisper Mode", "Lowers voice-detection threshold and boosts soft speech across all engines.", &mut next.whisper_mode);
    });
    card(ui, "Privacy blacklist", |ui| {
        toggle(
            ui,
            "Pause automatically in private apps",
            "Skips history & notes logging, pauses “hey Cadence”, and blocks AI/BYOK rewrites in password managers and blacklisted apps.",
            &mut next.privacy_blacklist_enabled,
        );
        if next.privacy_blacklist_enabled {
            toggle(
                ui,
                "Detect private browser windows",
                "Also matches Incognito, Private Browsing, and InPrivate window titles.",
                &mut next.privacy_block_private_windows,
            );
            if let Some(ref paused_app) = app.privacy_paused_app {
                ui.text(format_args!("Privacy pause active for {paused_app}."))
                    .muted()
                    .text_sm();
            }
            next.privacy_blacklist.retain(|entry| {
                let mut keep = true;
                ui.key(entry, |ui| setting(ui, entry, "Custom rule", |ui| {
                    keep = !icon_button(ui, IconName::Close, &format!("Remove {entry} from privacy blacklist"), true);
                }));
                keep
            });
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text_input(&mut app.privacy_input)
                    .placeholder("App name, bundle ID, or window keyword (e.g. Bitwarden)")
                    .w_fill();
                let entry = app.privacy_input.trim();
                let duplicate = next.privacy_blacklist.iter().any(|x| x.eq_ignore_ascii_case(entry));
                if ui.button("Add")
                    .aria_label("Add app to privacy blacklist")
                    .disabled(entry.is_empty() || duplicate || entry.len() > 120)
                    .clicked()
                {
                    next.privacy_blacklist.push(entry.to_string());
                    app.privacy_input.clear();
                }
            });
        }
    });
    card(ui, "Updates", |ui| {
        let ver = env!("CARGO_PKG_VERSION");
        let status_text = match &app.update_state {
            crate::updater::UpdateState::Idle => format!("Version {ver}. Checks only on request or if opted in."),
            crate::updater::UpdateState::Checking => "Checking GitHub Releases…".into(),
            crate::updater::UpdateState::UpToDate(latest) => format!("Up to date (v{ver}, latest v{latest})."),
            crate::updater::UpdateState::Available(info) => {
                format!("Update {} available ({:.1} MB, SHA-256 verified).", info.tag, info.asset.size as f64 / 1_000_000.0)
            }
            crate::updater::UpdateState::Downloading(pct) => {
                format!("Downloading verified installer… {:.0}%", pct * 100.0)
            }
            crate::updater::UpdateState::Downloaded(path) => {
                format!("Verified & saved to {}", path.file_name().and_then(|s| s.to_str()).unwrap_or("installer"))
            }
            crate::updater::UpdateState::Error(e) => format!("Update check failed: {e}"),
        };
        setting(ui, "Cadence updates", &status_text, |ui| match &app.update_state {
            crate::updater::UpdateState::Available(_) => {
                if ui.button("Download & install").small().clicked() {
                    app.install_update();
                }
            }
            crate::updater::UpdateState::Downloaded(_) => {
                if ui.button("Open installer").small().clicked() {
                    app.open_downloaded_update();
                }
            }
            crate::updater::UpdateState::Checking | crate::updater::UpdateState::Downloading(_) => {}
            _ => {
                if ui.button("Check now").small().clicked() {
                    app.check_for_updates();
                }
            }
        });
        toggle(
            ui,
            "Check automatically on launch",
            "Off by default so Cadence stays offline until you opt in.",
            &mut next.auto_check_updates,
        );
    });
    card(ui, "Other apps and agents", |ui| {
        toggle(ui, "Let other apps control Cadence", "Applies to every app and agent running under your account.", &mut next.ipc_enabled);
        if next.ipc_enabled {
            toggle(ui, "Start the microphone", "", &mut next.allow_agent_mic_trigger);
            toggle(ui, "Insert text", "", &mut next.allow_external_insert);
            toggle(ui, "Read history", "", &mut next.allow_history_read);
            toggle(ui, "Read meeting notes & screenshots", "", &mut next.allow_notes_read);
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

                if !entry.attachments.is_empty() {
                    let mut thumbs: Vec<(String, cpui::Bitmap, std::path::PathBuf)> = Vec::new();
                    if let Some(store) = &app.history {
                        let paths: Vec<std::path::PathBuf> = {
                            let g = store.lock().unwrap();
                            entry.attachments.iter().filter_map(|rel| g.attachment_path(rel).ok()).collect()
                        };
                        for path in paths {
                            let key = format!("hist:{id}:{}", path.display());
                            if let Some(bmp) = app.cached_thumb(&key, || std::fs::read(&path).ok()) {
                                thumbs.push((key, bmp, path));
                            }
                        }
                    }
                    if !thumbs.is_empty() {
                        let mut zoom_idx: Option<usize> = None;
                        ui.row().w_fill().gap(6).children(|ui| {
                            for (i, (key, bmp, path)) in thumbs.iter().enumerate() {
                                let (bw, bh) = bmp.size();
                                let sc = (84.0 / bw as f32).min(56.0 / bh as f32).min(1.0);
                                let (dw, dh) = ((bw as f32 * sc).max(20.0), (bh as f32 * sc).max(20.0));
                                ui.key(key, |ui| ui.column().bg(Color::hex(INK)).rounded(8).p(4).gap(4).children(|ui| {
                                    if ui.image(bmp).size(dw, dh).alt(format!("Attachment {}", i + 1)).clicked() {
                                        zoom_idx = Some(i);
                                    }
                                    ui.row().gap(4).children(|ui| {
                                        if ui.button("Zoom").ghost().small().clicked() {
                                            zoom_idx = Some(i);
                                        }
                                        if ui.button("Copy").ghost().small().clicked() {
                                            if let Ok(bytes) = std::fs::read(path) {
                                                if let Some(clip) = ClipboardImage::from_png(bytes.clone()) {
                                                    ui.copy_image(clip);
                                                }
                                                let _ = crate::draw::copy_png_bytes_to_clipboard(&bytes, Some(path));
                                            }
                                        }
                                    });
                                }));
                            }
                        });
                        if let Some(idx) = zoom_idx {
                            let images = thumbs.into_iter().enumerate().map(|(i, (key, bmp, path))| {
                                let (w, h) = bmp.size();
                                LightboxImage {
                                    key,
                                    title: format!("Dictation screenshot {}", i + 1),
                                    caption: format!("{w} × {h} px"),
                                    png: None,
                                    path: Some(path),
                                }
                            }).collect();
                            app.open_lightbox(images, idx);
                        }
                    }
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

fn screen_and_notes_settings(app: &mut Cadence, ui: &mut Ui<'_>, next: &mut crate::Settings) {
    card(ui, "Screen & Notes", |ui| {
        toggle(
            ui,
            "Draw while speaking",
            "Circle anything on screen during dictation to attach annotated screenshots.",
            &mut next.draw_enabled,
        );
        if next.draw_enabled {
            let capturing = app.capturing_draw_hotkey;
            let draw_keys = hotkey::display(&app.settings.draw_hotkey)
                .split(' ')
                .map(capital)
                .collect::<Vec<_>>()
                .join(" ");
            setting(
                ui,
                "Draw shortcut",
                if capturing { "Press the new keys now." } else { "" },
                |ui| {
                    if capturing {
                        if ui.button("Cancel").small().clicked() {
                            app.capturing_draw_hotkey = false;
                        }
                    } else {
                        ui.text(draw_keys).font_medium();
                        if ui
                            .button("Change")
                            .disabled(app.session.is_some())
                            .small()
                            .aria_label("Change the Draw shortcut")
                            .clicked()
                        {
                            app.save_error = None;
                            app.capturing_draw_hotkey = true;
                        }
                    }
                },
            );
            if let Some(err) = &app.draw_hotkey_error {
                error(ui, err);
            }
            let colors = DrawColor::ALL.map(|c| (c, c.label()));
            choice(ui, "Pen color", "", &mut app.draw_color, &colors);
        }
        toggle(
            ui,
            "Meeting Notetaker",
            "Record continuous local transcripts with automatic slide screenshots in Notes.",
            &mut next.notetaker_enabled,
        );
        if next.notetaker_enabled {
            let modes = crate::system_audio::NotetakerAudioMode::ALL.map(|m| (m, m.label()));
            choice(
                ui,
                "Notetaker audio",
                "Record mic only, mic + device/browser audio (Me vs Remote), or device/browser audio only (no mic).",
                &mut next.notetaker_audio_mode,
                &modes,
            );
            next.notetaker_system_audio = next.notetaker_audio_mode.uses_system();
            if next.notetaker_audio_mode.uses_system() {
                let src = if next.notetaker_audio_apps.is_empty() {
                    "All device audio".to_string()
                } else {
                    next.notetaker_audio_apps
                        .iter()
                        .map(|id| crate::system_audio::app_display_info(id).0)
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                ui.text(format_args!("Source: {src} (choose specific browsers in the Notes tab)."))
                    .muted()
                    .text_sm();
            }
            toggle(
                ui,
                "Identify speakers (diarization)",
                "Labels Speaker 1/2 (or Remote 1/2 in Mic + Device mode) locally with a 26.5 MB WeSpeaker ONNX model (CC-BY-4.0).",
                &mut next.notetaker_diarize,
            );
            toggle(
                ui,
                "Auto-capture screenshots",
                "Captures your screen only when slides or shared views meaningfully change.",
                &mut next.notetaker_auto_screenshots,
            );
            if next.notetaker_auto_screenshots {
                let opts = CaptureSensitivity::ALL.map(|s| (s, s.label()));
                choice(ui, "Capture sensitivity", "", &mut next.notetaker_sensitivity, &opts);
            }
        }
    });
}

fn draw_lightbox(app: &mut Cadence, ui: &mut Ui<'_>) {
    if ui.key_pressed(cpui::Key::Escape) {
        app.close_lightbox();
        return;
    }
    if ui.key_pressed(cpui::Key::Left) {
        if let Some(lb) = &mut app.lightbox {
            if lb.index > 0 {
                lb.index -= 1;
            }
        }
    }
    if ui.key_pressed(cpui::Key::Right) {
        if let Some(lb) = &mut app.lightbox {
            if lb.index + 1 < lb.images.len() {
                lb.index += 1;
            }
        }
    }

    let Some(lb) = app.lightbox.clone() else {
        return;
    };
    let total = lb.images.len();
    let idx = lb.index.min(total.saturating_sub(1));
    let item = lb.images[idx].clone();
    let bmp = app.cached_thumb(&item.key, || {
        item.png
            .clone()
            .or_else(|| item.path.as_ref().and_then(|p| std::fs::read(p).ok()))
    });

    card(ui, &item.title, |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(format_args!("{} ({} of {})", item.caption, idx + 1, total))
                .muted()
                .text_sm()
                .w(Sizing::FILL);
            if ui.button("Prev").disabled(idx == 0).small().clicked() {
                if let Some(lb) = &mut app.lightbox {
                    lb.index = idx.saturating_sub(1);
                }
            }
            if ui.button("Next").disabled(idx + 1 >= total).small().clicked() {
                if let Some(lb) = &mut app.lightbox {
                    lb.index = (idx + 1).min(total - 1);
                }
            }
            if ui.button("Copy image").small().clicked() {
                let bytes = item
                    .png
                    .clone()
                    .or_else(|| item.path.as_ref().and_then(|p| std::fs::read(p).ok()));
                if let Some(png) = bytes {
                    if let Some(clip) = ClipboardImage::from_png(png.clone()) {
                        ui.copy_image(clip);
                    }
                    let _ = crate::draw::copy_png_bytes_to_clipboard(&png, item.path.as_deref());
                }
            }
            if main_button(ui, "Close", true) {
                app.close_lightbox();
            }
        });
        if let Some(bmp) = &bmp {
            let (bw, bh) = bmp.size();
            let (ww, wh) = ui.window_size();
            let max_w = (ww - 72.0).max(320.0);
            let max_h = (wh - 220.0).max(240.0);
            let scale = (max_w / bw as f32).min(max_h / bh as f32).min(1.0);
            let (dw, dh) = ((bw as f32 * scale).max(64.0), (bh as f32 * scale).max(64.0));
            ui.column().w_fill().bg(Color::hex(INK)).rounded(12).p(8).items_center().children(|ui| {
                ui.image(bmp).size(dw, dh).alt(&item.title);
            });
        } else {
            ui.text("Screenshot file is unavailable.").muted();
        }
    });
}

fn draw_notes(app: &mut Cadence, ui: &mut Ui<'_>) {
    let t = ui.theme();
    let busy_other = app.session.is_some() || app.switching || app.calibration != CalibrationState::Idle;

    if let Some(active) = &app.active_note {
        let elapsed = active.started.elapsed().as_secs();
        let segs = active.note.segments.len();
        let shots = active.note.screenshots.len();
        let auto_on = active.note.auto_screenshots;
        let stopping = active.stopping;
        card(ui, "", |ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.canvas(8.0, 8.0).paint(move |p| p.rounded(Rect::new(0.0, 0.0, 8.0, 8.0), 4.0, t.accent));
                ui.text(if stopping {
                    "Finishing note…".to_string()
                } else {
                    format!("Recording note · {:02}:{:02} · {segs} segments · {shots} shots", elapsed / 60, elapsed % 60)
                })
                .font_medium()
                .w(Sizing::FILL);
                if !stopping {
                    if ui.button("Snap screenshot").small().clicked() {
                        app.snap_notetaker_screenshot();
                    }
                    if ui.button(if auto_on { "Pause auto" } else { "Resume auto" }).small().clicked() {
                        app.toggle_notetaker_auto_shots();
                    }
                    if ui.button("Cancel").ghost().small().clicked() {
                        app.cancel_notetaker();
                    }
                    if main_button(ui, "Stop", true) {
                        app.stop_notetaker();
                    }
                }
            });
        });
        if !stopping {
            ui.request_repaint_after(Duration::from_millis(1000));
        }
    } else {
        card(ui, "", |ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                let can_start = !busy_other && app.can_start(app.settings.language.as_deref()).is_ok();
                if main_button(ui, "Start Notetaker", can_start) {
                    if !app.settings.notetaker_enabled {
                        let mut next = app.settings.clone();
                        next.notetaker_enabled = true;
                        app.apply(next);
                    }
                    app.start_notetaker();
                }
                let mut auto = app.settings.notetaker_auto_screenshots;
                if ui.switch(&mut auto, "Auto-screenshots").clicked() {
                    let mut next = app.settings.clone();
                    next.notetaker_auto_screenshots = auto;
                    app.apply(next);
                }
                let mut diarize = app.settings.notetaker_diarize;
                if ui.switch(&mut diarize, "Identify speakers").clicked() {
                    let mut next = app.settings.clone();
                    next.notetaker_diarize = diarize;
                    app.apply(next);
                    if diarize {
                        app.ensure_diarize_model_async();
                    }
                }
                ui.spacer();
                let (n_count, s_count, bytes) = app.note_disk_usage;
                if n_count > 0 {
                    ui.text(format_args!("{n_count} notes · {s_count} shots · {:.1} MB", bytes as f64 / 1_000_000.0))
                        .muted()
                        .text_sm();
                    if ui.button("Clear all").ghost().small().clicked() {
                        app.clear_all_notes();
                    }
                }
            });
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.text("Audio:").muted().text_sm();
                for mode in crate::system_audio::NotetakerAudioMode::ALL {
                    let selected = app.settings.notetaker_audio_mode == mode;
                    let clicked = if selected {
                        ui.button(mode.label()).primary().small().clicked()
                    } else {
                        ui.button(mode.label()).ghost().small().clicked()
                    };
                    if clicked && !selected {
                        let mut next = app.settings.clone();
                        next.notetaker_audio_mode = mode;
                        next.notetaker_system_audio = mode.uses_system();
                        app.apply(next);
                        if mode.uses_system() {
                            app.refresh_audio_apps();
                        }
                    }
                }
            });
            if app.settings.notetaker_audio_mode.uses_system() {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text("Source:").muted().text_sm();
                    let all_selected = app.settings.notetaker_audio_apps.is_empty();
                    let all_clicked = if all_selected {
                        ui.button("All device audio").primary().small().clicked()
                    } else {
                        ui.button("All device audio").ghost().small().clicked()
                    };
                    if all_clicked && !all_selected {
                        let mut next = app.settings.clone();
                        next.notetaker_audio_apps.clear();
                        app.apply(next);
                    }
                    if crate::system_audio::supports_app_audio_capture() {
                        for src in app.audio_apps.clone() {
                            let selected = app
                                .settings
                                .notetaker_audio_apps
                                .iter()
                                .any(|id| id.eq_ignore_ascii_case(&src.id));
                            let chip_label = if src.is_playing {
                                format!("{} (playing)", src.label)
                            } else {
                                src.label.clone()
                            };
                            let clicked = if selected {
                                ui.button(&chip_label).primary().small().clicked()
                            } else {
                                ui.button(&chip_label).ghost().small().clicked()
                            };
                            if clicked {
                                let mut next = app.settings.clone();
                                if selected {
                                    next.notetaker_audio_apps
                                        .retain(|id| !id.eq_ignore_ascii_case(&src.id));
                                } else {
                                    next.notetaker_audio_apps.push(src.id.clone());
                                }
                                app.apply(next);
                            }
                        }
                        // Also show any saved app IDs that are not currently running so the user can remove them.
                        let saved_offline: Vec<String> = app
                            .settings
                            .notetaker_audio_apps
                            .iter()
                            .filter(|id| {
                                !app.audio_apps
                                    .iter()
                                    .any(|src| src.id.eq_ignore_ascii_case(id))
                            })
                            .cloned()
                            .collect();
                        for id in saved_offline {
                            let lbl = format!("{} (closed)", crate::system_audio::app_display_info(&id).0);
                            if ui.button(&lbl).primary().small().clicked() {
                                let mut next = app.settings.clone();
                                next.notetaker_audio_apps
                                    .retain(|cur| !cur.eq_ignore_ascii_case(&id));
                                app.apply(next);
                            }
                        }
                        if ui.button("Refresh").ghost().small().clicked() {
                            app.refresh_audio_apps();
                        }
                    }
                });
                if crate::system_audio::supports_app_audio_capture() && app.audio_apps.is_empty() {
                    ui.text("Play audio in a browser (Chrome, Safari, Arc, Firefox...) and click Refresh to capture it individually.")
                        .muted()
                        .text_sm();
                }
                let hint = match app.settings.notetaker_audio_mode {
                    crate::system_audio::NotetakerAudioMode::SystemOnly => {
                        "Recording device/browser audio locally — microphone stays off. Remind participants before recording a call."
                    }
                    _ => {
                        "Recording Mic + device/browser audio locally (Me vs Remote). Remind meeting participants before recording."
                    }
                };
                ui.text(hint).muted().text_sm();
            }
            ui.text_input(&mut app.note_query)
                .placeholder("Search notes, transcripts, and thoughts")
                .icon(IconName::Search)
                .clearable()
                .w_fill();
        });
    }

    if let Some(status) = &app.note_status {
        ui.text(status).muted().text_sm();
    }

    let selected_id = app.selected_note_id.clone();
    let current_note: Option<NoteSession> = selected_id.as_deref().and_then(|sid| {
        if let Some(active) = &app.active_note {
            if active.note.id == sid {
                return Some(active.note.clone());
            }
        }
        app.note_store
            .as_ref()
            .and_then(|s| s.lock().unwrap().get(sid).cloned())
    });

    if let Some(note) = current_note {
        draw_note_detail(app, ui, note);
        return;
    }

    let notes: Vec<NoteSession> = app
        .note_store
        .as_ref()
        .map(|s| {
            s.lock()
                .unwrap()
                .list(&app.note_query, 100)
                .into_iter()
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
        if notes.is_empty() {
            card(ui, "", |ui| {
                ui.text(if !app.note_query.trim().is_empty() {
                    "No notes match that search."
                } else {
                    "No meeting notes yet. Choose Start Notetaker to record timestamped transcripts with automatic screenshots."
                })
                .muted();
            });
            return;
        }
        for n in &notes {
            let nid = n.id.clone();
            ui.key(&nid, |ui| {
                card(ui, "", |ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.column().w(Sizing::FILL).gap(2).children(|ui| {
                            ui.text(if n.title.trim().is_empty() { "Untitled note" } else { &n.title }).font_medium();
                            ui.text(format_args!(
                                "{} · {} · {} segments · {} screenshots",
                                format_timestamp_ms(n.created_at_ms),
                                format_offset(n.duration_s),
                                n.segments.len(),
                                n.screenshots.len()
                            ))
                            .muted()
                            .text_sm();
                        });
                        if ui.button("Open").small().clicked() {
                            app.selected_note_id = Some(nid.clone());
                            app.note_edit_id = None;
                        }
                        if icon_button(ui, IconName::Trash, "Delete note", true) {
                            app.delete_note(&nid);
                        }
                    });
                    let preview = n.full_transcript();
                    if !preview.is_empty() {
                        let snippet: String = preview.chars().take(160).collect();
                        ui.text(if preview.len() > 160 { format!("{snippet}…") } else { snippet }).muted().text_sm();
                    }
                });
            });
        }
    });
}

fn draw_note_detail(app: &mut Cadence, ui: &mut Ui<'_>, mut note: NoteSession) {
    let is_active = app.active_note.as_ref().is_some_and(|a| a.note.id == note.id);
    if app.note_edit_id.as_deref() != Some(note.id.as_str()) {
        app.note_edit_id = Some(note.id.clone());
        app.note_edit_title = note.title.clone();
        app.note_edit_thoughts = note.my_thoughts.clone();
    }

    card(ui, "", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("← Notes").small().clicked() {
                app.selected_note_id = None;
                app.note_edit_id = None;
                return;
            }
            ui.text_input(&mut app.note_edit_title).placeholder("Note title").w(Sizing::FILL);
            if !is_active {
                if ui.button("Copy Markdown").small().clicked() {
                    ui.copy_text(to_markdown(&note, None));
                    app.note_status = Some("Markdown copied to clipboard.".into());
                }
                #[cfg(target_os = "macos")]
                if ui
                    .button(if app.note_summarizing.is_some() { "Summarizing…" } else { "Summarize locally" })
                    .disabled(app.note_summarizing.is_some() || !crate::engine::apple_speech_available())
                    .small()
                    .clicked()
                {
                    app.summarize_note_locally(&note);
                }
                if icon_button(ui, IconName::Trash, "Delete note", true) {
                    app.delete_note(&note.id);
                    app.note_edit_id = None;
                    return;
                }
            }
        });
        if app.note_edit_title != note.title {
            note.title = app.note_edit_title.clone();
            if let Some(active) = &mut app.active_note {
                if active.note.id == note.id {
                    active.note.title = note.title.clone();
                }
            }
            app.save_note_edits(note.clone());
        }
        ui.text(format_args!(
            "{} · {} · {} · {} segments · {} screenshots",
            format_timestamp_ms(note.created_at_ms),
            format_offset(note.duration_s),
            engine_name(&note.engine),
            note.segments.len(),
            note.screenshots.len()
        ))
        .muted()
        .text_sm();
        if !is_active {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut app.note_export_path)
                    .placeholder("Export path ending in .md (e.g. /Users/.../meeting.md)")
                    .w_fill();
                if ui.button("Export .md").small().disabled(app.note_export_path.trim().is_empty()).clicked() {
                    let out = std::path::PathBuf::from(app.note_export_path.trim());
                    let res = app.note_store.as_ref().map(|s| {
                        let g = s.lock().unwrap();
                        export_markdown(&note, &g, &out)
                    });
                    match res {
                        Some(Ok(())) => app.note_status = Some("Exported Markdown and screenshots.".into()),
                        Some(Err(e)) => app.note_status = Some(format!("{e:#}")),
                        None => {}
                    }
                }
            });
        }
        let subtabs = Theme { surface: Color::hex(0x43362a), ..ui.theme() };
        ui.with_theme(subtabs, |ui| {
            ui.tabs(
                &mut app.note_subtab,
                &[
                    (NoteSubtab::Transcript, "Transcript"),
                    (NoteSubtab::Thoughts, "My thoughts"),
                    (NoteSubtab::Gallery, "Screenshots"),
                ],
            );
        });
    });

    if let Some(summary) = note.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        card(ui, "Local Summary", |ui| {
            ui.text(summary).selectable();
        });
    }

    match app.note_subtab {
        NoteSubtab::Thoughts => {
            card(ui, "My thoughts", |ui| {
                ui.text("Private notes saved locally alongside the transcript and screenshots.").muted().text_sm();
                ui.textarea(&mut app.note_edit_thoughts)
                    .placeholder("Write action items, takeaways, or follow-ups…")
                    .multiline(10)
                    .w_fill();
            });
            if app.note_edit_thoughts != note.my_thoughts {
                note.my_thoughts = app.note_edit_thoughts.clone();
                if let Some(active) = &mut app.active_note {
                    if active.note.id == note.id {
                        active.note.my_thoughts = note.my_thoughts.clone();
                    }
                }
                app.save_note_edits(note);
            }
        }
        NoteSubtab::Transcript => {
            ui.text_input(&mut app.note_transcript_query)
                .placeholder("Filter transcript…")
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            let filter_q = app.note_transcript_query.trim().to_lowercase();
            let shot_paths: std::collections::HashMap<String, std::path::PathBuf> = app
                .note_store
                .as_ref()
                .map(|s| {
                    let g = s.lock().unwrap();
                    note.screenshots
                        .iter()
                        .filter_map(|sh| g.shot_path(&note.id, &sh.file).ok().map(|p| (sh.id.clone(), p)))
                        .collect()
                })
                .unwrap_or_default();
            let timeline = align_timeline(&note);
            let mut open_shot_id: Option<String> = None;
            let mut remove_shot_id: Option<String> = None;

            // Pre-decode cached bitmaps before entering scroll children to keep borrow checker happy.
            let mut shot_bmps: std::collections::HashMap<String, (cpui::Bitmap, std::path::PathBuf)> =
                std::collections::HashMap::new();
            for sh in &note.screenshots {
                if let Some(path) = shot_paths.get(&sh.id) {
                    let key = format!("note:{}:{}", note.id, sh.id);
                    if let Some(bmp) = app.cached_thumb(&key, || std::fs::read(path).ok()) {
                        shot_bmps.insert(sh.id.clone(), (bmp, path.clone()));
                    }
                }
            }

            ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
                if timeline.is_empty() {
                    card(ui, "", |ui| {
                        ui.text("Speak to stream transcript segments here; screenshots appear inline beneath the moment they were captured.").muted();
                    });
                    return;
                }
                for item in &timeline {
                    match item {
                        TimelineItem::OrphanShot(sh) => {
                            if !filter_q.is_empty() {
                                continue;
                            }
                            if let Some((bmp, path)) = shot_bmps.get(&sh.id) {
                                render_note_shot_card(ui, sh, bmp, path, &mut open_shot_id, &mut remove_shot_id);
                            }
                        }
                        TimelineItem::Segment(seg, shots) => {
                            if !filter_q.is_empty() && !seg.text.to_lowercase().contains(&filter_q) {
                                continue;
                            }
                            ui.key(("seg", seg.id), |ui| {
                                card(ui, "", |ui| {
                                    ui.row().w_fill().gap(8).children(|ui| {
                                        ui.badge(format_offset(seg.offset_s)).primary();
                                        if let Some(sp) = seg.speaker {
                                            ui.badge(sp.label());
                                        }
                                        ui.text(&seg.text).selectable().w(Sizing::FILL);
                                    });
                                    for sh in shots {
                                        if let Some((bmp, path)) = shot_bmps.get(&sh.id) {
                                            render_note_shot_card(ui, sh, bmp, path, &mut open_shot_id, &mut remove_shot_id);
                                        }
                                    }
                                });
                            });
                        }
                    }
                }
            });

            if let Some(sid) = open_shot_id {
                let idx = note.screenshots.iter().position(|s| s.id == sid).unwrap_or(0);
                let images = note
                    .screenshots
                    .iter()
                    .map(|sh| LightboxImage {
                        key: format!("note:{}:{}", note.id, sh.id),
                        title: format!("Screenshot at {}", format_offset(sh.offset_s)),
                        caption: format!(
                            "{} · {} × {} px",
                            if sh.trigger == ShotTrigger::Auto { "Auto-captured" } else { "Manual snap" },
                            sh.width,
                            sh.height
                        ),
                        png: None,
                        path: shot_paths.get(&sh.id).cloned(),
                    })
                    .collect();
                app.open_lightbox(images, idx);
            }
            if let Some(sid) = remove_shot_id {
                app.remove_note_shot(&note.id, &sid);
            }
        }
        NoteSubtab::Gallery => {
            let shot_paths: std::collections::HashMap<String, std::path::PathBuf> = app
                .note_store
                .as_ref()
                .map(|s| {
                    let g = s.lock().unwrap();
                    note.screenshots
                        .iter()
                        .filter_map(|sh| g.shot_path(&note.id, &sh.file).ok().map(|p| (sh.id.clone(), p)))
                        .collect()
                })
                .unwrap_or_default();
            let mut shot_bmps: std::collections::HashMap<String, (cpui::Bitmap, std::path::PathBuf)> =
                std::collections::HashMap::new();
            for sh in &note.screenshots {
                if let Some(path) = shot_paths.get(&sh.id) {
                    let key = format!("note:{}:{}", note.id, sh.id);
                    if let Some(bmp) = app.cached_thumb(&key, || std::fs::read(path).ok()) {
                        shot_bmps.insert(sh.id.clone(), (bmp, path.clone()));
                    }
                }
            }
            let mut open_shot_id: Option<String> = None;
            let mut remove_shot_id: Option<String> = None;

            ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
                if note.screenshots.is_empty() {
                    card(ui, "", |ui| {
                        ui.text("No screenshots captured in this note yet.").muted();
                    });
                    return;
                }
                for sh in &note.screenshots {
                    if let Some((bmp, path)) = shot_bmps.get(&sh.id) {
                        ui.key(("gal", &sh.id), |ui| {
                            card(ui, "", |ui| {
                                render_note_shot_card(ui, sh, bmp, path, &mut open_shot_id, &mut remove_shot_id);
                            });
                        });
                    }
                }
            });

            if let Some(sid) = open_shot_id {
                let idx = note.screenshots.iter().position(|s| s.id == sid).unwrap_or(0);
                let images = note
                    .screenshots
                    .iter()
                    .map(|sh| LightboxImage {
                        key: format!("note:{}:{}", note.id, sh.id),
                        title: format!("Screenshot at {}", format_offset(sh.offset_s)),
                        caption: format!(
                            "{} · {} × {} px",
                            if sh.trigger == ShotTrigger::Auto { "Auto-captured" } else { "Manual snap" },
                            sh.width,
                            sh.height
                        ),
                        png: None,
                        path: shot_paths.get(&sh.id).cloned(),
                    })
                    .collect();
                app.open_lightbox(images, idx);
            }
            if let Some(sid) = remove_shot_id {
                app.remove_note_shot(&note.id, &sid);
            }
        }
    }
}

fn render_note_shot_card(
    ui: &mut Ui<'_>,
    sh: &crate::notetaker::NoteShot,
    bmp: &cpui::Bitmap,
    path: &std::path::Path,
    open_shot_id: &mut Option<String>,
    remove_shot_id: &mut Option<String>,
) {
    let (bw, bh) = bmp.size();
    let sc = (440.0 / bw as f32).min(210.0 / bh as f32).min(1.0);
    let (dw, dh) = ((bw as f32 * sc).max(40.0), (bh as f32 * sc).max(40.0));
    ui.column().w_fill().bg(Color::hex(INK)).rounded(12).p(8).gap(6).children(|ui| {
        if ui.image(bmp).size(dw, dh).alt(format!("Screenshot at {}", format_offset(sh.offset_s))).clicked() {
            *open_shot_id = Some(sh.id.clone());
        }
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            ui.text(format_args!(
                "{} · {}",
                format_offset(sh.offset_s),
                if sh.trigger == ShotTrigger::Auto { "Auto" } else { "Manual" }
            ))
            .muted()
            .text_sm()
            .w(Sizing::FILL);
            if ui.button("Zoom").small().clicked() {
                *open_shot_id = Some(sh.id.clone());
            }
            if ui.button("Copy").small().clicked() {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Some(clip) = ClipboardImage::from_png(bytes.clone()) {
                        ui.copy_image(clip);
                    }
                    let _ = crate::draw::copy_png_bytes_to_clipboard(&bytes, Some(path));
                }
            }
            if icon_button(ui, IconName::Trash, "Remove screenshot", true) {
                *remove_shot_id = Some(sh.id.clone());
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
        use crate::{Last, LightboxState};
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
        let sample_png = crate::screen::RgbaImage::new(32, 20, [255, 207, 153, 255].repeat(32 * 20))
            .unwrap()
            .to_png()
            .unwrap();
        let sample_note = crate::notetaker::NoteSession {
            id: "note-ui-1".into(),
            title: "Growth review".into(),
            created_at_ms: 1_780_000_000_000,
            ended_at_ms: Some(1_780_000_045_000),
            duration_s: 45.0,
            engine: "nano-q3".into(),
            language: Some("en".into()),
            auto_screenshots: true,
            segments: vec![crate::notetaker::NoteSegment {
                id: 1,
                offset_s: 4.0,
                end_s: 12.0,
                text: "Weekly signups grew 32% in May.".into(),
                raw_text: "Weekly signups grew 32% in May.".into(),
                speaker: Some(crate::notetaker::Speaker::Me),
            }],
            screenshots: vec![crate::notetaker::NoteShot {
                id: "shot-1".into(),
                offset_s: 7.0,
                file: "shots/shot-1.png".into(),
                width: 32,
                height: 20,
                trigger: ShotTrigger::Auto,
                change_score: 0.4,
                dhash: 1,
            }],
            my_thoughts: "Follow up on chart.".into(),
            summary: Some("Signups grew 32%.".into()),
        };
        if let Some(store) = &app.note_store {
            let mut g = store.lock().unwrap();
            g.save(sample_note.clone()).unwrap();
            g.save_shot_png(&sample_note.id, "shot-1", &sample_png).unwrap();
        }
        let mut screen = Screen { app, pill: false };
        for (name, tab, height) in [("home", Tab::Home, 700.0), ("settings", Tab::Home, 1000.0), ("advanced", Tab::Home, 1900.0), ("speaking", Tab::Home, 700.0), ("long", Tab::Home, 660.0), ("notes", Tab::Notes, 700.0), ("notes-detail", Tab::Notes, 800.0), ("home-with-draw", Tab::Home, 800.0), ("lightbox", Tab::Notes, 700.0), ("history", Tab::History, 700.0),
            ("dictionary", Tab::Dictionary, 700.0), ("tools", Tab::Tools, 700.0), ("listening", Tab::Home, 700.0),
            ("failed", Tab::Home, 700.0), ("first-run", Tab::Home, 700.0), ("pill", Tab::Home, 36.0)] {
            screen.pill = name == "pill";
            let app = &mut screen.app;
            app.tab = tab;
            app.advanced = name == "advanced";
            app.selected_note_id = (name == "notes-detail").then(|| "note-ui-1".into());
            app.lightbox = (name == "lightbox").then(|| LightboxState {
                images: vec![LightboxImage {
                    key: "lb-test".into(),
                    title: "Growth review".into(),
                    caption: "00:07 · Auto".into(),
                    png: Some(sample_png.clone()),
                    path: None,
                }],
                index: 0,
            });
            app.last_draw_captures = if name == "home-with-draw" {
                vec![crate::draw::DrawCapture {
                    id: "draw-test-1".into(),
                    index: 1,
                    crop: crate::screen::ScreenRect::new(0.0, 0.0, 32.0, 20.0),
                    strokes: Vec::new(),
                    width: 32,
                    height: 20,
                    png: sample_png.clone(),
                    temp_path: None,
                    created_at_ms: 1,
                    last_stroke_ms: 1,
                }]
            } else {
                Vec::new()
            };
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
