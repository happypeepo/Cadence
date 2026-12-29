//! Admission and completion live on the UI thread. Audio and recognition workers
//! carry only the session ID, never a target handle or authority to deliver text.
use super::*;

#[path = "dev_syntax.rs"]
pub(crate) mod dev_syntax;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Opening,
    Recording,
    Stopping,
    Cancelling,
    Decoding,
}

pub(super) enum Output {
    ReturnOnly,
    Practice,
    Instruction,
    Insert(Option<insert::Target>),
}

pub(super) struct Session {
    pub id: u64,
    pub source: UtteranceSource,
    pub stage: Stage,
    pub style: writing::Style,
    pub started: Instant,
    pub stopped: Option<Instant>,
    pub closed_ms: Option<f64>,
    pub language: Option<String>,
    pub engine: String,
    pub output: Output,
    pub retain: bool,
    pub audio: bool,
    pub privacy_hit: Option<privacy::PrivacyMatch>,
    pub reply: Option<IpcResponder>,
    pub expires: Option<Instant>,
    pub control: Option<capture::CaptureControl>,
    pub stop: Option<Sender<Instant>>,
}

impl Session {
    pub fn external(&self) -> bool {
        matches!(self.source, UtteranceSource::Cli | UtteranceSource::Mcp)
    }
}

pub(crate) fn resolve_profile_style(
    profiles: &std::collections::BTreeMap<String, writing::Style>,
    app_id: Option<&str>,
    default: writing::Style,
) -> writing::Style {
    let Some(app_id) = app_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return default;
    };
    profiles
        .get(app_id)
        .copied()
        .or_else(|| {
            profiles
                .iter()
                .find(|(k, _)| k.trim().eq_ignore_ascii_case(app_id))
                .map(|(_, &style)| style)
        })
        .unwrap_or(default)
}

