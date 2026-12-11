//! Voice activity detection (Silero VAD v6.3) and semantic turn endpointing (Smart Turn v3.2).
//!
//! Splits live 16 kHz mono audio into speech turns using Silero VAD frame probabilities, running
//! Smart Turn only once silence reaches `min_silence_ms` so active speech has minimal overhead.

use std::f64::consts::PI;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use anyhow::{ensure, Context, Result};
use ort::session::Session;
use ort::value::TensorRef;
use rustfft::{num_complex::Complex, Fft, FftPlanner};

pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_SAMPLES: usize = 512;

const SILERO_CONTEXT_SAMPLES: usize = 64;
const SILERO_INPUT_SAMPLES: usize = SILERO_CONTEXT_SAMPLES + FRAME_SAMPLES;
const SILERO_STATE_LEN: usize = 2 * 128;

const WHISPER_SECONDS: usize = 8;
const WHISPER_SAMPLES: usize = SAMPLE_RATE * WHISPER_SECONDS;
const WHISPER_N_FFT: usize = 400;
const WHISPER_HOP: usize = 160;
const WHISPER_PAD: usize = WHISPER_N_FFT / 2;
const WHISPER_BINS: usize = WHISPER_N_FFT / 2 + 1;
const WHISPER_MELS: usize = 80;
const WHISPER_FRAMES: usize = 800;

/// Configuration for the VAD + Smart Turn endpointing state machine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnConfig {
    pub vad_threshold: f32,
    pub prefix_padding_ms: u32,
    pub min_silence_ms: u32,
    pub hard_timeout_ms: u32,
    pub turn_threshold: f32,
    /// Consecutive active frames (`>= vad_threshold`) required to start speech or reset silence.
    pub vad_debounce_frames: usize,
}

impl Default for TurnConfig {
    fn default() -> Self {
        Self {
            vad_threshold: 0.5,
            prefix_padding_ms: 300,
            min_silence_ms: 550,
            hard_timeout_ms: 1600,
            turn_threshold: 0.85,
            vad_debounce_frames: 2,
        }
    }
}

/// Events emitted by [`Endpointer`] and [`EndpointPipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEvent {
    SpeechStarted { offset_samples: usize },
    CheckTurn,
    SpeechEnded { offset_samples: usize },
}

/// Pure turn-endpointing state machine driven by per-frame speech probabilities.
#[derive(Debug)]
pub struct Endpointer {
    cfg: TurnConfig,
    in_speech: bool,
    speech_streak: usize,
    silence_samples: usize,
    checked_turn: bool,
    total_samples: usize,
    last_end_samples: usize,
    speech_start_samples: usize,
}

impl Endpointer {
    pub fn new(cfg: TurnConfig) -> Self {
        Self {
            cfg,
            in_speech: false,
            speech_streak: 0,
            silence_samples: 0,
            checked_turn: false,
            total_samples: 0,
            last_end_samples: 0,
            speech_start_samples: 0,
        }
    }

    pub fn in_speech(&self) -> bool {
        self.in_speech
    }

    pub fn speech_start_samples(&self) -> usize {
        self.speech_start_samples
    }

    pub fn silence_samples(&self) -> usize {
        self.silence_samples
    }

    /// Resets the active turn state while preserving the stream sample clock.
    pub fn reset_turn(&mut self) {
        self.in_speech = false;
        self.speech_streak = 0;
        self.silence_samples = 0;
        self.checked_turn = false;
    }

    /// Resets both active turn state and the stream sample clock.
    pub fn reset(&mut self) {
        self.reset_turn();
        self.total_samples = 0;
        self.last_end_samples = 0;
        self.speech_start_samples = 0;
    }

