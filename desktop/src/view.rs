//! The window, styled like a terminal coding agent: a bordered welcome banner, the last dictation shown
//! as a call and its `⎿` result, a `/config`-like settings list, and a `>` prompt box with a status line
//! under it. Monospace throughout, one green accent.

use std::time::Duration;

use cadence_notch::{bar_heights, level_from_rms, Phase};
use cpui::{BaseColor, Color, FontSpec, Options, Theme, Ui};

use crate::hotkey::{self, Mode};
use crate::{Cadence, CalibrationState, EngineState, ENROLL_TAKES, LANGUAGES};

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

fn language_name(code: &str) -> &'static str {
    match code {
        "ar" => "arabic", "de" => "german", "el" => "greek", "en" => "english", "es" => "spanish",
        "fr" => "french", "it" => "italian", "ja" => "japanese", "ko" => "korean", "nl" => "dutch",
        "pl" => "polish", "pt" => "portuguese", "vi" => "vietnamese", "zh" => "chinese", _ => "?",
    }
}

fn engine_name(id: &str) -> String {
    match id {
        "apple-speech" => "apple speech".into(),
        "nano-q4" => "nano".into(),
        "nano-q4-gguf" => "nano (cpu)".into(),
        "nano-q4-python" => "nano (python, for testing)".into(),
        other => other.into(),
    }
}

/// What an engine costs, for the picker. Measured: README "Measured", results/apple_host_report.md.
fn engine_cost(id: &str) -> Option<(&'static str, &'static str)> {
    // (on the row, under the row)
    Some(match id {
        "apple-speech" => ("no download · ~100 MB memory",
            "built into macOS 26 · ~100 MB memory while dictating · 7.7% word errors (FLEURS en)"),
        "nano-q4" => ("350 MB download · ~360 MB memory",
            "downloads 350 MB once · ~360 MB memory while running · 5.7% word errors (FLEURS en)"),
        "nano-q4-gguf" => ("335 MB download · ~380 MB memory",
            "downloads 335 MB once · ~380 MB memory while running · 5.9% word errors (FLEURS en)"),
        _ => return None,
    })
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

    let keys: Vec<String> = hotkey::display(&app.settings.hotkey).split(' ').map(String::from).collect();
    let keys_text = keys.join(" ");

    ui.column().w_fill().h_fill().p(PAD).gap(16).children(|ui| {
        wordmark(ui, ok);

        // welcome box, like a terminal app's banner
        ui.column().w_fill().px(16).py(12).gap(6).border(1, ok).rounded(8).children(|ui| {
            ui.row().gap(8).children(|ui| {
                ui.text("✦").text_color(ok);
                ui.text("Welcome to Cadence").font_semibold();
            });
            ui.text(format_args!("  hold {keys_text} in any app to dictate")).muted();
            let engine = match &app.engine {
                EngineState::Ready(id) => engine_name(id),
                EngineState::Starting => "starting…".into(),
                EngineState::Failed(_) => "stopped".into(),
            };
            ui.text(format_args!("  engine: {engine}")).muted();
        });

        // the last dictation, shown like a tool call and its result
        match &app.last {
            Some(last) => {
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.row().gap(8).children(|ui| {
                        ui.text("●").text_color(ok);
                        let text = if last.text.is_empty() { "(no speech heard)" } else { last.text.as_str() };
                        ui.text(text).selectable();
                    });
                    let copied = app.copied_at.is_some_and(|at| at.elapsed() < Duration::from_millis(1500));
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.text("  ⎿").muted();
                        ui.text(format_args!("{:.1} s of speech · pasted in {:.0} ms", last.audio_s, last.stop_to_text_ms))
                            .muted();
                        let label = if copied { "copied" } else { "copy" };
                        if ui.button(label).ghost().small().aria_label("Copy the last dictation").clicked() {
                            ui.copy_text(&last.text);
                            app.copied_at = Some(std::time::Instant::now());
                            ui.request_repaint_after(Duration::from_millis(1600));
                        }
                    });
                });
            }
            None => {
                ui.column().gap(4).children(|ui| {
                    ui.text("Tips for getting started:").muted();
                    ui.text(format_args!(" 1. Click into any app where you type")).muted();
                    ui.text(format_args!(" 2. Hold {keys_text} and talk, then let go")).muted();
                    ui.text(" 3. Your words are typed in for you").muted();
                });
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
                    ui.text(&keys_text).w(VALUE_WIDTH);
                    if ui.button("change").ghost().small().aria_label("Change the dictation shortcut").clicked() {
                        app.save_error = None;
                        app.capturing_hotkey = true;
                    }
                }
            });

            let modes = [(Mode::Hold, "hold to talk".to_string()), (Mode::Toggle, "press to start and stop".to_string())];
            cycle_row(ui, "mode", &mut next.mode, &modes);

            let mics: Vec<(Option<String>, String)> = std::iter::once((None, "system default".to_string()))
                .chain(app.microphones.iter().map(|m| (Some(m.clone()), m.to_lowercase())))
                .collect();
            cycle_row(ui, "microphone", &mut next.microphone, &mics);

            let langs: Vec<(Option<String>, String)> = std::iter::once((None, "detect automatically".to_string()))
                .chain(LANGUAGES.iter().map(|c| (Some(c.to_string()), language_name(c).to_string())))
                .collect();
            cycle_row(ui, "language", &mut next.language, &langs);

            if app.engines.len() > 1 {
                let engines: Vec<(String, String)> = app.engines.iter().map(|e| match engine_cost(e) {
                    Some((cost, _)) => (e.clone(), format!("{} · {cost}", engine_name(e))),
                    None => (e.clone(), engine_name(e)),
                }).collect();
                cycle_row(ui, "engine", &mut next.engine, &engines);
                if let Some((_, detail)) = engine_cost(&next.engine) {
                    ui.text(format_args!("  {detail}")).muted();
                }
            }

            let toggles = [(true, "on".to_string()), (false, "off".to_string())];
            cycle_row(ui, "commands", &mut next.commands, &toggles);

            let wake_opts = [(false, "off".to_string()), (true, "on (hey cadence)".to_string())];
            cycle_row(ui, "wake word", &mut next.wake_word, &wake_opts);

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

            if let Some(e) = &app.save_error {
                ui.text(format_args!("  ✗ {e}")).text_color(bad);
            }
            if next != app.settings {
                app.apply(next);
            }
        });

        ui.spacer();

        // the prompt box: what to do right now
        ui.column().w_fill().gap(6).children(|ui| {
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
            let (border, prompt) = match (&app.engine, &app.calibration, app.listening, app.transcribing, app.settings.mode) {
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
            ui.row().w_fill().px(12).py(10).gap(8).border(1, border).rounded(8).children(|ui| {
                ui.text(">").text_color(ok);
                ui.text(prompt);
            });
            let (dot, colour, state) = match (&app.engine, app.listening, app.transcribing) {
                (EngineState::Failed(_), ..) => ("✗", bad, "engine stopped"),
                (EngineState::Starting, ..) => ("◌", t.muted_foreground, "starting"),
                (_, true, _) => ("●", bad, "listening"),
                (_, _, true) => ("◐", ok, "transcribing"),
                (EngineState::Ready(_), ..) => ("●", ok, "ready"),
            };
            ui.row().w_fill().px(4).justify_between().children(|ui| {
                ui.row().gap(6).children(|ui| {
                    ui.text(dot).text_color(colour).text_sm();
                    ui.text(state).muted().text_sm();
                });
                ui.text("nothing leaves this computer").muted().text_sm();
            });
        });
    });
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