impl Cadence {
    pub fn listening(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.stage != Stage::Decoding)
            || self.active_note.as_ref().is_some_and(|n| !n.stopping)
    }

    pub fn transcribing(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.stage == Stage::Decoding)
            || self.active_note.as_ref().is_some_and(|n| n.stopping)
    }

    pub(super) fn owns(&self, id: u64) -> bool {
        self.session.as_ref().is_some_and(|s| s.id == id)
    }

    pub(super) fn can_start(&self, language: Option<&str>) -> Result<(), String> {
        if self.session.is_some()
            || self.active_note.is_some()
            || self.standby_starting
            || self.retranscribing_id.is_some()
            || self.calibration != CalibrationState::Idle
        {
            return Err("Cadence is busy".into());
        }
        if self.switching || !matches!(self.engine, EngineState::Ready(_)) {
            return Err("engine is not ready yet".into());
        }
        self.speech.check(language)
    }

    fn admit(&mut self, source: UtteranceSource, language: Option<String>, output: Output) -> u64 {
        self.dictate_gen += 1;
        let id = self.dictate_gen;
        let privacy_hit = privacy::check_focused_app(&self.settings);
        let retain = self.settings.history_enabled
            && privacy_hit.is_none()
            && !matches!(output, Output::Practice | Output::Instruction);
        let style = self.settings.style;
        let style = if !self.settings.profiles.is_empty()
            && matches!(source, UtteranceSource::Hotkey | UtteranceSource::WakeWord)
            && matches!(output, Output::Insert(_))
        {
            resolve_profile_style(
                &self.settings.profiles,
                insert::active_app_id().as_deref(),
                style,
            )
        } else {
            style
        };
        self.session = Some(Session {
            style, started: Instant::now(), stopped: None, closed_ms: None,
            id,
            source,
            stage: Stage::Opening,
            language,
            output,
            retain,
            engine: self
                .live_engine
                .clone()
                .unwrap_or_else(|| self.settings.engine.clone()),
            audio: retain && self.settings.audio_retention != AudioRetention::Off,
            privacy_hit: privacy_hit.clone(),
            reply: None,
            expires: None,
            control: None,
            stop: None,
        });
        self.words.clear();
        self.note = privacy_hit
            .as_ref()
            .map(|m| format!("Privacy mode ({}): history skipped.", m.app_label))
            .or_else(|| self.hotkey_error.clone());
        self.esc_enabled.store(true, Ordering::Relaxed);
        self.close_draw_overlay();
        self.draw_session.clear();
        crate::draw::discard_captures(&mut self.last_draw_captures);
        self.sync_draw_dock();
        self.show_indicator(Phase::Recording);
        if self.settings.dictionary {
            self.dictionary.reload_if_changed();
        }
        let mut auto_repo_terms = Vec::new();
        if self.settings.auto_repo_context && privacy_hit.is_none() {
            let focused = privacy::focused_app_info();
            if let Some(res) = self.repo_context.refresh_for_focused_app(focused.as_ref(), None) {
                if self.settings.dictionary && self.workspace_vocab_name.is_none() {
                    self.dictionary.set_workspace_overlay(res.context.rules);
                    self.auto_repo_overlay_active = true;
                }
                auto_repo_terms = res.context.terms;
            } else if self.auto_repo_overlay_active && self.workspace_vocab_name.is_none() {
                self.dictionary.clear_workspace_overlay();
                self.auto_repo_overlay_active = false;
            }
        } else if self.auto_repo_overlay_active && self.workspace_vocab_name.is_none() {
            self.dictionary.clear_workspace_overlay();
            self.auto_repo_overlay_active = false;
        }
        let base_vocab = if self.settings.dictionary {
            self.dictionary.bias_terms(64)
        } else {
            Vec::new()
        };
        let vocab = merge_vocab_hints(base_vocab, &auto_repo_terms, 64);
        self.manager.set_vocabulary_hints(vocab);
        let manager = self.manager.clone();
        std::thread::spawn(move || manager.warm());
        id
    }

    pub(super) fn begin(
        &mut self,
        source: UtteranceSource,
        language: Option<String>,
        output: Output,
    ) {
        if let Some(s) = &self.standby {
            s.set_paused(true);
        }
        let id = self.admit(source, language.clone(), output);
        let control = capture::CaptureControl::default();
        let (tx, rx) = channel();
        let s = self.session.as_mut().unwrap();
        s.control = Some(control.clone());
        s.stop = Some(tx);
        let keep_audio = s.audio;
        let mic = self.settings.microphone.clone();
        let manager = self.manager.clone();
        let send = self.send();
        let closed = send.clone();
        let draft = Draft::new(self.show_words.clone());
        std::thread::spawn(move || {
            match capture::start_controlled(mic.as_deref(), control, move || {
                closed(Msg::CaptureClosed(id))
            }) {
                Ok(rec) => {
                    send(Msg::Opened(id, rec.reader(), rec.device.clone()));
                    run_utterance(id, rec, rx, language, keep_audio, manager, draft, send);
                }
                Err(e) => send(Msg::Transcribed(id, Err(format!("microphone: {e:#}")))),
            }
        });
    }

    pub(super) fn opened(&mut self, id: u64) {
        let Some(s) = self
            .session
            .as_mut()
            .filter(|s| s.id == id && s.stage == Stage::Opening)
        else {
            return;
        };
        s.stage = Stage::Recording;
        s.started = Instant::now();
        let wake = s.source == UtteranceSource::WakeWord;
        self.play_cue(if wake {
            SoundCue::Wake
        } else {
            SoundCue::Start
        });
        self.media_guard =
            MediaGuard::engage(self.settings.media_action, self.settings.duck_volume);
        #[cfg(target_os = "macos")]
        if let Some(bits) = self
            .reader
            .as_ref()
            .map(|r| r.rms_bits())
            .or_else(|| self.standby.as_ref().map(|s| s.bus.rms_bits()))
        {
            self.start_meter(bits);
        }
        #[cfg(not(target_os = "macos"))]
        self.start_meter();
    }

    pub(super) fn admit_wake(&mut self, gen: u64, reply: Sender<Option<u64>>) {
        let language = self.settings.language.clone();
        if gen != self.standby_gen
            || !self.settings.wake_word
            || self.standby.is_none()
            || self.can_start(language.as_deref()).is_err()
        {
            let _ = reply.send(None);
            return;
        }
        let id = self.admit(
            UtteranceSource::WakeWord,
            language,
            Output::Insert(insert::capture_target()),
        );
        if reply.send(Some(id)).is_err() {
            self.cancel_dictation();
        } else {
            self.opened(id);
        }
    }

    pub fn stop_dictation(&mut self) {
        let Some(s) = &mut self.session else { return };
        match s.stage {
            Stage::Opening => return self.cancel_dictation(),
            Stage::Recording => s.stage = Stage::Stopping,
            _ => return,
        }
        self.deadline.clear_dictate_timeout();
        let now = Instant::now();
        s.stopped = Some(now);
        if s.reply.is_some() {
            let timeout = ipc::finalization_timeout();
            s.expires = Some(s.expires.unwrap_or(now + timeout).min(now + timeout));
            self.deadline.schedule_dictate_timeout(Duration::from_millis(200), s.id);
        }
        if let Some(control) = &s.control {
            control.stop();
            if let Some(tx) = s.stop.take() {
                let _ = tx.send(now);
            }
        } else if let Some(standby) = &self.standby {
            standby.hands_free_stop.store(true, Ordering::Release);
            let id = s.id;
            self.capture_closed(id);
        }
    }

    pub fn cancel_dictation(&mut self) {
        self.pressed_at = None;
        self.pending_confirmation = None;
        self.close_draw_overlay();
        self.draw_session.clear();
        let Some(s) = &mut self.session else { return };
        if s.stage == Stage::Cancelling {
            return;
        }
        let closed = s.stage == Stage::Decoding || s.control.is_none();
        s.stage = Stage::Cancelling;
        if let Some(control) = &s.control {
            control.cancel();
            s.stop.take();
        } else if let Some(standby) = &self.standby {
            standby.hands_free_cancel.store(true, Ordering::Release);
        }
        if let Some(reply) = s.reply.take() {
            let _ = reply.send(Err((-32002, "dictation cancelled".into())));
        }
        self.deadline.clear_dictate_timeout();
        if closed {
            self.finish_session();
        }
    }

    pub(super) fn capture_closed(&mut self, id: u64) {
        let Some(s) = self.session.as_mut().filter(|s| s.id == id) else {
            return;
        };
        if s.stage == Stage::Cancelling {
            self.finish_session();
            self.play_cue(SoundCue::Cancel);
        } else if s.stage != Stage::Decoding {
            s.closed_ms = s.stopped.map(|t| t.elapsed().as_secs_f64()*1000.);
            s.stage = Stage::Decoding;
            self.stop_meter();
            self.reader = None;
            self.media_guard = None;
            self.play_cue(SoundCue::Stop);
            self.show_indicator(Phase::Transcribing);
        }
    }

    fn finish_session(&mut self) -> Option<Session> {
        let s = self.session.take()?;
        self.words.clear();
        self.esc_enabled.store(false, Ordering::Relaxed);
        self.deadline.clear_dictate_timeout();
        self.reader = None;
        self.media_guard = None;
        self.hide_indicator();
        self.refresh_privacy_state();
        Some(s)
    }

    pub(super) fn start_dictation(&mut self) {
        let lang = self.settings.language.clone();
        if let Err(e) = self.can_start(lang.as_deref()) {
            self.note = Some(e);
            if self.session.is_none() {
                self.notch_message("Check Cadence setup");
            }
            return;
        }
        self.begin(
            UtteranceSource::Hotkey,
            lang,
            Output::Insert(insert::capture_target()),
        );
    }

    pub(super) fn on_hotkey(&mut self, pressed: bool) {
        if self.capturing_hotkey {
            return;
        }
        if pressed && self.pressed_at.is_some() {
            return;
        }
        let held = self
            .pressed_at
            .take()
            .map(|t| t.elapsed())
            .unwrap_or_default();
        if pressed {
            self.pressed_at = Some(Instant::now());
        }
        if self.session.as_ref().is_some_and(|s| {
            s.source != UtteranceSource::Hotkey || matches!(s.output, Output::Practice | Output::Instruction)
        }) {
            return;
        }
        match hotkey::on_key(self.settings.mode, self.listening(), pressed, held) {
            Some(Action::Start) => self.start_dictation(),
            Some(Action::Stop) => self.stop_dictation(),
            None => {}
        }
    }

    fn execute_command(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::StopListening => {
                let mut next = self.settings.clone();
                next.wake_word = false;
                self.apply(next);
                true
            }
            Command::SwitchLanguage(lang) if self.speech.check(lang.as_deref()).is_ok() => {
                let mut next = self.settings.clone();
                next.language = lang;
                self.apply(next);
                true
            }
            // Never synthesize Return, Undo, deletion or selection keystrokes.
            _ => false,
        }
    }

    pub(super) fn complete(&mut self, id: u64, result: Result<(Last, Option<Vec<f32>>), String>) {
        if !self.owns(id) {
            return;
        }
        if self.session.as_ref().is_some_and(|s| {
            s.stage == Stage::Cancelling
                || s.reply.as_ref().is_some_and(IpcResponder::is_closed)
                || s.expires.is_some_and(|t| t <= Instant::now())
        }) {
            self.cancel_dictation();
            self.finish_session();
            return;
        }
        let mut s = self.finish_session().unwrap();
        self.close_draw_overlay();
        let draw_captures = self.draw_session.take_captures();
        let draw_pngs: Vec<Vec<u8>> = draw_captures.iter().map(|c| c.png.clone()).collect();
        let (mut last, audio) = match result {
            Ok(value) => value,
            Err(e) => {
                if !draw_captures.is_empty() {
                    self.last_draw_captures = draw_captures;
                    self.sync_draw_dock();
                }
                self.note = Some(format!("transcription failed: {e}"));
                self.notch_message("Transcription failed");
                if let Some(reply) = s.reply {
                    let _ = reply.send(Err((-32000, "transcription failed".into())));
                }
                return;
            }
        };
        if matches!(s.output, Output::Instruction) {
            self.tools.task.clear();
            if last.raw_text.trim().is_empty() || last.raw_text.len() > 500 {
                self.tools.status = "Try a shorter spoken instruction.".into();
            } else {
                self.tools.task = last.raw_text;
                self.tools.status = "Review the instruction, then choose Preview rewrite.".into();
            }
            return;
        }
        let process_start = Instant::now();
        let mut command = false;
        let mut allow_delivery = true;
        let external = s.external();
        let local = !external && matches!(s.output, Output::Insert(_));
        let empty = last.text.trim().is_empty();
        if !empty && local && (self.settings.commands || self.settings.natural_commands) {
            if self.settings.natural_commands {
                if let Some(pending) = self.pending_confirmation.take() {
                    match pending.handle_reply(&last.text, s.language.as_deref(), Instant::now()) {
                        intent::ConfirmationOutcome::Confirmed(cmd) => {
                            if !self.execute_command(cmd.clone()) {
                                self.note = Some(format!(
                                    "Confirmed {}; keystroke synthesis is disabled.",
                                    commands::label(&cmd)
                                ));
                                self.notch_message("Confirmed");
                            }
                            command = true;
                        }
                        intent::ConfirmationOutcome::Cancelled => {
                            self.notch_message("Cancelled");
                            self.note = Some("Cancelled pending command.".into());
                            command = true;
                        }
                        intent::ConfirmationOutcome::Expired
                        | intent::ConfirmationOutcome::Unrelated => {}
                    }
                }
                if !command {
                    let gate = intent::ConfidenceGate::default();
                    if let Some(decision) = commands::parse_with_intent(
                        &last.text,
                        s.language.as_deref(),
                        &self.settings.custom_commands,
                        Some(&self.intent_classifier),
                        &gate,
                    ) {
                        match decision.verdict {
                            intent::Verdict::Act => {
                                command = self.execute_command(decision.command);
                            }
                            intent::Verdict::Confirm => {
                                if let Some(pending) = decision
                                    .into_pending(Instant::now(), intent::DEFAULT_CONFIRM_TTL)
                                {
                                    let prompt = pending.prompt_text();
                                    self.notch_message(&prompt);
                                    self.note = Some(prompt);
                                    self.pending_confirmation = Some(pending);
                                    command = true;
                                }
                            }
                            intent::Verdict::Drop => {}
                        }
                    }
                }
            } else if let Some(cmd) = commands::parse_with_options(
                &last.text,
                s.language.as_deref(),
                &self.settings.custom_commands,
            ) {
                command = self.execute_command(cmd);
            }
        }
        let mut clean = local && !empty && !command
            && s.style != writing::Style::Verbatim
            && s.language.as_deref().is_some_and(|lang| {
                lang.split(['-', '_']).next().is_some_and(|code| code.eq_ignore_ascii_case("en"))
            });
        let pre_dev = apply_pre_dictionary(
            &mut last.text,
            clean,
            !empty && !command && self.settings.dev_syntax,
            s.language.as_deref(),
            self.settings.remove_fillers,
            self.settings.remove_restarts,
            self.settings.correct_times,
        );
        if !empty && !command && self.settings.dictionary {
            self.dictionary.reload_if_changed();
            let needs_clip = local
                && self
                    .dictionary
                    .match_snippet(&last.text)
                    .is_some_and(|rule| rule.body.contains("{{clipboard}}"));
            let clip = (needs_clip && self.settings.allow_clipboard_snippets)
                .then(insert::clipboard_text)
                .flatten();
            if needs_clip && clip.is_none() {
                self.note = Some("Clipboard snippet unavailable. Review the spoken text.".into());
                allow_delivery = false;
            } else if local {
                let applied = self.dictionary.apply(&last.text, clip.as_deref());
                clean &= applied.matched_snippet.is_none() && applied.replacements_applied == 0;
                last.text = applied.text;
                if needs_clip {
                    s.retain = false;
                }
            } else {
                last.text = self.dictionary.replace_words(&last.text).text;
            }
        }
        if clean && allow_delivery {
            apply_style_safely(&mut last.text, s.style, pre_dev.as_deref());
        }
        let completion_privacy = privacy::check_focused_app(&self.settings);
        if local && !empty && !command && allow_delivery && self.settings.llm_modes.enabled {
            let privacy_hit = s.privacy_hit.as_ref().or(completion_privacy.as_ref());
            let outcome =
                llm_modes::rewrite_or_fallback(&last.text, &self.settings.llm_modes, privacy_hit);
            last.text = outcome.text;
            if let Some(warning) = outcome.warning {
                self.note = Some(warning);
            }
        }
        let delivery_start = Instant::now();
        let previous_outcome = self.outcome;
        self.outcome = if empty || last.text.is_empty() {
            "no speech"
        } else if command {
            "command"
        } else {
            match &s.output {
                Output::ReturnOnly => "returned",
                Output::Practice => "practice",
                Output::Instruction => unreachable!("instruction was handled separately"),
                Output::Insert(target) if allow_delivery => {
                    use insert::DeliveryError;
                    match target.as_ref().ok_or(DeliveryError::Unavailable)
                        .and_then(|t| insert::dispatch(t, &last.text))
                    {
                        Ok(()) => if cfg!(target_os = "linux") { "dispatched" } else { "inserted" }, // Linux does not confirm it landed
                        Err(error) => {
                            self.note = Some(error.message().into());
                            if error == DeliveryError::Uncertain {
                                self.notch_message("Check original field");
                                "check destination"
                            } else {
                                self.notch_message("Text ready in Cadence");
                                "ready to copy"
                            }
                        }
                    }
                }
                Output::Insert(_) => "ready to copy",
            }
        };
        if !empty {
            self.last_timing = s.stopped.map(|stop| {
                let now = Instant::now();
                let ms = |t: Duration| t.as_secs_f64() * 1000.0;
                let close = s.closed_ms.map(|t| format!("{t:.0}")).unwrap_or_else(|| "—".into());
                format!("Stop → result {:.0} ms · mic close {close} · processing {:.1} · dispatch {:.1} ms",
                    ms(now-stop), ms(delivery_start-process_start), ms(now-delivery_start))
            });
        }
        if let Some(reply) = s.reply.take() {
            let _ = reply.send(Ok(json!({
                "text": last.text, "raw_text": last.raw_text, "audio_s": last.audio_s,
                "engine_ms": last.engine_ms, "stop_to_text_ms": last.stop_to_text_ms, "outcome": self.outcome
            })));
        }
        if !empty && s.retain && completion_privacy.is_none() {
            self.record_history(
                &last,
                &s,
                command,
                audio.filter(|_| s.audio),
                &draw_pngs,
            );
        } else if !empty {
            if let Some(m) = completion_privacy {
                self.note = Some(format!("Privacy mode ({}): history not saved.", m.app_label));
            }
        }
        if !draw_captures.is_empty() {
            self.last_draw_captures = draw_captures;
            self.draw_copied_id = None;
            self.sync_draw_dock();
        }
        if empty {
            if self.last.is_some() {
                self.outcome = previous_outcome;
            }
            if self.last_draw_captures.is_empty() {
                self.note = Some("No speech detected.".into());
            } else {
                self.note = Some("Screenshots ready to copy or drag.".into());
            }
        } else {
            self.copied_at = None;
            self.correction_edit = None;
            self.last = Some(last);
        }
    }
}