    /// Advances the state machine by one frame of `frame_samples` at 16 kHz.
    pub fn push_prob(
        &mut self,
        prob: f32,
        frame_samples: usize,
        mut check_turn: impl FnMut() -> f32,
    ) -> Vec<TurnEvent> {
        let frame_start = self.total_samples;
        self.total_samples += frame_samples;
        let frame_end = self.total_samples;

        let prefix_samples = ms_to_samples(self.cfg.prefix_padding_ms);
        let min_silence_samples = ms_to_samples(self.cfg.min_silence_ms);
        let hard_timeout_samples = ms_to_samples(self.cfg.hard_timeout_ms);
        let debounce = self.cfg.vad_debounce_frames.max(1);

        let mut events = Vec::new();
        if !self.in_speech {
            if prob >= self.cfg.vad_threshold {
                self.speech_streak += 1;
                if self.speech_streak >= debounce {
                    self.in_speech = true;
                    self.speech_streak = 0;
                    self.silence_samples = 0;
                    self.checked_turn = false;
                    let onset_start = frame_start.saturating_sub((debounce - 1) * frame_samples);
                    let offset_samples = onset_start
                        .saturating_sub(prefix_samples)
                        .max(self.last_end_samples);
                    self.speech_start_samples = offset_samples;
                    events.push(TurnEvent::SpeechStarted { offset_samples });
                }
            } else {
                self.speech_streak = 0;
            }
            return events;
        }

        if prob >= self.cfg.vad_threshold {
            self.speech_streak += 1;
            if self.silence_samples == 0 || self.speech_streak >= debounce {
                self.silence_samples = 0;
                self.checked_turn = false;
            } else {
                // While waiting for multi-frame speech confirmation, don't count this as silence either.
            }
            return events;
        }

        self.speech_streak = 0;
        self.silence_samples += frame_samples;
        if self.silence_samples >= min_silence_samples && !self.checked_turn {
            events.push(TurnEvent::CheckTurn);
            let turn_prob = check_turn();
            if turn_prob >= self.cfg.turn_threshold {
                self.end_turn(frame_end, &mut events);
                return events;
            }
            self.checked_turn = true;
        }

        if self.in_speech && self.silence_samples >= hard_timeout_samples {
            self.end_turn(frame_end, &mut events);
        }
        events
    }

    fn end_turn(&mut self, offset_samples: usize, events: &mut Vec<TurnEvent>) {
        self.in_speech = false;
        self.speech_streak = 0;
        self.silence_samples = 0;
        self.checked_turn = false;
        self.last_end_samples = offset_samples;
        events.push(TurnEvent::SpeechEnded { offset_samples });
    }
}

fn ms_to_samples(ms: u32) -> usize {
    (ms as usize * SAMPLE_RATE) / 1000
}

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

/// Precomputed Whisper 80-bin Slaney mel spectrogram extractor (`chunk_length=8`, `do_normalize=True`).
struct WhisperMel {
    window: [f32; WHISPER_N_FFT],
    mel_filters: Vec<f32>,
    mel_ranges: [(usize, usize); WHISPER_MELS],
    fft: Arc<dyn Fft<f32>>,
}

impl WhisperMel {
    fn new() -> Self {
        let mut window = [0.0f32; WHISPER_N_FFT];
        for (i, w) in window.iter_mut().enumerate() {
            *w = (0.5 * (1.0 - (2.0 * PI * i as f64 / WHISPER_N_FFT as f64).cos())) as f32;
        }

        let m_min = hz_to_mel_slaney(0.0);
        let m_max = hz_to_mel_slaney((SAMPLE_RATE / 2) as f64);
        let f_pts: Vec<f64> = (0..WHISPER_MELS + 2)
            .map(|i| mel_to_hz_slaney(m_min + (m_max - m_min) * i as f64 / (WHISPER_MELS + 1) as f64))
            .collect();
        let fft_freqs: Vec<f64> = (0..WHISPER_BINS)
            .map(|b| b as f64 * (SAMPLE_RATE as f64 / 2.0) / (WHISPER_BINS - 1) as f64)
            .collect();

        let mut mel_filters = vec![0.0f32; WHISPER_MELS * WHISPER_BINS];
        let mut mel_ranges = [(0usize, 0usize); WHISPER_MELS];
        for m in 0..WHISPER_MELS {
            let (f_lo, f_mid, f_hi) = (f_pts[m], f_pts[m + 1], f_pts[m + 2]);
            let enorm = 2.0 / (f_hi - f_lo);
            let mut start = WHISPER_BINS;
            let mut end = 0usize;
            for (b, &f) in fft_freqs.iter().enumerate() {
                let w = if f >= f_lo && f <= f_mid {
                    (f - f_lo) / (f_mid - f_lo)
                } else if f > f_mid && f <= f_hi {
                    (f_hi - f) / (f_hi - f_mid)
                } else {
                    0.0
                };
                let val = (w * enorm) as f32;
                mel_filters[m * WHISPER_BINS + b] = val;
                if val > 0.0 {
                    start = start.min(b);
                    end = b + 1;
                }
            }
            mel_ranges[m] = if start < end { (start, end) } else { (0, 0) };
        }

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(WHISPER_N_FFT);
        Self { window, mel_filters, mel_ranges, fft }
    }