/// Block letters with a doubled outline offset down and right, like a terminal app's ASCII banner.
fn wordmark(ui: &mut Ui<'_>, color: Color) {
    const CELL: f32 = 13.0;
    let cells = wordmark_cells();
    let filled = |x: isize, y: isize| x >= 0 && y >= 0 && cells.contains(&(x as usize, y as usize));
    let width = (LETTERS.len() * 5 - 1) as f32 * CELL + CELL;
    ui.canvas(width, 5.0 * CELL + CELL).paint(|p| {
        // the outline of the whole shape, drawn twice, behind the blocks
        for (offset, alpha) in [(0.6 * CELL, 0.45), (0.35 * CELL, 0.8)] {
            let line = color.alpha(alpha);
            for &(cx, cy) in &cells {
                let (x, y) = (cx as f32 * CELL + offset, cy as f32 * CELL + offset);
                let (ix, iy) = (cx as isize, cy as isize);
                if !filled(ix, iy - 1) { p.line((x, y), (x + CELL, y), 1.0, line); }
                if !filled(ix, iy + 1) { p.line((x, y + CELL), (x + CELL, y + CELL), 1.0, line); }
                if !filled(ix - 1, iy) { p.line((x, y), (x, y + CELL), 1.0, line); }
                if !filled(ix + 1, iy) { p.line((x + CELL, y), (x + CELL, y + CELL), 1.0, line); }
            }
        }
        // the blocks: cells in a row join into bars, rows sit a hairline apart
        for &(cx, cy) in &cells {
            let w = if filled(cx as isize + 1, cy as isize) { CELL } else { CELL - 1.5 };
            p.rect(cpui::Rect::new(cx as f32 * CELL, cy as f32 * CELL, w, CELL - 2.0), color);
        }
    });
}

/// `  key        value   ‹ ›`: the arrows step through `options`, wrapping around.
fn cycle_row<V: Clone + PartialEq>(ui: &mut Ui<'_>, key: &str, value: &mut V, options: &[(V, String)]) {
    let i = options.iter().position(|(v, _)| v == value).unwrap_or(0);
    let n = options.len();
    ui.row().gap(4).items_center().children(|ui| {
        ui.text(format_args!("  {key}")).muted().w(KEY_WIDTH);
        ui.text(&options[i].1).truncate().w(VALUE_WIDTH);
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
                ui.text("listening").muted().text_sm();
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
