//! Voice activity detection (Silero VAD v6.3) and semantic turn endpointing (Smart Turn v3.2).
//!
//! Splits live 16 kHz mono audio into speech turns using Silero VAD frame probabilities, running
//! Smart Turn only once silence reaches `min_silence_ms` so active speech has minimal overhead.

use std::path::Path;

use anyhow::{ensure, Context, Result};
use ort::session::Session;
use ort::value::TensorRef;


const SILERO_CONTEXT_SAMPLES: usize = 64;
const SILERO_INPUT_SAMPLES: usize = SILERO_CONTEXT_SAMPLES + FRAME_SAMPLES;
const SILERO_STATE_LEN: usize = 2 * 128;

include!("turn.rs");

/// Stateful Silero VAD v6.3 ONNX runner operating on 512-sample (32 ms) 16 kHz frames.
pub struct SileroVad {
    session: Session,
    state: [f32; SILERO_STATE_LEN],
    context: [f32; SILERO_CONTEXT_SAMPLES],
}

fn ort_err<R>(e: ort::Error<R>) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

impl SileroVad {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let env = crate::ort_env()?;
        let session = Session::builder(env)?
            .with_intra_threads(1)
            .map_err(ort_err)?
            .with_inter_threads(1)
            .map_err(ort_err)?
            .with_parallel_execution(false)
            .map_err(ort_err)?
            .with_intra_op_spinning(false)
            .map_err(ort_err)?
            .with_inter_op_spinning(false)
            .map_err(ort_err)?
            .commit_from_file(path.as_ref())
            .with_context(|| format!("failed to load Silero VAD from {}", path.as_ref().display()))?;
        Ok(Self {
            session,
            state: [0.0; SILERO_STATE_LEN],
            context: [0.0; SILERO_CONTEXT_SAMPLES],
        })
    }

    pub fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }

    /// Evaluates one 512-sample 16 kHz frame and returns speech probability in `[0, 1]`.
    pub fn process_frame(&mut self, frame: &[f32]) -> Result<f32> {
        ensure!(
            frame.len() == FRAME_SAMPLES,
            "SileroVad expects {FRAME_SAMPLES} samples per frame, got {}",
            frame.len()
        );
        let mut input = [0.0f32; SILERO_INPUT_SAMPLES];
        input[..SILERO_CONTEXT_SAMPLES].copy_from_slice(&self.context);
        input[SILERO_CONTEXT_SAMPLES..].copy_from_slice(frame);
        self.context
            .copy_from_slice(&frame[FRAME_SAMPLES - SILERO_CONTEXT_SAMPLES..]);

        let sr = [SAMPLE_RATE as i64];
        let mut next_state = [0.0f32; SILERO_STATE_LEN];
        let prob = {
            let outputs = self.session.run(ort::inputs![
                "input" => TensorRef::from_array_view(([1usize, SILERO_INPUT_SAMPLES], input.as_slice()))?,
                "state" => TensorRef::from_array_view(([2usize, 1, 128], self.state.as_slice()))?,
                "sr" => TensorRef::from_array_view(((), sr.as_slice()))?,
            ])?;
            let (_, out_slice) = outputs
                .get("output")
                .context("Silero VAD missing 'output' tensor")?
                .try_extract_tensor::<f32>()?;
            ensure!(!out_slice.is_empty(), "Silero VAD returned empty 'output' tensor");

            let (_, state_slice) = outputs
                .get("stateN")
                .context("Silero VAD missing 'stateN' tensor")?
                .try_extract_tensor::<f32>()?;
            ensure!(
                state_slice.len() == SILERO_STATE_LEN,
                "Silero VAD returned unexpected 'stateN' length {}",
                state_slice.len()
            );
            next_state.copy_from_slice(state_slice);
            out_slice[0]
        };
        self.state = next_state;
        Ok(prob)
    }
}

/// Smart Turn v3.2 ONNX runner predicting end-of-turn probability in `[0, 1]`.
pub struct SmartTurn {
    session: Session,
    ws: MelWorkspace,
}

