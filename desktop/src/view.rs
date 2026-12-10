//! The settings and status window: terminal-styled, monospace, square corners, one accent colour.
//! Layout, top to bottom: ASCII wordmark, a status line and a prompt line, the last dictation, a few
//! `key  value` settings rows, a one-line footer.

use std::time::Duration;

use cpui::{BaseColor, Color, FontSpec, Options, Theme, Ui};

use crate::hotkey::{self, Mode};
use crate::{Cadence, EngineState, LANGUAGES};

const WORDMARK: [&str; 3] = [
    "┌─┐┌─┐┌┬┐┌─┐┌┐┌┌─┐┌─┐",
    "│  ├─┤ ││├┤ ││││  ├┤ ",
    "└─┘┴ ┴─┴┘└─┘┘└┘└─┘└─┘",
];
const KEY_WIDTH: f32 = 96.0;
const PAD: f32 = 20.0;
/// Advance of one character at 12 px, rounded up so the rule never wraps (SF Mono ~0.62 em, Menlo 0.6 em).
const CHAR_WIDTH: f32 = 7.6;

/// Monospace everywhere, square corners, compact rows, green accent.
pub fn options(o: Options) -> Options {
    let tune = |t: Theme, accent: u32| {
        t.with_base_color(BaseColor::Neutral)
            .with_accent(Color::hex(accent))
            .with_font_size(12.0)
            .with_radius(0.0)
            .compact()
    };
    o.themes(tune(Theme::light(), 0x2f8f46), tune(Theme::dark(), 0x5fd17a))
        .font(FontSpec::Name("SF Mono".into()))
        .font(FontSpec::Name("Menlo".into()))
        .font(FontSpec::Name("Consolas".into()))
        .font(FontSpec::Name("DejaVu Sans Mono".into()))
}

fn language_name(code: &str) -> &'static str {
    match code {
        "ar" => "arabic", "de" => "german", "el" => "greek", "en" => "english", "es" => "spanish",
        "fr" => "french", "it" => "italian", "ja" => "japanese", "ko" => "korean", "nl" => "dutch",
        "pl" => "polish", "pt" => "portuguese", "vi" => "vietnamese", "zh" => "chinese", _ => "?",
    }
}

fn engine_name(id: &str) -> String {
    match id {
        "nano-q4" => "nano · gpu".into(),
        "nano-q4-python" => "nano · python ref".into(),
        other => other.into(),
    }
}