    fn extract(&self, audio_16k: &[f32]) -> Vec<f32> {
        let active = if audio_16k.len() >= WHISPER_SAMPLES {
            &audio_16k[audio_16k.len() - WHISPER_SAMPLES..]
        } else {
            audio_16k
        };
        let zero_prefix = WHISPER_SAMPLES - active.len();

        let sum = active.iter().map(|&x| x as f64).sum::<f64>();
        let mean = sum / WHISPER_SAMPLES as f64;
        let sq_sum = active
            .iter()
            .map(|&x| {
                let d = x as f64 - mean;
                d * d
            })
            .sum::<f64>();
        let var = (sq_sum + zero_prefix as f64 * (mean * mean)) / WHISPER_SAMPLES as f64;
        let inv_std = 1.0 / (var + 1e-7).sqrt();
        let zero_norm = (-mean * inv_std) as f32;

        // Reflect-pad by 200 samples on both ends while writing normalized waveform.
        let mut padded = vec![zero_norm; WHISPER_SAMPLES + 2 * WHISPER_PAD];
        for (dst, &x) in padded[WHISPER_PAD + zero_prefix..WHISPER_PAD + WHISPER_SAMPLES]
            .iter_mut()
            .zip(active.iter())
        {
            *dst = ((x as f64 - mean) * inv_std) as f32;
        }
        for i in 0..WHISPER_PAD {
            padded[i] = padded[WHISPER_PAD + (WHISPER_PAD - i)];
            padded[WHISPER_PAD + WHISPER_SAMPLES + i] =
                padded[WHISPER_PAD + WHISPER_SAMPLES - 2 - i];
        }

        // Frames whose entire [start..start+WHISPER_N_FFT] window falls strictly in the constant zero prefix
        // produce identical FFT bins and can reuse a single precomputed log-mel column.
        let const_end_padded = WHISPER_PAD + zero_prefix;
        let mut out = vec![0.0f32; WHISPER_MELS * WHISPER_FRAMES];
        let mut fft_buf = [Complex::new(0.0f32, 0.0f32); WHISPER_N_FFT];
        let mut scratch = vec![Complex::new(0.0f32, 0.0f32); self.fft.get_inplace_scratch_len()];
        let mut power = [0.0f32; WHISPER_BINS];
        let mut const_col: Option<[f32; WHISPER_MELS]> = None;
        let mut global_max = f32::NEG_INFINITY;

        for frame_idx in 0..WHISPER_FRAMES {
            let start = frame_idx * WHISPER_HOP;
            let in_const_prefix = zero_prefix > WHISPER_N_FFT && start + WHISPER_N_FFT <= const_end_padded;
            if in_const_prefix {
                if let Some(col) = &const_col {
                    for m in 0..WHISPER_MELS {
                        out[m * WHISPER_FRAMES + frame_idx] = col[m];
                    }
                    continue;
                }
            }

            for i in 0..WHISPER_N_FFT {
                fft_buf[i] = Complex::new(padded[start + i] * self.window[i], 0.0);
            }
            self.fft.process_with_scratch(&mut fft_buf, &mut scratch);
            for b in 0..WHISPER_BINS {
                let c = fft_buf[b];
                power[b] = c.re * c.re + c.im * c.im;
            }
            let mut computed_col = [0.0f32; WHISPER_MELS];
            for m in 0..WHISPER_MELS {
                let (b0, b1) = self.mel_ranges[m];
                let row = &self.mel_filters[m * WHISPER_BINS..];
                let mut bin_sum = 0.0f32;
                for b in b0..b1 {
                    bin_sum += row[b] * power[b];
                }
                let val = bin_sum.max(1e-10).log10();
                if val > global_max {
                    global_max = val;
                }
                out[m * WHISPER_FRAMES + frame_idx] = val;
                computed_col[m] = val;
            }
            if in_const_prefix {
                const_col = Some(computed_col);
            }
        }

        let floor = global_max - 8.0;
        for v in &mut out {
            *v = ((*v).max(floor) + 4.0) / 4.0;
        }
        out
    }
}