impl SmartTurn {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let env = crate::ort_env()?;
        let session = Session::builder(env)?
            .with_intra_threads(2)
            .map_err(ort_err)?
            .with_inter_threads(1)
            .map_err(ort_err)?
            .with_parallel_execution(false)
            .map_err(ort_err)?
            .with_intra_op_spinning(false)
            .map_err(ort_err)?
            .with_inter_op_spinning(false)
            .map_err(ort_err)?
            .commit_from_file(path.as_ref())
            .with_context(|| format!("failed to load Smart Turn from {}", path.as_ref().display()))?;
        let ws = MelWorkspace::new(whisper_mel_extractor().fft.get_inplace_scratch_len());
        Ok(Self { session, ws })
    }

    /// Predicts turn-completion probability in `[0, 1]` over the trailing 8 s of `audio_16k`.
    pub fn predict(&mut self, audio_16k: &[f32]) -> Result<f32> {
        whisper_mel_extractor().extract_into(audio_16k, &mut self.ws);
        let outputs = self.session.run(ort::inputs![
            "input_features" => TensorRef::from_array_view(([1usize, WHISPER_MELS, WHISPER_FRAMES], self.ws.out.as_slice()))?,
        ])?;
        let (_, slice) = outputs
            .get("logits")
            .context("Smart Turn missing 'logits' tensor")?
            .try_extract_tensor::<f32>()?;
        ensure!(!slice.is_empty(), "Smart Turn returned empty 'logits' tensor");
        // The Smart Turn v3.2 ONNX graph already includes a Sigmoid node on `logits`.
        Ok(slice[0])
    }
}

/// Gentle crest-factor-gated pre-VAD AGC boost for whispered speech frames.
/// Leaves silence, steady noise (crest factor < 4.0), and normal speech levels untouched.
fn pre_vad_whisper_boost(frame: &[f32]) -> Option<[f32; FRAME_SAMPLES]> {
    if frame.len() != FRAME_SAMPLES {
        return None;
    }
    let mut peak = 0_f32;
    let mut sum_sq = 0_f32;
    for &x in frame {
        if !x.is_finite() {
            return None;
        }
        let a = x.abs();
        peak = peak.max(a);
        sum_sq += x * x;
    }
    if !(0.0001..0.05).contains(&peak) {
        return None;
    }
    let rms = (sum_sq / FRAME_SAMPLES as f32).sqrt();
    if rms <= 1e-7 || peak / rms < 4.0 {
        return None;
    }
    const TARGET_RMS: f32 = 0.06;
    const MAX_GAIN: f32 = 8.0;
    const SOFT_LIMIT: f32 = 0.85;
    let gain = (TARGET_RMS / rms).min(MAX_GAIN);
    let mut out = [0.0f32; FRAME_SAMPLES];
    for (dst, &x) in out.iter_mut().zip(frame) {
        *dst = SOFT_LIMIT * ((x * gain) / SOFT_LIMIT).tanh();
    }
    Some(out)
}

/// Combined Silero VAD + Smart Turn streaming endpoint detector.
pub struct EndpointPipeline {
    base_cfg: TurnConfig,
    cfg: TurnConfig,
    whisper_mode: bool,
    vad: SileroVad,
    turn: SmartTurn,
    endpointer: Endpointer,
    pending: Vec<f32>,
}

impl EndpointPipeline {
    pub fn load(
        vad_path: impl AsRef<Path>,
        turn_path: impl AsRef<Path>,
        cfg: TurnConfig,
    ) -> Result<Self> {
        let vad = SileroVad::load(vad_path)?;
        let turn = SmartTurn::load(turn_path)?;
        Ok(Self {
            base_cfg: cfg,
            cfg,
            whisper_mode: false,
            vad,
            turn,
            endpointer: Endpointer::new(cfg),
            pending: Vec::with_capacity(FRAME_SAMPLES * 2),
        })
    }

    pub fn config(&self) -> &TurnConfig {
        &self.cfg
    }

    pub fn set_whisper_mode(&mut self, enabled: bool) {
        self.whisper_mode = enabled;
        self.cfg = if enabled {
            self.base_cfg.with_whisper_mode(true)
        } else {
            self.base_cfg
        };
        self.endpointer.set_config(self.cfg);
    }