fn merge_vocab_hints(mut base: Vec<String>, extra: &[String], max_terms: usize) -> Vec<String> {
    const MAX_TERM_CHARS: usize = 48;
    let limit = max_terms.min(64);
    if base.len() >= limit {
        base.truncate(limit);
        return base;
    }
    let mut seen: std::collections::HashSet<String> =
        base.iter().map(|t| t.to_lowercase()).collect();
    for raw in extra {
        let term = raw.trim();
        if term.is_empty()
            || term.chars().count() > MAX_TERM_CHARS
            || term.chars().any(char::is_control)
        {
            continue;
        }
        if seen.insert(term.to_lowercase()) {
            base.push(term.to_string());
            if base.len() >= limit {
                break;
            }
        }
    }
    base
}

fn apply_pre_dictionary(
    text: &mut String,
    clean: bool,
    use_dev_syntax: bool,
    language: Option<&str>,
    remove_fillers: bool,
    remove_restarts: bool,
    correct_times: bool,
) -> Option<String> {
    if clean {
        if remove_fillers || remove_restarts {
            *text = cleanup::clean(text, remove_fillers, remove_restarts);
        }
        if correct_times {
            if let Some(fixed) = writing::correct(text) {
                *text = fixed;
            }
        }
    }
    if use_dev_syntax {
        let formatted = dev_syntax::apply_for_language(text, language);
        if formatted != *text {
            return Some(std::mem::replace(text, formatted));
        }
    }
    None
}

