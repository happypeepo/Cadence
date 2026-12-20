use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_SAMPLES: usize = 512;

const WHISPER_SECONDS: usize = 8;
const WHISPER_SAMPLES: usize = SAMPLE_RATE * WHISPER_SECONDS;
const WHISPER_N_FFT: usize = 400;
const WHISPER_HOP: usize = 160;
const WHISPER_PAD: usize = WHISPER_N_FFT / 2;
const WHISPER_BINS: usize = WHISPER_N_FFT / 2 + 1;
const WHISPER_MELS: usize = 80;
const WHISPER_FRAMES: usize = 800;

/// Endpointing preset tuned for either fast conversational turns or longer dictation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointProfile {
    Conversational,
    #[default]
    Dictation,
}

/// Configuration for the VAD + Smart Turn endpointing state machine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnConfig {
    pub vad_threshold: f32,
    pub prefix_padding_ms: u32,
    pub min_silence_ms: u32,
    pub hard_timeout_ms: u32,
    pub turn_threshold: f32,
    /// Two-stage confirmation threshold: turns with `turn_threshold <= p < high_turn_threshold`
    /// wait an extra `second_check_ms` of continued silence before ending.
    pub high_turn_threshold: f32,
    /// Extra silence before re-checking an uncertain turn (`0` disables two-stage confirmation).
    pub second_check_ms: u32,
    /// Utterances shorter than this use a faster 550 ms first silence probe (`0` disables).
    pub short_utterance_ms: u32,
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
            high_turn_threshold: 0.85,
            second_check_ms: 0,
            short_utterance_ms: 0,
            vad_debounce_frames: 2,
        }
    }
}

impl TurnConfig {
    pub fn for_profile(profile: EndpointProfile, whisper_mode: bool) -> Self {
        let base = match profile {
            EndpointProfile::Conversational => Self::default(),
            EndpointProfile::Dictation => Self {
                min_silence_ms: 850,
                hard_timeout_ms: 2200,
                high_turn_threshold: 0.94,
                second_check_ms: 300,
                short_utterance_ms: 1500,
                ..Self::default()
            },
        };
        if whisper_mode {
            base.with_whisper_mode(true)
        } else {
            base
        }
    }

    pub fn with_whisper_mode(mut self, enabled: bool) -> Self {
        if enabled {
            self.vad_threshold = 0.28;
            self.vad_debounce_frames = 3;
        }
        self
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
    second_check_at: Option<usize>,
    total_samples: usize,
    last_end_samples: usize,
    speech_start_samples: usize,
    onset_samples: usize,
}

impl Endpointer {
    pub fn new(cfg: TurnConfig) -> Self {
        Self {
            cfg,
            in_speech: false,
            speech_streak: 0,
            silence_samples: 0,
            checked_turn: false,
            second_check_at: None,
            total_samples: 0,
            last_end_samples: 0,
            speech_start_samples: 0,
            onset_samples: 0,
        }
    }

    pub fn set_config(&mut self, cfg: TurnConfig) {
        self.cfg = cfg;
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
        self.second_check_at = None;
        self.onset_samples = 0;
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
                    self.second_check_at = None;
                    let onset_start = frame_start.saturating_sub((debounce - 1) * frame_samples);
                    self.onset_samples = onset_start;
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
                self.second_check_at = None;
            } else {
                // While waiting for multi-frame speech confirmation, don't count this as silence either.
            }
            return events;
        }

        self.speech_streak = 0;
        self.silence_samples += frame_samples;
        let speech_elapsed = frame_end
            .saturating_sub(self.onset_samples)
            .saturating_sub(self.silence_samples);
        let is_short = self.cfg.short_utterance_ms > 0
            && speech_elapsed < ms_to_samples(self.cfg.short_utterance_ms);
        let first_probe_samples = if is_short {
            min_silence_samples.min(ms_to_samples(550))
        } else {
            min_silence_samples
        };

        if self.silence_samples >= first_probe_samples && !self.checked_turn {
            events.push(TurnEvent::CheckTurn);
            let turn_prob = check_turn();
            let needs_second_check = !is_short && self.cfg.second_check_ms > 0;
            let immediate_threshold = if needs_second_check {
                self.cfg.high_turn_threshold.max(self.cfg.turn_threshold)
            } else {
                self.cfg.turn_threshold
            };
            if turn_prob >= immediate_threshold {
                self.end_turn(frame_end, &mut events);
                return events;
            }
            if needs_second_check && turn_prob >= self.cfg.turn_threshold {
                self.second_check_at =
                    Some(self.silence_samples + ms_to_samples(self.cfg.second_check_ms));
            }
            self.checked_turn = true;
        } else if let Some(target) = self.second_check_at {
            if self.silence_samples >= target {
                self.second_check_at = None;
                events.push(TurnEvent::CheckTurn);
                let turn_prob = check_turn();
                if turn_prob >= self.cfg.turn_threshold {
                    self.end_turn(frame_end, &mut events);
                    return events;
                }
            }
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
        self.second_check_at = None;
        self.onset_samples = 0;
        self.last_end_samples = offset_samples;
        events.push(TurnEvent::SpeechEnded { offset_samples });
    }
}

fn ms_to_samples(ms: u32) -> usize {
    (ms as usize * SAMPLE_RATE) / 1000
}

struct MelWorkspace {
    padded: Vec<f32>,
    out: Vec<f32>,
    scratch: Vec<Complex<f32>>,
}

impl MelWorkspace {
    fn new(fft_scratch_len: usize) -> Self {
        Self {
            padded: vec![0.0; WHISPER_SAMPLES + 2 * WHISPER_PAD],
            out: vec![0.0; WHISPER_MELS * WHISPER_FRAMES],
            scratch: vec![Complex::new(0.0, 0.0); fft_scratch_len],
        }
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

    fn extract_into(&self, audio_16k: &[f32], ws: &mut MelWorkspace) {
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

        // Reflect-pad by 200 samples on both ends while writing normalized waveform into reusable buffers.
        let padded_len = WHISPER_SAMPLES + 2 * WHISPER_PAD;
        if ws.padded.len() != padded_len {
            ws.padded.resize(padded_len, zero_norm);
        }
        ws.padded.fill(zero_norm);
        let padded = &mut ws.padded;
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
        let out_len = WHISPER_MELS * WHISPER_FRAMES;
        if ws.out.len() != out_len {
            ws.out.resize(out_len, 0.0);
        }
        let scratch_len = self.fft.get_inplace_scratch_len();
        if ws.scratch.len() != scratch_len {
            ws.scratch.resize(scratch_len, Complex::new(0.0, 0.0));
        }
        let out = &mut ws.out;
        let scratch = &mut ws.scratch;
        let mut fft_buf = [Complex::new(0.0f32, 0.0f32); WHISPER_N_FFT];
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
            self.fft.process_with_scratch(&mut fft_buf, scratch);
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
        for v in out.iter_mut() {
            *v = ((*v).max(floor) + 4.0) / 4.0;
        }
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
    let mel = whisper_mel_extractor();
    let mut ws = MelWorkspace::new(mel.fft.get_inplace_scratch_len());
    mel.extract_into(audio_16k, &mut ws);
    ws.out
}