fn hz_to_mel_slaney(f: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = MIN_LOG_HZ / F_SP;
    let logstep = 6.4_f64.ln() / 27.0;
    if f >= MIN_LOG_HZ {
        MIN_LOG_MEL + (f / MIN_LOG_HZ).ln() / logstep
    } else {
        f / F_SP
    }
}

fn mel_to_hz_slaney(m: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = MIN_LOG_HZ / F_SP;
    let logstep = 6.4_f64.ln() / 27.0;
    if m >= MIN_LOG_MEL {
        MIN_LOG_HZ * (logstep * (m - MIN_LOG_MEL)).exp()
    } else {
        F_SP * m
    }
}

fn whisper_mel_extractor() -> &'static WhisperMel {
    static EXTRACTOR: OnceLock<WhisperMel> = OnceLock::new();
    EXTRACTOR.get_or_init(WhisperMel::new)
}

/// Computes an `[80, 800]` row-major Whisper log-mel spectrogram matching
/// `transformers.WhisperFeatureExtractor(chunk_length=8, do_normalize=True)`.
pub fn whisper_mel_80(audio_16k: &[f32]) -> Vec<f32> {
    whisper_mel_extractor().extract(audio_16k)
}

/// Smart Turn v3.2 ONNX runner predicting end-of-turn probability in `[0, 1]`.
pub struct SmartTurn {
    session: Session,
}

impl SmartTurn {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let env = crate::ort_env()?;
        let session = Session::builder(env)?
            .with_intra_threads(2)
            .map_err(ort_err)?
            .with_inter_threads(1)
            .map_err(ort_err)?
            .with_intra_op_spinning(false)
            .map_err(ort_err)?
            .with_inter_op_spinning(false)
            .map_err(ort_err)?
            .commit_from_file(path.as_ref())
            .with_context(|| format!("failed to load Smart Turn from {}", path.as_ref().display()))?;
        Ok(Self { session })
    }

    /// Predicts turn-completion probability in `[0, 1]` over the trailing 8 s of `audio_16k`.
    pub fn predict(&mut self, audio_16k: &[f32]) -> Result<f32> {
        let features = whisper_mel_80(audio_16k);
        let outputs = self.session.run(ort::inputs![
            "input_features" => TensorRef::from_array_view(([1usize, WHISPER_MELS, WHISPER_FRAMES], features.as_slice()))?,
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

/// Combined Silero VAD + Smart Turn streaming endpoint detector.
pub struct EndpointPipeline {
    cfg: TurnConfig,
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
            cfg,
            vad,
            turn,
            endpointer: Endpointer::new(cfg),
            pending: Vec::with_capacity(FRAME_SAMPLES * 2),
        })
    }

    pub fn config(&self) -> &TurnConfig {
        &self.cfg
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
            let prob = self.vad.process_frame(frame)?;
            let mut turn_err: Option<anyhow::Error> = None;
            let turn = &mut self.turn;
            let turn_start = self.endpointer.speech_start_samples().min(full_utterance_audio.len());
            let silence_tail = self.endpointer.silence_samples();
            let trim_excess = silence_tail.saturating_sub(ms_to_samples(200));
            let turn_end = full_utterance_audio
                .len()
                .saturating_sub(trim_excess)
                .max(turn_start);
            let turn_slice = &full_utterance_audio[turn_start..turn_end];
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

    #[test]
    fn real_onnx_pipeline_smoke_test() {
        let models_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../models/pipeline");
        let vad_path = models_dir.join("silero_vad.onnx");
        let turn_path = models_dir.join("smart-turn-v3.2-cpu.onnx");
        if !vad_path.exists() || !turn_path.exists() {
            return;
        }

        let mut pipe = EndpointPipeline::load(&vad_path, &turn_path, TurnConfig::default())
            .expect("load pipeline");
        let silence = vec![0.0f32; SAMPLE_RATE];
        let events = pipe.push(&silence, &silence).expect("push silence");
        assert!(events.is_empty(), "silence should not start speech: {events:?}");
        assert!(!pipe.in_speech());

        let turn_prob = pipe.turn.predict(&silence).expect("smart turn predict");
        assert!((0.0..=1.0).contains(&turn_prob), "turn_prob out of [0,1]: {turn_prob}");

        let vad_prob = pipe.vad.process_frame(&silence[..FRAME_SAMPLES]).expect("vad frame");
        assert!((0.0..=0.5).contains(&vad_prob), "silence vad_prob too high: {vad_prob}");
    }
}