fn apply_style_safely(text: &mut String, style: writing::Style, pre_dev: Option<&str>) {
    let Some(pre_dev) = pre_dev else {
        writing::format(text, style);
        return;
    };
    if matches!(style, writing::Style::Original | writing::Style::Verbatim)
        || text.is_empty()
        || text.contains('\n')
        || text.contains("  ")
        || ["--", "==", "!=", "=>", "->", "::", "&&", "||"]
            .iter()
            .any(|op| text.contains(op))
        || text.split_whitespace().any(|w| {
            w.len() == 2 && w.starts_with('-') && w.as_bytes()[1].is_ascii_alphabetic()
        })
    {
        return;
    }
    let first = text.split_whitespace().next().unwrap_or("");
    let pre_first = pre_dev.split_whitespace().next().unwrap_or("");
    let first_unchanged = !first.is_empty() && first == pre_first;
    if first_unchanged && first.bytes().all(|b| b.is_ascii_alphabetic()) {
        if style == writing::Style::Lowercase {
            if !first[1..].contains(|c: char| c.is_ascii_uppercase()) && first != "I" {
                text[..1].make_ascii_lowercase();
            }
        } else {
            text[..1].make_ascii_uppercase();
        }
    }
    let last = text.trim_end_matches('.').split_whitespace().last().unwrap_or("");
    let is_abbrev = [
        "Mr", "Mrs", "Dr", "Ms", "Prof", "Jr", "Sr", "etc", "vs", "Inc", "St",
    ]
    .iter()
    .any(|a| last.eq_ignore_ascii_case(a))
        || (last.len() == 1 && text.ends_with('.'));
    if is_abbrev || text.ends_with("..") {
        return;
    }
    if style == writing::Style::Standard {
        if first_unchanged && text.ends_with(|c: char| c.is_ascii_alphabetic()) {
            text.push('.');
        }
    } else if text.ends_with('.') {
        text.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_pipeline(
        input: &str,
        language: Option<&str>,
        style: writing::Style,
        dev_syntax: bool,
        remove_fillers: bool,
    ) -> String {
        let mut text = input.to_owned();
        let clean = style != writing::Style::Verbatim
            && language.is_some_and(|lang| {
                lang.split(['-', '_'])
                    .next()
                    .is_some_and(|code| code.eq_ignore_ascii_case("en"))
            });
        let pre_dev = apply_pre_dictionary(
            &mut text,
            clean,
            dev_syntax,
            language,
            remove_fillers,
            false,
            false,
        );
        if clean {
            apply_style_safely(&mut text, style, pre_dev.as_deref());
        }
        text
    }

    #[test]
    fn cleanup_and_style_preserved_with_dev_syntax_active() {
        assert_eq!(
            run_pipeline(
                "um open main dot rs",
                Some("en"),
                writing::Style::Standard,
                true,
                true,
            ),
            "Open main.rs."
        );
        assert_eq!(
            run_pipeline(
                "um open main dot rs.",
                Some("en"),
                writing::Style::Casual,
                true,
                true,
            ),
            "Open main.rs"
        );
        assert_eq!(
            run_pipeline(
                "Open main dot rs.",
                Some("en"),
                writing::Style::Lowercase,
                true,
                true,
            ),
            "open main.rs"
        );
        assert_eq!(
            run_pipeline(
                "camel case get user by id",
                Some("en"),
                writing::Style::Standard,
                true,
                true,
            ),
            "getUserById"
        );
        assert_eq!(
            run_pipeline(
                "main dot rs",
                Some("en"),
                writing::Style::Standard,
                true,
                true,
            ),
            "main.rs"
        );
        assert_eq!(
            run_pipeline(
                "open main dot rs",
                Some("fr"),
                writing::Style::Standard,
                true,
                true,
            ),
            "open main dot rs"
        );
        assert_eq!(
            run_pipeline(
                "cargo build dash dash release",
                Some("en"),
                writing::Style::Standard,
                true,
                true,
            ),
            "cargo build --release"
        );
        assert_eq!(
            run_pipeline(
                "x not equals y",
                Some("en"),
                writing::Style::Standard,
                true,
                true,
            ),
            "x != y"
        );
        assert_eq!(
            run_pipeline(
                "git rebase dash i",
                Some("en"),
                writing::Style::Standard,
                true,
                true,
            ),
            "git rebase -i"
        );
    }

    #[test]
    fn app_style_override_resolves_case_insensitively_across_os_app_ids() {
        use std::collections::BTreeMap;

        let mut profiles = BTreeMap::new();
        profiles.insert("com.apple.Mail".to_string(), writing::Style::Standard);
        profiles.insert("Code.exe".to_string(), writing::Style::Verbatim);
        profiles.insert("Slack".to_string(), writing::Style::Casual);

        assert_eq!(
            resolve_profile_style(&profiles, Some("com.apple.mail"), writing::Style::Original),
            writing::Style::Standard
        );
        assert_eq!(
            resolve_profile_style(&profiles, Some("code.exe"), writing::Style::Original),
            writing::Style::Verbatim
        );
        assert_eq!(
            resolve_profile_style(&profiles, Some("slack"), writing::Style::Original),
            writing::Style::Casual
        );
        assert_eq!(
            resolve_profile_style(&profiles, Some("unknown.app"), writing::Style::Lowercase),
            writing::Style::Lowercase
        );
        assert_eq!(
            resolve_profile_style(&profiles, None, writing::Style::Lowercase),
            writing::Style::Lowercase
        );
        assert_eq!(
            resolve_profile_style(&profiles, Some("   "), writing::Style::Lowercase),
            writing::Style::Lowercase
        );
    }

    #[test]
    fn merge_vocab_hints_deduplicates_and_caps_terms() {
        let base = vec!["Cadence".to_string(), "mlx".to_string()];
        let extra = vec![
            "cadence".to_string(),
            "RepoContextCache".to_string(),
            "   ".to_string(),
            "bad\nterm".to_string(),
            "x".repeat(49),
        ];
        assert_eq!(
            merge_vocab_hints(base, &extra, 64),
            vec!["Cadence", "mlx", "RepoContextCache"]
        );
    }

    #[test]
    fn natural_commands_require_confirmation_for_destructive_intents() {
        let mut app = Cadence::new();
        app.settings.commands = true;
        app.settings.natural_commands = true;

        let make_last = |text: &str| Last {
            text: text.into(),
            raw_text: text.into(),
            audio_s: 1.0,
            engine_ms: 10.0,
            stop_to_text_ms: 20.0,
            tail_ms: 0.0,
            segments: 1,
        };

        let id1 = app.admit(UtteranceSource::Hotkey, Some("en".into()), Output::Insert(None));
        app.complete(id1, Ok((make_last("please send this"), None)));
        assert_eq!(app.outcome, "command");
        assert!(matches!(
            app.pending_confirmation.as_ref().map(|p| &p.command),
            Some(Command::Send)
        ));

        let id2 = app.admit(UtteranceSource::Hotkey, Some("en".into()), Output::Insert(None));
        app.complete(id2, Ok((make_last("cancel"), None)));
        assert_eq!(app.outcome, "command");
        assert!(app.pending_confirmation.is_none());

        let id3 = app.admit(UtteranceSource::Hotkey, Some("en".into()), Output::Insert(None));
        app.complete(id3, Ok((make_last("delete that"), None)));
        assert_eq!(app.outcome, "command");
        assert!(matches!(
            app.pending_confirmation.as_ref().map(|p| &p.command),
            Some(Command::DeleteThat)
        ));

        let id4 = app.admit(UtteranceSource::Hotkey, Some("en".into()), Output::Insert(None));
        app.complete(id4, Ok((make_last("confirm"), None)));
        assert_eq!(app.outcome, "command");
        assert!(app.pending_confirmation.is_none());
    }
}