    pub fn set_profile(&mut self, profile: EndpointProfile, whisper_mode: bool) {
        self.base_cfg = TurnConfig::for_profile(profile, false);
        self.set_whisper_mode(whisper_mode);
    }

    pub fn in_speech(&self) -> bool {
        self.endpointer.in_speech()
    }

    pub fn reset(&mut self) {
        self.vad.reset();
        self.endpointer.reset();
        self.pending.clear();
    }

    /// Pushes arbitrary-length 16 kHz mono chunks and evaluates complete 512-sample frames.
    pub fn push(&mut self, samples_16k: &[f32], full_utterance_audio: &[f32]) -> Result<Vec<TurnEvent>> {
        if !samples_16k.is_empty() {
            self.pending.extend_from_slice(samples_16k);
        }
        let n_frames = self.pending.len() / FRAME_SAMPLES;
        if n_frames == 0 {
            return Ok(Vec::new());
        }

        let mut events = Vec::new();
        for idx in 0..n_frames {
            let frame = &self.pending[idx * FRAME_SAMPLES..(idx + 1) * FRAME_SAMPLES];
            let boosted = if self.whisper_mode {
                pre_vad_whisper_boost(frame)
            } else {
                None
            };
            let vad_frame = boosted.as_ref().map(|b| b.as_slice()).unwrap_or(frame);
            let prob = self.vad.process_frame(vad_frame)?;
            let mut turn_err: Option<anyhow::Error> = None;
            let turn = &mut self.turn;
            let turn_slice = turn_audio_slice(
                full_utterance_audio,
                self.endpointer.speech_start_samples(),
                self.endpointer.silence_samples(),
            );
            let frame_events = self.endpointer.push_prob(prob, FRAME_SAMPLES, || {
                match turn.predict(turn_slice) {
                    Ok(p) => p,
                    Err(e) => {
                        turn_err = Some(e);
                        0.0
                    }
                }
            });
            if let Some(e) = turn_err {
                self.pending.drain(..(idx + 1) * FRAME_SAMPLES);
                return Err(e);
            }
            events.extend(frame_events);
        }
        self.pending.drain(..n_frames * FRAME_SAMPLES);
        Ok(events)
    }
}