/// `── title ──────`, as wide as the content. Sized in characters (monospace) rather than truncated, so it
/// ends on a full dash instead of an ellipsis.
fn rule(ui: &mut Ui<'_>, title: &str) {
    let chars = ((ui.window_size().0 - 2.0 * PAD) / CHAR_WIDTH).floor() as usize;
    let fill = chars.saturating_sub(title.chars().count() + 4);
    ui.text(format_args!("── {title} {}", "─".repeat(fill))).muted();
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

    ui.column().w_fill().p(PAD).gap(14).children(|ui| {
        // header
        ui.row().w_fill().justify_between().children(|ui| {
            ui.column().children(|ui| {
                for line in WORDMARK {
                    ui.text(line).text_color(t.foreground);
                }
            });
            ui.text(format_args!("v{}", env!("CARGO_PKG_VERSION"))).muted().text_sm();
        });

        // status
        ui.column().gap(2).children(|ui| {
            let (dot, colour, state) = match (&app.engine, app.listening, app.transcribing) {
                (EngineState::Failed(_), ..) => ("✗", bad, "engine stopped".to_string()),
                (EngineState::Starting, ..) => ("◌", t.muted_foreground, "starting engine…".to_string()),
                (_, true, _) => ("●", bad, "listening".to_string()),
                (_, _, true) => ("◐", ok, "transcribing…".to_string()),
                (EngineState::Ready(id), ..) => ("●", ok, format!("ready · {}", engine_name(id))),
            };
            ui.row().gap(8).children(|ui| {
                ui.text(dot).text_color(colour);
                ui.text(state);
            });
            let keys = hotkey::display(&app.settings.hotkey);
            let prompt = match (&app.engine, app.listening, app.settings.mode) {
                (EngineState::Failed(_), ..) => "fix the engine, then retry".to_string(),
                (EngineState::Starting, ..) => "loading the model, a few seconds".to_string(),
                (_, true, Mode::Hold) => format!("release {keys} to finish"),
                (_, true, Mode::Toggle) => format!("press {keys} to finish"),
                (_, false, Mode::Hold) => format!("hold {keys} and talk"),
                (_, false, Mode::Toggle) => format!("press {keys} to start"),
            };
            ui.row().gap(8).children(|ui| {
                ui.text(">").muted();
                ui.text(format_args!("{prompt}_")).muted();
            });
            if let EngineState::Failed(e) = &app.engine {
                ui.text(e).muted().text_sm();
                if ui.button("[ retry ]").ghost().small().clicked() {
                    app.start_engine();
                }
            }
            if let Some(note) = &app.note {
                ui.text(format_args!("! {note}")).text_color(bad).text_sm();
            }
        });

        // last dictation
        ui.column().w_fill().gap(6).children(|ui| {
            rule(ui, "last");
            match &app.last {
                Some(last) => {
                    let text = if last.text.is_empty() { "(no speech heard)" } else { last.text.as_str() };
                    ui.text(text).selectable();
                    let copied = app.copied_at.is_some_and(|at| at.elapsed() < Duration::from_millis(1500));
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text(format_args!("{:.1}s spoken · text in {:.0}ms", last.audio_s, last.stop_to_text_ms))
                            .muted()
                            .text_sm();
                        let label = if copied { "[ copied ]" } else { "[ copy ]" };
                        if ui.button(label).ghost().small().clicked() {
                            ui.copy_text(&last.text);
                            app.copied_at = Some(std::time::Instant::now());
                            ui.request_repaint_after(Duration::from_millis(1600));
                        }
                    });
                }
                None => {
                    ui.text("nothing yet. dictated text is typed where your cursor is.").muted();
                }
            }
        });

        // settings
        ui.column().w_fill().gap(8).children(|ui| {
            rule(ui, "settings");
            let mut next = app.settings.clone();

            ui.row().items_center().children(|ui| {
                ui.text("shortcut").muted().w(KEY_WIDTH);
                let label = if app.capturing_hotkey {
                    "[ press keys · esc ]".to_string()
                } else {
                    format!("[ {} ]", hotkey::display(&app.settings.hotkey))
                };
                if ui.button(label).ghost().small().aria_label("Dictation shortcut. Change").clicked() {
                    app.save_error = None;
                    app.capturing_hotkey = !app.capturing_hotkey;
                }
            });

            ui.row().items_center().children(|ui| {
                ui.text("mode").muted().w(KEY_WIDTH);
                ui.row().gap(16).children(|ui| {
                    ui.radio(&mut next.mode, Mode::Hold, "hold");
                    ui.radio(&mut next.mode, Mode::Toggle, "toggle");
                });
            });

            let mics: Vec<(Option<String>, String)> = std::iter::once((None, "system default".to_string()))
                .chain(app.microphones.iter().map(|m| (Some(m.clone()), m.to_lowercase())))
                .collect();
            ui.row().items_center().children(|ui| {
                ui.text("mic").muted().w(KEY_WIDTH);
                ui.select(&mut next.microphone, &mics).w(240);
            });

            let langs: Vec<(Option<String>, &str)> = std::iter::once((None, "auto-detect"))
                .chain(LANGUAGES.iter().map(|c| (Some(c.to_string()), language_name(c))))
                .collect();
            ui.row().items_center().children(|ui| {
                ui.text("language").muted().w(KEY_WIDTH);
                ui.select(&mut next.language, &langs).w(240);
            });

            if app.engines.len() > 1 {
                let engines: Vec<(String, String)> = app.engines.iter().map(|e| (e.clone(), engine_name(e))).collect();
                ui.row().items_center().children(|ui| {
                    ui.text("engine").muted().w(KEY_WIDTH);
                    ui.select(&mut next.engine, &engines).w(240);
                });
            }

            if let Some(e) = &app.save_error {
                ui.text(format_args!("! {e}")).text_color(bad).text_sm();
            }
            if next != app.settings {
                app.apply(next);
            }
        });

        ui.text("runs on this computer · audio and text never leave it").muted().text_sm();
    });
}