fn turn_audio_slice(full_utterance_audio: &[f32], speech_start: usize, silence_tail: usize) -> &[f32] {
    let turn_start = speech_start.min(full_utterance_audio.len());
    let trim_excess = silence_tail.saturating_sub(ms_to_samples(200));
    let turn_end = full_utterance_audio
        .len()
        .saturating_sub(trim_excess)
        .max(turn_start);
    &full_utterance_audio[turn_start..turn_end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn push_frames(
        ep: &mut Endpointer,
        n: usize,
        prob: f32,
        mut turn_fn: impl FnMut() -> f32,
    ) -> Vec<TurnEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.extend(ep.push_prob(prob, FRAME_SAMPLES, &mut turn_fn));
        }
        out
    }

    #[test]
    fn endpointer_pause_incomplete_then_complete() {
        let cfg = TurnConfig {
            min_silence_ms: 300,
            turn_threshold: 0.5,
            vad_debounce_frames: 1,
            ..TurnConfig::default()
        };
        let mut ep = Endpointer::new(cfg);
        assert!(!ep.in_speech());

        // 1 s of silence before speech should not start a turn.
        assert!(push_frames(&mut ep, 32, 0.1, || 0.9).is_empty());
        assert!(!ep.in_speech());

        // Speech starts at frame 32 (16384 samples); 300 ms prefix = 4800 -> offset 11584.
        let ev = ep.push_prob(0.9, FRAME_SAMPLES, || 0.0);
        assert_eq!(ev, vec![TurnEvent::SpeechStarted { offset_samples: 32 * FRAME_SAMPLES - 4800 }]);
        assert!(ep.in_speech());

        // Continued speech for 10 frames.
        assert!(push_frames(&mut ep, 10, 0.85, || 0.0).is_empty());

        // Short pause (~320 ms = 10 * 32 ms frames) where Smart Turn says incomplete (0.2 < 0.5).
        let mut checks = 0usize;
        let pause_events = push_frames(&mut ep, 10, 0.1, || {
            checks += 1;
            0.2
        });
        assert_eq!(pause_events, vec![TurnEvent::CheckTurn]);
        assert_eq!(checks, 1);
        assert!(ep.in_speech());

        // More silence before hard timeout does NOT re-call CheckTurn on the same pause.
        assert!(push_frames(&mut ep, 10, 0.1, || {
            checks += 1;
            0.9
        })
        .is_empty());
        assert_eq!(checks, 1);

        // User resumes speaking -> silence & checked flag reset.
        assert!(push_frames(&mut ep, 5, 0.9, || 0.0).is_empty());
        assert!(ep.in_speech());

        // New pause >= 300 ms (9 frames = 288 ms -> nothing yet; 10th frame = 320 ms -> CheckTurn -> SpeechEnded).
        assert!(push_frames(&mut ep, 9, 0.1, || 0.9).is_empty());
        assert!(ep.in_speech());
        let end_ev = ep.push_prob(0.1, FRAME_SAMPLES, || {
            checks += 1;
            0.85
        });
        assert_eq!(checks, 2);
        let expected_end = (32 + 1 + 10 + 10 + 10 + 5 + 10) * FRAME_SAMPLES;
        assert_eq!(
            end_ev,
            vec![
                TurnEvent::CheckTurn,
                TurnEvent::SpeechEnded { offset_samples: expected_end }
            ]
        );
        assert!(!ep.in_speech());
    }

    #[test]
    fn endpointer_hard_timeout_ends_prolonged_silence() {
        let mut ep = Endpointer::new(TurnConfig::default());
        // With 2-frame debounce, 2 active frames start speech (1600 ms hard timeout = 50 * 32 ms = 1600 ms).
        assert!(ep.push_prob(0.8, FRAME_SAMPLES, || 0.0).is_empty());
        let start = ep.push_prob(0.8, FRAME_SAMPLES, || 0.0);
        assert_eq!(start, vec![TurnEvent::SpeechStarted { offset_samples: 0 }]);

        let mut events = Vec::new();
        for i in 0..50 {
            let ev = ep.push_prob(0.1, FRAME_SAMPLES, || 0.1);
            if i < 49 {
                assert!(
                    !ev.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })),
                    "ended early at frame {i}"
                );
            }
            events.extend(ev);
        }
        assert!(!ep.in_speech());
        assert_eq!(
            events,
            vec![
                TurnEvent::CheckTurn,
                TurnEvent::SpeechEnded { offset_samples: 52 * FRAME_SAMPLES }
            ]
        );
    }

    #[test]
    fn default_turn_config_skips_short_pause_and_single_frame_glitch() {
        let mut ep = Endpointer::new(TurnConfig::default());

        // Single-frame 32 ms spike does not start speech.
        assert!(ep.push_prob(0.95, FRAME_SAMPLES, || 0.99).is_empty());
        assert!(!ep.in_speech());
        assert!(ep.push_prob(0.05, FRAME_SAMPLES, || 0.99).is_empty());

        // Two consecutive active frames start speech.
        assert!(ep.push_prob(0.90, FRAME_SAMPLES, || 0.0).is_empty());
        let started = ep.push_prob(0.90, FRAME_SAMPLES, || 0.0);
        assert_eq!(started.len(), 1);
        assert!(ep.in_speech());

        // 400 ms mid-sentence pause (13 * 32 ms = 416 ms < 550 ms min_silence) does NOT invoke CheckTurn.
        let mut checks = 0usize;
        let short_pause = push_frames(&mut ep, 13, 0.05, || {
            checks += 1;
            0.99
        });
        assert!(short_pause.is_empty());
        assert_eq!(checks, 0);
        assert!(ep.in_speech());

        // Single-frame noise glitch during pause does NOT reset silence.
        assert!(ep.push_prob(0.85, FRAME_SAMPLES, || 0.99).is_empty());
        // 5 more silence frames push accumulated silence to 18 * 32 ms = 576 ms >= 550 ms -> CheckTurn.
        let mut score = 0.70f32;
        let uncertain = push_frames(&mut ep, 5, 0.05, || {
            checks += 1;
            score
        });
        assert_eq!(checks, 1);
        // 0.70 < 0.85 default turn_threshold -> stays in_speech.
        assert_eq!(uncertain, vec![TurnEvent::CheckTurn]);
        assert!(ep.in_speech());

        // Resume 2 frames of speech (resets silence & checked_turn), then another 18 frames silence with score 0.90 -> ends.
        assert!(push_frames(&mut ep, 2, 0.90, || 0.0).is_empty());
        score = 0.90;
        let ended = push_frames(&mut ep, 18, 0.05, || {
            checks += 1;
            score
        });
        assert_eq!(checks, 2);
        assert!(ended.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })));
        assert!(!ep.in_speech());
    }

    #[test]
    fn whisper_mel_80_matches_transformers_parity() {
        let tone: Vec<f32> = (0..SAMPLE_RATE)
            .map(|i| 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SAMPLE_RATE as f32).sin())
            .collect();
        let mel = whisper_mel_80(&tone);
        assert_eq!(mel.len(), WHISPER_MELS * WHISPER_FRAMES);

        let min = mel.iter().copied().fold(f32::INFINITY, f32::min);
        let max = mel.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let col799_bin0 = mel[799];

        assert!((min - (-0.110254)).abs() < 1e-3, "min={min}");
        assert!((max - 1.889746).abs() < 1e-3, "max={max}");
        assert!((col799_bin0 - 0.929242).abs() < 1e-3, "col799[0]={col799_bin0}");
    }

    fn pipeline_models_dir() -> Option<PathBuf> {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../models/pipeline");
        if repo.join("silero_vad.onnx").exists() && repo.join("smart-turn-v3.2-cpu.onnx").exists() {
            return Some(repo);
        }
        #[cfg(target_os = "macos")]
        if let Ok(home) = std::env::var("HOME") {
            let app = PathBuf::from(home).join("Library/Application Support/dev.cadence.desktop/models/pipeline");
            if app.join("silero_vad.onnx").exists() && app.join("smart-turn-v3.2-cpu.onnx").exists() {
                return Some(app);
            }
        }
        None
    }

    #[test]
    fn real_onnx_pipeline_smoke_test() {
        let Some(models_dir) = pipeline_models_dir() else {
            return;
        };
        let vad_path = models_dir.join("silero_vad.onnx");
        let turn_path = models_dir.join("smart-turn-v3.2-cpu.onnx");

        let mut pipe = EndpointPipeline::load(&vad_path, &turn_path, TurnConfig::default())
            .expect("load pipeline");
        let silence = vec![0.0f32; SAMPLE_RATE];
        let events = pipe.push(&silence, &silence).expect("push silence");
        assert!(events.is_empty(), "silence should not start speech: {events:?}");
        assert!(!pipe.in_speech());

        let turn_prob1 = pipe.turn.predict(&silence).expect("smart turn predict 1");
        let turn_prob2 = pipe.turn.predict(&silence).expect("smart turn predict 2");
        assert!((0.0..=1.0).contains(&turn_prob1), "turn_prob out of [0,1]: {turn_prob1}");
        assert_eq!(turn_prob1.to_bits(), turn_prob2.to_bits(), "MelWorkspace reuse changed SmartTurn output");

        // Exercise EndpointPipeline::push across uneven chunks and reset.
        let half_chunk = vec![0.0f32; FRAME_SAMPLES / 2];
        assert!(pipe.push(&half_chunk, &silence).expect("partial frame").is_empty());
        assert!(pipe.push(&half_chunk, &silence).expect("complete frame").is_empty());
        pipe.reset();
        assert!(!pipe.in_speech());
        assert!(pipe.pending.is_empty());

        let vad_prob = pipe.vad.process_frame(&silence[..FRAME_SAMPLES]).expect("vad frame");
        assert!((0.0..=0.5).contains(&vad_prob), "silence vad_prob too high: {vad_prob}");
    }

    #[test]
    fn mel_workspace_reuse_matches_whisper_mel_80() {
        let mel = whisper_mel_extractor();
        let mut ws = MelWorkspace::new(mel.fft.get_inplace_scratch_len());
        let cap_padded = ws.padded.capacity();
        let cap_out = ws.out.capacity();
        let cap_scratch = ws.scratch.capacity();

        let make_tone = |len: usize, freq: f32, amp: f32| -> Vec<f32> {
            (0..len)
                .map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / SAMPLE_RATE as f32).sin())
                .collect()
        };

        let cases = [
            vec![0.0f32; SAMPLE_RATE / 2],
            make_tone(SAMPLE_RATE, 440.0, 0.25),
            make_tone(SAMPLE_RATE * 9, 310.0, 0.15),
            make_tone(SAMPLE_RATE / 5, 660.0, 0.4),
            Vec::new(),
        ];

        for audio in &cases {
            mel.extract_into(audio, &mut ws);
            let expected = whisper_mel_80(audio);
            assert_eq!(ws.out, expected);
            assert_eq!(ws.padded.capacity(), cap_padded);
            assert_eq!(ws.out.capacity(), cap_out);
            assert_eq!(ws.scratch.capacity(), cap_scratch);
        }
    }

    #[test]
    fn turn_audio_slice_trims_prefix_and_excess_silence_tail() {
        let full: Vec<f32> = (0..16_000).map(|i| i as f32).collect();
        // 300 ms silence tail -> excess = 100 ms (1600 samples) trimmed from end.
        let s1 = turn_audio_slice(&full, 3_200, ms_to_samples(300));
        assert_eq!(s1.len(), 16_000 - 3_200 - 1_600);
        assert_eq!(s1[0], 3_200.0);
        assert_eq!(*s1.last().unwrap(), (16_000 - 1_600 - 1) as f32);

        // Short silence tail (<= 200 ms) -> no tail trimming.
        let s2 = turn_audio_slice(&full, 1_000, ms_to_samples(150));
        assert_eq!(s2.len(), 15_000);

        // Extreme trim doesn't invert start..end.
        let s3 = turn_audio_slice(&full, 14_000, ms_to_samples(1000));
        assert!(s3.is_empty());
    }

    #[test]
    fn dictation_profile_tolerates_700ms_mid_sentence_pause_without_cutoff() {
        let cfg = TurnConfig::for_profile(EndpointProfile::Dictation, false);
        assert_eq!(cfg.min_silence_ms, 850);
        assert_eq!(cfg.hard_timeout_ms, 2200);
        assert!((cfg.high_turn_threshold - 0.94).abs() < 1e-6);
        assert_eq!(cfg.second_check_ms, 300);
        assert_eq!(cfg.short_utterance_ms, 1500);

        let mut ep = Endpointer::new(cfg);
        // 2 s of active speech (>= 1500 ms short_utterance_ms).
        let started = push_frames(&mut ep, 64, 0.9, || 0.0);
        assert!(started.iter().any(|e| matches!(e, TurnEvent::SpeechStarted { .. })));
        assert!(ep.in_speech());

        // 704 ms mid-sentence pause (22 * 32 ms) must neither probe Smart Turn nor cut off.
        let mut checks = 0usize;
        let pause = push_frames(&mut ep, 22, 0.05, || {
            checks += 1;
            0.99
        });
        assert!(pause.is_empty());
        assert_eq!(checks, 0);
        assert!(ep.in_speech());

        // At >= 850 ms (27 * 32 ms = 864 ms), uncertain probability [0.85, 0.94) triggers second check instead of ending.
        let first_probe = push_frames(&mut ep, 5, 0.05, || {
            checks += 1;
            0.90
        });
        assert_eq!(checks, 1);
        assert_eq!(first_probe, vec![TurnEvent::CheckTurn]);
        assert!(ep.in_speech());

        // Before +300 ms extra silence (6 * 32 ms = 192 ms), no second check fires.
        assert!(push_frames(&mut ep, 6, 0.05, || {
            checks += 1;
            0.90
        })
        .is_empty());
        assert_eq!(checks, 1);

        // Resuming speech cancels the pending second check cleanly without cutting off.
        assert!(push_frames(&mut ep, 3, 0.9, || 0.0).is_empty());
        assert!(ep.in_speech());

        // New pause >= 850 ms with uncertain score, then +320 ms continued silence -> ends turn on second check.
        let p2 = push_frames(&mut ep, 27, 0.05, || {
            checks += 1;
            0.90
        });
        assert_eq!(checks, 2);
        assert_eq!(p2, vec![TurnEvent::CheckTurn]);
        assert!(ep.in_speech());

        let confirmed = push_frames(&mut ep, 10, 0.05, || {
            checks += 1;
            0.90
        });
        assert_eq!(checks, 3);
        assert!(confirmed.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })));
        assert!(!ep.in_speech());

        // High-confidence score (>= 0.94) ends immediately on the first probe.
        assert!(push_frames(&mut ep, 64, 0.9, || 0.0).iter().any(|e| matches!(e, TurnEvent::SpeechStarted { .. })));
        let immediate = push_frames(&mut ep, 27, 0.05, || {
            checks += 1;
            0.96
        });
        assert_eq!(checks, 4);
        assert!(immediate.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })));
        assert!(!ep.in_speech());
    }

    #[test]
    fn short_command_still_endpoints_promptly() {
        let cfg = TurnConfig::for_profile(EndpointProfile::Dictation, false);
        let mut ep = Endpointer::new(cfg);

        // ~800 ms short command (25 * 32 ms = 800 ms < 1500 ms).
        let started = push_frames(&mut ep, 25, 0.9, || 0.0);
        assert!(started.iter().any(|e| matches!(e, TurnEvent::SpeechStarted { .. })));

        // 18 * 32 ms = 576 ms (>= 550 ms fast probe, well below 850 ms dictation silence).
        let mut checks = 0usize;
        let ended = push_frames(&mut ep, 18, 0.05, || {
            checks += 1;
            0.90
        });
        assert_eq!(checks, 1);
        assert!(ended.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })));
        assert!(!ep.in_speech());
    }

    #[test]
    fn whisper_mode_config_lowers_vad_threshold_and_raises_debounce() {
        let normal = TurnConfig::for_profile(EndpointProfile::Dictation, false);
        let whisper = TurnConfig::for_profile(EndpointProfile::Dictation, true);
        let conv_whisper = TurnConfig::for_profile(EndpointProfile::Conversational, true);

        assert!((normal.vad_threshold - 0.50).abs() < 1e-6);
        assert_eq!(normal.vad_debounce_frames, 2);
        assert!((whisper.vad_threshold - 0.28).abs() < 1e-6);
        assert_eq!(whisper.vad_debounce_frames, 3);
        assert!((conv_whisper.vad_threshold - 0.28).abs() < 1e-6);
        assert_eq!(conv_whisper.vad_debounce_frames, 3);

        // 2 soft frames at 0.35 stay idle; 3rd consecutive frame starts speech.
        let mut ep = Endpointer::new(whisper);
        assert!(push_frames(&mut ep, 2, 0.35, || 0.0).is_empty());
        assert!(!ep.in_speech());
        let started = ep.push_prob(0.35, FRAME_SAMPLES, || 0.0);
        assert_eq!(started.len(), 1);
        assert!(ep.in_speech());

        // Pre-VAD AGC rejects silence, steady tone, and normal speech, but gently lifts bursty whisper frames.
        assert!(pre_vad_whisper_boost(&[0.0; FRAME_SAMPLES]).is_none());
        let steady: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| 0.01 * (i as f32 * 0.1).sin())
            .collect();
        assert!(pre_vad_whisper_boost(&steady).is_none());
        let mut burst = [0.0f32; FRAME_SAMPLES];
        burst[100..120].fill(0.01);
        let boosted = pre_vad_whisper_boost(&burst).expect("bursty low frame should boost");
        assert!(boosted[100].abs() > burst[100].abs());
        assert!(boosted.iter().all(|v| v.abs() <= 0.85));
        burst[0] = 0.05;
        assert!(pre_vad_whisper_boost(&burst).is_none());
    }
}
