//! Streaming openWakeWord ONNX wake-word detector ("Hey Cadence") with optional 5-sample
//! personal voice-profile enrollment over `embedding_model.onnx`.
//!
//! Runs the openWakeWord feature extractors over 16 kHz mono `f32` audio in 80 ms (1280-sample)
//! steps: `melspectrogram.onnx` (with 480-sample / 3-hop left context) -> 76-frame mel FIFO ->
//! `embedding_model.onnx` -> 16-frame `[16, 96]` embedding window -> `hey_cadence.onnx` classifier
//! and/or personal [`WakeWordProfile`] cosine similarity prototypes, gated by [`TriggerGate`].

use std::collections::VecDeque;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};

/// 80 ms hop at 16 kHz.
pub const STEP_SAMPLES: usize = 1280;
/// 3 * 160-sample STFT hop left context so `melspectrogram.onnx` emits 8 frames per 1280-sample step.
const LEFT_CONTEXT_SAMPLES: usize = 480;
const MEL_FRAMES: usize = 76;
const MEL_BINS: usize = 32;
pub const EMB_WINDOW: usize = 16;
pub const EMB_DIM: usize = 96;
const WINDOW_LEN: usize = EMB_WINDOW * EMB_DIM;
const INT16_SCALE: f32 = 32767.0;
/// `-55 dBFS` (`10^(-55/20) ≈ 0.00178`) silence gate threshold.
const SILENCE_RMS_THRESHOLD: f32 = 0.00178;
/// Consecutive silent 80 ms steps before bypassing ONNX inference (full 16-embedding window).
const SILENCE_BYPASS_STEPS: usize = EMB_WINDOW;

/// Minimum enrolled voice samples for personal wake-word calibration.
pub const MIN_ENROLL_TAKES: usize = 3;

/// Threshold, patience, and cooldown configuration for wake-word triggering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeWordConfig {
    /// Minimum classifier probability in `[0, 1]` required to trigger.
    pub threshold: f32,
    /// Consecutive 80 ms steps `>= threshold` required before firing.
    pub patience: usize,
    /// Number of 80 ms steps to suppress subsequent triggers after firing (19 ≈ 1.52 s).
    pub cooldown_frames: usize,
}

impl Default for WakeWordConfig {
    fn default() -> Self {
        Self {
            threshold: 0.85,
            patience: 2,
            cooldown_frames: 19,
        }
    }
}

/// Normalized comparison against the shipped `"hey cadence"` ONNX wake-word model.
pub fn is_default_wake_phrase(phrase: &str) -> bool {
    phrase.trim().eq_ignore_ascii_case("hey cadence")
}

/// Enrolled personal wake-word profile stored as L2-normalized `[16 * 96]` embedding prototypes
/// and optional few-shot linear classifier weights trained in-app over recorded positives & negatives.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WakeWordProfile {
    pub phrase: String,
    pub threshold: f32,
    pub prototypes: Vec<Vec<f32>>,
    #[serde(default)]
    pub linear_weights: Option<Vec<f32>>,
    #[serde(default)]
    pub linear_bias: Option<f32>,
    #[serde(default)]
    pub negative_count: usize,
    #[serde(default)]
    pub is_custom_phrase: bool,
}

impl WakeWordProfile {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let mut profile: Self =
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;
        ensure!(!profile.prototypes.is_empty(), "wake-word profile has no prototypes");
        ensure!(
            profile.prototypes.iter().all(|p| p.len() == WINDOW_LEN),
            "wake-word prototype length mismatch"
        );
        if !profile.is_custom_phrase
            && !profile.phrase.trim().is_empty()
            && !is_default_wake_phrase(&profile.phrase)
        {
            profile.is_custom_phrase = true;
        }
        Ok(profile)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    /// Builds a calibrated profile from `[16 * 96]` embedding windows recorded in the user's voice.
    pub fn from_windows(phrase: &str, windows: Vec<Vec<f32>>) -> Result<Self> {
        let protos = normalize_windows(windows)?;
        ensure!(
            protos.len() >= MIN_ENROLL_TAKES,
            "need at least {MIN_ENROLL_TAKES} valid voice samples (got {})",
            protos.len()
        );

        let mut pair_sum = 0.0f32;
        let mut pairs = 0usize;
        for i in 0..protos.len() {
            for j in (i + 1)..protos.len() {
                pair_sum += dot(&protos[i], &protos[j]);
                pairs += 1;
            }
        }
        let mean_intra = if pairs > 0 { pair_sum / pairs as f32 } else { 0.78 };
        let threshold = (mean_intra - 0.10).clamp(0.58, 0.82);

        Ok(Self {
            phrase: phrase.trim().to_string(),
            threshold,
            prototypes: protos,
            linear_weights: None,
            linear_bias: None,
            negative_count: 0,
            is_custom_phrase: !is_default_wake_phrase(phrase),
        })
    }

    /// Pure-Rust few-shot trainer: fits an L2-regularized logistic classifier over
    /// L2-normalized `[16 * 96]` speech embeddings alongside cosine prototypes,
    /// calibrating the decision threshold against negative/ambient speech windows.
    pub fn train_few_shot(
        phrase: &str,
        pos_windows: Vec<Vec<f32>>,
        neg_windows: Vec<Vec<f32>>,
    ) -> Result<Self> {
        let pos = normalize_windows(pos_windows)?;
        ensure!(
            pos.len() >= MIN_ENROLL_TAKES,
            "need at least {MIN_ENROLL_TAKES} valid voice samples (got {})",
            pos.len()
        );
        let neg = normalize_windows(neg_windows)?;
        if neg.is_empty() {
            return Self::from_windows(phrase, pos);
        }

        let mut w = vec![0.0f32; WINDOW_LEN];
        let mut b = 0.0f32;
        let inv_pos = 1.0 / pos.len() as f32;
        let inv_neg = 1.0 / neg.len() as f32;
        let lambda = 0.02f32;
        let lr = 0.85f32;

        let mut dw = vec![0.0f32; WINDOW_LEN];
        for _epoch in 0..160 {
            dw.fill(0.0);
            let mut db = 0.0f32;

            for x in &pos {
                let p = sigmoid(dot(&w, x) + b);
                let g = (p - 1.0) * inv_pos;
                for (dst, &xi) in dw.iter_mut().zip(x.iter()) {
                    *dst += g * xi;
                }
                db += g;
            }
            for x in &neg {
                let p = sigmoid(dot(&w, x) + b);
                let g = p * inv_neg;
                for (dst, &xi) in dw.iter_mut().zip(x.iter()) {
                    *dst += g * xi;
                }
                db += g;
            }

            for i in 0..WINDOW_LEN {
                w[i] -= lr * (dw[i] + lambda * w[i]);
            }
            b -= lr * db;
        }

        let mut protos = pos.clone();
        protos.truncate(8);

        let mut profile = Self {
            phrase: phrase.trim().to_string(),
            threshold: 0.65,
            prototypes: protos,
            linear_weights: Some(w),
            linear_bias: Some(b),
            negative_count: neg.len(),
            is_custom_phrase: !is_default_wake_phrase(phrase),
        };

        let mut pos_scores: Vec<f32> = pos.iter().map(|x| profile.score(x)).collect();
        pos_scores.sort_by(|a, b| a.total_cmp(b));
        let min_pos = pos_scores.get(pos_scores.len() / 10).copied().unwrap_or(0.8);
        let max_neg = neg
            .iter()
            .map(|x| profile.score(x))
            .fold(0.0f32, f32::max);

        let midpoint = 0.5 * (min_pos + max_neg) + 0.04;
        profile.threshold = midpoint.max(max_neg + 0.12).clamp(0.55, 0.88);
        Ok(profile)
    }

    /// Combined classifier + cosine prototype score in `[0, 1]` (`0.0` for near-silence).
    pub fn score(&self, flat_window: &[f32]) -> f32 {
        if flat_window.len() != WINDOW_LEN {
            return 0.0;
        }
        let norm_sq: f32 = flat_window.iter().map(|&x| x * x).sum();
        if norm_sq < 1e-6 {
            return 0.0;
        }
        let inv_norm = norm_sq.sqrt().recip();
        let cos = self
            .prototypes
            .iter()
            .map(|proto| dot(proto, flat_window) * inv_norm)
            .fold(f32::NEG_INFINITY, f32::max)
            .max(0.0);

        if let (Some(w), Some(b)) = (&self.linear_weights, self.linear_bias) {
            if w.len() == WINDOW_LEN {
                let z = dot(w, flat_window) * inv_norm + b;
                let prob = sigmoid(z);
                return (0.65 * prob + 0.35 * cos).clamp(0.0, 1.0);
            }
        }
        cos
    }
}

fn sigmoid(z: f32) -> f32 {
    1.0 / (1.0 + (-z.clamp(-20.0, 20.0)).exp())
}

fn normalize_windows(windows: Vec<Vec<f32>>) -> Result<Vec<Vec<f32>>> {
    let mut protos = Vec::with_capacity(windows.len());
    for w in windows {
        ensure!(w.len() == WINDOW_LEN, "expected {WINDOW_LEN} embedding floats, got {}", w.len());
        if let Some(unit) = l2_normalize(&w) {
            protos.push(unit);
        }
    }
    Ok(protos)
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

fn l2_normalize(v: &[f32]) -> Option<Vec<f32>> {
    let norm_sq: f32 = v.iter().map(|&x| x * x).sum();
    if norm_sq < 1e-6 {
        return None;
    }
    let inv = norm_sq.sqrt().recip();
    Some(v.iter().map(|&x| x * inv).collect())
}

/// Pure rolling `[16, 96]` embedding buffer and threshold/patience/cooldown gate.
#[derive(Clone, Debug)]
pub struct TriggerGate {
    cfg: WakeWordConfig,
    embeddings: VecDeque<[f32; EMB_DIM]>,
    streak: usize,
    cooldown: usize,
}

impl TriggerGate {
    pub fn new(cfg: WakeWordConfig) -> Self {
        Self {
            cfg,
            embeddings: VecDeque::with_capacity(EMB_WINDOW),
            streak: 0,
            cooldown: 0,
        }
    }

    /// Appends a 96-dim speech embedding, evicting the oldest once 16 frames are held.
    pub fn push_embedding(&mut self, emb: [f32; EMB_DIM]) {
        if self.embeddings.len() == EMB_WINDOW {
            self.embeddings.pop_front();
        }
        self.embeddings.push_back(emb);
    }

    pub fn is_ready(&self) -> bool {
        self.embeddings.len() == EMB_WINDOW
    }

    pub fn len(&self) -> usize {
        self.embeddings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.embeddings.is_empty()
    }

    pub fn cooldown(&self) -> usize {
        self.cooldown
    }

    pub fn tick_cooldown(&mut self) -> bool {
        if self.cooldown > 0 {
            self.cooldown -= 1;
            self.streak = 0;
            true
        } else {
            false
        }
    }

    pub fn start_cooldown(&mut self) {
        self.streak = 0;
        self.cooldown = self.cfg.cooldown_frames;
    }

    /// Copies the flattened `[16, 96]` window (oldest-to-newest) into `dst`.
    pub fn fill_window_flat(&self, dst: &mut Vec<f32>) -> bool {
        if !self.is_ready() {
            return false;
        }
        dst.clear();
        dst.reserve(WINDOW_LEN);
        for emb in &self.embeddings {
            dst.extend_from_slice(emb);
        }
        true
    }

    /// Returns the flattened `[16, 96]` window (oldest-to-newest) when all 16 embeddings are present.
    pub fn window_flat(&self) -> Option<Vec<f32>> {
        let mut flat = Vec::with_capacity(WINDOW_LEN);
        if self.fill_window_flat(&mut flat) {
            Some(flat)
        } else {
            None
        }
    }

    /// Gates a classifier score: triggers only with 16 embeddings, zero cooldown, and `patience`
    /// consecutive frames with `score >= threshold`.
    pub fn evaluate(&mut self, score: f32) -> Option<f32> {
        if !self.is_ready() {
            self.streak = 0;
            return None;
        }
        if self.tick_cooldown() {
            return None;
        }
        if score >= self.cfg.threshold {
            self.streak += 1;
            if self.streak >= self.cfg.patience.max(1) {
                self.start_cooldown();
                return Some(score);
            }
        } else {
            self.streak = 0;
        }
        None
    }

    /// Clears the rolling embedding window and resets streak/cooldown.
    pub fn reset(&mut self) {
        self.embeddings.clear();
        self.streak = 0;
        self.cooldown = 0;
    }
}

/// Three-stage ONNX Runtime wake-word detector over streaming 16 kHz mono audio.
pub struct WakeWordDetector {
    mel_session: Session,
    emb_session: Session,
    cls_session: Option<Session>,
    profile: Option<WakeWordProfile>,
    pending_audio: Vec<f32>,
    left_context: [f32; LEFT_CONTEXT_SAMPLES],
    mel_buf: VecDeque<[f32; MEL_BINS]>,
    mel_in: Vec<f32>,
    emb_in: Vec<f32>,
    cls_in: Vec<f32>,
    silent_steps: usize,
    onnx_steps: usize,
    gate: TriggerGate,
}

fn ort_err<R>(e: ort::Error<R>) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

fn tiny_ort_session(path: &Path, label: &str) -> Result<Session> {
    let env = crate::ort_env()?;
    Session::builder(env)?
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
        .commit_from_file(path)
        .with_context(|| format!("failed to load {label} {}", path.display()))
}

impl WakeWordDetector {
    fn new_with_sessions(
        mel_session: Session,
        emb_session: Session,
        cls_session: Option<Session>,
        profile: Option<WakeWordProfile>,
        cfg: WakeWordConfig,
    ) -> Self {
        Self {
            mel_session,
            emb_session,
            cls_session,
            profile,
            pending_audio: Vec::with_capacity(STEP_SAMPLES * 2),
            left_context: [0.0; LEFT_CONTEXT_SAMPLES],
            mel_buf: VecDeque::with_capacity(MEL_FRAMES),
            mel_in: Vec::with_capacity(LEFT_CONTEXT_SAMPLES + STEP_SAMPLES),
            emb_in: Vec::with_capacity(MEL_FRAMES * MEL_BINS),
            cls_in: Vec::with_capacity(WINDOW_LEN),
            silent_steps: 0,
            onnx_steps: 0,
            gate: TriggerGate::new(cfg),
        }
    }

    /// Loads the feature extractors plus optional ONNX classifier head and/or personal voice profile.
    pub fn load(
        mel_path: &Path,
        emb_path: &Path,
        model_path: Option<&Path>,
        profile: Option<WakeWordProfile>,
        cfg: WakeWordConfig,
    ) -> Result<Self> {
        ensure!(
            model_path.is_some() || profile.is_some(),
            "calibrate your voice in Settings first (5 samples)"
        );
        let mel_session = tiny_ort_session(mel_path, "melspectrogram model")?;
        let emb_session = tiny_ort_session(emb_path, "embedding model")?;
        let cls_session = model_path
            .map(|p| tiny_ort_session(p, "wakeword model"))
            .transpose()?;

        Ok(Self::new_with_sessions(mel_session, emb_session, cls_session, profile, cfg))
    }

    /// Loads only `melspectrogram.onnx` and `embedding_model.onnx` for 5-sample voice calibration.
    pub fn load_extractor(mel_path: &Path, emb_path: &Path) -> Result<Self> {
        let mel_session = tiny_ort_session(mel_path, "melspectrogram model")?;
        let emb_session = tiny_ort_session(emb_path, "embedding model")?;
        Ok(Self::new_with_sessions(mel_session, emb_session, None, None, WakeWordConfig::default()))
    }

    /// Extracts the trailing `[16 * 96]` embedding window for a single recorded wake-phrase take.
    pub fn extract_take_window(&mut self, samples_16k: &[f32]) -> Result<Option<Vec<f32>>> {
        let rms = (samples_16k.iter().map(|&x| x * x).sum::<f32>() / samples_16k.len().max(1) as f32).sqrt();
        if rms < 0.003 || samples_16k.len() < 4800 {
            return Ok(None);
        }
        self.reset();

        // Pad leading silence so short phrases (~0.7-1.4 s) still fill all 76 mel frames + 16 embeddings.
        const MIN_ENROLL_SAMPLES: usize = STEP_SAMPLES * 26; // ~2.08 s
        let mut padded = Vec::with_capacity(samples_16k.len().max(MIN_ENROLL_SAMPLES) + STEP_SAMPLES);
        let lead = MIN_ENROLL_SAMPLES.saturating_sub(samples_16k.len());
        padded.resize(lead, 0.0);
        padded.extend_from_slice(samples_16k);
        // Trailing silence guarantees the full trailing phrase lands inside the final 16-frame embedding window.
        padded.resize(padded.len() + STEP_SAMPLES * 2, 0.0);

        for chunk in padded.chunks(STEP_SAMPLES) {
            if chunk.len() == STEP_SAMPLES {
                let mut arr = [0.0f32; STEP_SAMPLES];
                arr.copy_from_slice(chunk);
                let _ = self.step_frame(&arr)?;
            }
        }
        Ok(self.gate.window_flat())
    }

    /// Builds a calibrated [`WakeWordProfile`] from multiple recorded wake-phrase takes.
    pub fn enroll_from_takes(&mut self, phrase: &str, takes: &[Vec<f32>]) -> Result<WakeWordProfile> {
        let mut windows = Vec::with_capacity(takes.len());
        for take in takes {
            if let Some(w) = self.extract_take_window(take)? {
                windows.push(w);
            }
        }
        WakeWordProfile::from_windows(phrase, windows)
    }

    /// Extracts time/gain-augmented `[16 * 96]` windows from a single positive wake-phrase take.
    pub fn extract_augmented_windows(&mut self, samples_16k: &[f32]) -> Result<Vec<Vec<f32>>> {
        let mut windows = Vec::new();
        if let Some(base) = self.extract_take_window(samples_16k)? {
            windows.push(base);
        }
        let quiet: Vec<f32> = samples_16k.iter().map(|&x| x * 0.82).collect();
        if quiet.len() > 640 {
            if let Some(w) = self.extract_take_window(&quiet[320..])? {
                windows.push(w);
            }
        }
        let mut loud = Vec::with_capacity(samples_16k.len() + 640);
        loud.extend(samples_16k.iter().map(|&x| (x * 1.18).clamp(-0.98, 0.98)));
        loud.resize(loud.len() + 640, 0.0);
        if let Some(w) = self.extract_take_window(&loud)? {
            windows.push(w);
        }
        Ok(windows)
    }

    /// Extracts non-wake-word sliding `[16 * 96]` windows from ambient noise or normal speech.
    pub fn extract_negative_windows(&mut self, samples_16k: &[f32]) -> Result<Vec<Vec<f32>>> {
        self.reset();
        let mut windows = Vec::new();
        let mut step_idx = 0usize;
        for chunk in samples_16k.chunks_exact(STEP_SAMPLES) {
            let mut arr = [0.0f32; STEP_SAMPLES];
            arr.copy_from_slice(chunk);
            let _ = self.step_frame(&arr)?;
            step_idx += 1;
            if step_idx % 2 == 0 && self.gate.is_ready() {
                if let Some(flat) = self.gate.window_flat() {
                    let norm_sq: f32 = flat.iter().map(|&x| x * x).sum();
                    if norm_sq >= 1e-6 {
                        windows.push(flat);
                        if windows.len() >= 64 {
                            break;
                        }
                    }
                }
            }
        }
        self.reset();
        Ok(windows)
    }

    /// 60-second few-shot enrollment: builds augmented positive windows + ambient/speech negative
    /// windows and trains a calibrated linear + cosine wake-word classifier purely in Rust.
    pub fn enroll_few_shot(
        &mut self,
        phrase: &str,
        pos_takes: &[Vec<f32>],
        neg_audio_16k: &[f32],
    ) -> Result<WakeWordProfile> {
        let mut pos_windows = Vec::with_capacity(pos_takes.len() * 3);
        for take in pos_takes {
            pos_windows.extend(self.extract_augmented_windows(take)?);
        }
        let neg_windows = if neg_audio_16k.len() >= STEP_SAMPLES * 20 {
            self.extract_negative_windows(neg_audio_16k)?
        } else {
            Vec::new()
        };
        WakeWordProfile::train_few_shot(phrase, pos_windows, neg_windows)
    }

    /// Feeds 16 kHz mono `f32` samples (arbitrary chunk size) and returns `Some(score)` on wake trigger.
    pub fn push(&mut self, samples_16k: &[f32]) -> Result<Option<f32>> {
        if samples_16k.is_empty() {
            return Ok(None);
        }
        self.pending_audio.extend_from_slice(samples_16k);
        let n_steps = self.pending_audio.len() / STEP_SAMPLES;
        if n_steps == 0 {
            return Ok(None);
        }

        let mut triggered: Option<f32> = None;
        let consumed = n_steps * STEP_SAMPLES;
        for step in 0..n_steps {
            let start = step * STEP_SAMPLES;
            let end = start + STEP_SAMPLES;
            // Copy one 1280-sample frame so `step_frame` can borrow `self` mutably without splitting fields.
            let mut chunk = [0.0f32; STEP_SAMPLES];
            chunk.copy_from_slice(&self.pending_audio[start..end]);
            if let Some(score) = self.step_frame(&chunk)? {
                triggered = Some(triggered.map_or(score, |prev| prev.max(score)));
            }
        }
        self.pending_audio.drain(..consumed);
        Ok(triggered)
    }

    /// Clears pending audio, mel/embedding buffers, and trigger cooldown.
    pub fn reset(&mut self) {
        self.pending_audio.clear();
        self.left_context.fill(0.0);
        self.mel_buf.clear();
        self.silent_steps = 0;
        self.gate.reset();
    }

    fn step_frame(&mut self, chunk: &[f32; STEP_SAMPLES]) -> Result<Option<f32>> {
        let bypass = prepare_step(
            chunk,
            &mut self.left_context,
            &mut self.mel_in,
            &mut self.silent_steps,
            self.mel_buf.len() == MEL_FRAMES,
            self.gate.is_ready(),
            self.gate.cooldown() == 0,
        );
        if bypass {
            return Ok(None);
        }
        self.onnx_steps += 1;

        let n_samples = self.mel_in.len();
        let mel_tensor = TensorRef::from_array_view(([1usize, n_samples], self.mel_in.as_slice()))?;
        let mel_outputs = self.mel_session.run(ort::inputs!["input" => mel_tensor])?;
        let (mel_shape, mel_data) = mel_outputs
            .get("output")
            .context("melspectrogram model missing 'output'")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            mel_shape.len() == 4
                && mel_shape[0] == 1
                && mel_shape[1] == 1
                && mel_shape[2] >= 0
                && mel_shape[3] == MEL_BINS as i64,
            "unexpected melspectrogram output shape: {mel_shape:?}"
        );
        let t_frames = mel_shape[2] as usize;
        ensure!(
            mel_data.len() == t_frames * MEL_BINS,
            "melspectrogram output length mismatch: got {}, expected {}",
            mel_data.len(),
            t_frames * MEL_BINS
        );

        for frame in mel_data.chunks_exact(MEL_BINS) {
            let mut row = [0.0f32; MEL_BINS];
            for (dst, &src) in row.iter_mut().zip(frame) {
                *dst = src / 10.0 + 2.0;
            }
            if self.mel_buf.len() == MEL_FRAMES {
                self.mel_buf.pop_front();
            }
            self.mel_buf.push_back(row);
        }

        if self.mel_buf.len() < MEL_FRAMES {
            return Ok(None);
        }

        self.emb_in.clear();
        for row in &self.mel_buf {
            self.emb_in.extend_from_slice(row);
        }
        let emb_tensor = TensorRef::from_array_view(([1usize, MEL_FRAMES, MEL_BINS, 1], self.emb_in.as_slice()))?;
        let emb_outputs = self.emb_session.run(ort::inputs!["input_1" => emb_tensor])?;
        let (emb_shape, emb_data) = emb_outputs
            .get("conv2d_19")
            .context("embedding model missing 'conv2d_19'")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            emb_data.len() == EMB_DIM,
            "unexpected embedding output shape: {emb_shape:?}"
        );
        let mut emb = [0.0f32; EMB_DIM];
        emb.copy_from_slice(emb_data);
        self.gate.push_embedding(emb);

        if !self.gate.is_ready() || (self.cls_session.is_none() && self.profile.is_none()) {
            return Ok(None);
        }
        if self.gate.tick_cooldown() {
            return Ok(None);
        }
        if !self.gate.fill_window_flat(&mut self.cls_in) {
            return Ok(None);
        }

        if let Some(profile) = &self.profile {
            let proto_score = profile.score(&self.cls_in);
            if proto_score >= profile.threshold {
                self.gate.start_cooldown();
                return Ok(Some(proto_score));
            }
            if profile.is_custom_phrase {
                return Ok(None);
            }
        }

        if let Some(cls_session) = &mut self.cls_session {
            let cls_tensor = TensorRef::from_array_view(([1usize, EMB_WINDOW, EMB_DIM], self.cls_in.as_slice()))?;
            let cls_outputs = cls_session.run(ort::inputs!["input" => cls_tensor])?;
            let (cls_shape, cls_data) = cls_outputs
                .get("output")
                .context("wakeword model missing 'output'")?
                .try_extract_tensor::<f32>()?;
            ensure!(
                cls_data.len() == 1,
                "unexpected wakeword output shape: {cls_shape:?}"
            );
            return Ok(self.gate.evaluate(cls_data[0]));
        }

        Ok(None)
    }
}

fn chunk_rms(chunk: &[f32; STEP_SAMPLES]) -> f32 {
    let sum_sq: f32 = chunk.iter().map(|&x| x * x).sum();
    (sum_sq / STEP_SAMPLES as f32).sqrt()
}

fn prepare_step(
    chunk: &[f32; STEP_SAMPLES],
    left_context: &mut [f32; LEFT_CONTEXT_SAMPLES],
    mel_in: &mut Vec<f32>,
    silent_steps: &mut usize,
    mel_ready: bool,
    gate_ready: bool,
    cooldown_clear: bool,
) -> bool {
    if chunk_rms(chunk) < SILENCE_RMS_THRESHOLD {
        *silent_steps = silent_steps.saturating_add(1);
    } else {
        *silent_steps = 0;
    }

    let bypass = *silent_steps > SILENCE_BYPASS_STEPS && mel_ready && gate_ready && cooldown_clear;
    if !bypass {
        mel_in.clear();
        mel_in.extend_from_slice(left_context);
        mel_in.extend(chunk.iter().map(|&s| s * INT16_SCALE));
    }

    for (dst, &s) in left_context
        .iter_mut()
        .zip(chunk[STEP_SAMPLES - LEFT_CONTEXT_SAMPLES..].iter())
    {
        *dst = s * INT16_SCALE;
    }
    bypass
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emb_with(tag: f32) -> [f32; EMB_DIM] {
        [tag; EMB_DIM]
    }

    #[test]
    fn trigger_gate_requires_full_window_and_threshold() {
        let mut gate = TriggerGate::new(WakeWordConfig {
            threshold: 0.6,
            patience: 1,
            cooldown_frames: 19,
        });

        for i in 0..(EMB_WINDOW - 1) {
            gate.push_embedding(emb_with(i as f32));
            assert!(!gate.is_ready());
            assert_eq!(gate.evaluate(0.99), None);
        }

        gate.push_embedding(emb_with(15.0));
        assert!(gate.is_ready());
        assert_eq!(gate.evaluate(0.59), None);
        assert_eq!(gate.cooldown(), 0);
        assert_eq!(gate.evaluate(f32::NAN), None);
        assert_eq!(gate.evaluate(0.60), Some(0.60));
        assert_eq!(gate.cooldown(), 19);
    }

    #[test]
    fn trigger_gate_patience_requires_consecutive_frames() {
        let mut gate = TriggerGate::new(WakeWordConfig {
            threshold: 0.8,
            patience: 2,
            cooldown_frames: 3,
        });
        for i in 0..EMB_WINDOW {
            gate.push_embedding(emb_with(i as f32));
        }

        assert_eq!(gate.evaluate(0.95), None);
        assert_eq!(gate.evaluate(0.50), None);
        assert_eq!(gate.evaluate(0.92), None);
        assert_eq!(gate.evaluate(0.85), Some(0.85));
        assert_eq!(gate.cooldown(), 3);
    }

    #[test]
    fn trigger_gate_cooldown_suppresses_and_recovers() {
        let mut gate = TriggerGate::new(WakeWordConfig {
            threshold: 0.6,
            patience: 1,
            cooldown_frames: 3,
        });
        for i in 0..EMB_WINDOW {
            gate.push_embedding(emb_with(i as f32));
        }

        assert_eq!(gate.evaluate(0.85), Some(0.85));
        assert_eq!(gate.cooldown(), 3);

        for expected_remaining in [2, 1, 0] {
            gate.push_embedding(emb_with(99.0));
            assert_eq!(gate.evaluate(0.95), None);
            assert_eq!(gate.cooldown(), expected_remaining);
        }

        gate.push_embedding(emb_with(100.0));
        assert_eq!(gate.evaluate(0.75), Some(0.75));
        assert_eq!(gate.cooldown(), 3);

        gate.reset();
        assert!(gate.is_empty());
        assert!(!gate.is_ready());
        assert_eq!(gate.cooldown(), 0);
        assert_eq!(gate.evaluate(0.99), None);
    }

    #[test]
    fn trigger_gate_rolling_window_evicts_oldest() {
        let mut gate = TriggerGate::new(WakeWordConfig::default());
        for i in 0..EMB_WINDOW {
            gate.push_embedding(emb_with(i as f32));
        }
        gate.push_embedding(emb_with(16.0));
        gate.push_embedding(emb_with(17.0));

        assert_eq!(gate.len(), EMB_WINDOW);
        let flat = gate.window_flat().expect("window should be ready");
        assert_eq!(flat.len(), EMB_WINDOW * EMB_DIM);
        for (slot, chunk) in flat.chunks_exact(EMB_DIM).enumerate() {
            let expected = (slot + 2) as f32;
            assert!(chunk.iter().all(|&v| v == expected), "slot {slot} mismatch");
        }
    }

    #[test]
    fn profile_enroll_and_roundtrip_json() {
        let base: Vec<f32> = (0..WINDOW_LEN).map(|i| ((i % 23) as f32 - 11.0) * 0.1).collect();
        let w1 = base.clone();
        let w2: Vec<f32> = base.iter().enumerate().map(|(i, v)| v + (i % 5) as f32 * 0.01).collect();
        let w3: Vec<f32> = base.iter().enumerate().map(|(i, v)| v - (i % 7) as f32 * 0.01).collect();

        let profile = WakeWordProfile::from_windows("hey cadence", vec![w1, w2, w3]).unwrap();
        assert!(profile.threshold >= 0.58 && profile.threshold <= 0.82);

        let dir = std::env::temp_dir().join(format!("cad-ww-profile-{}", std::process::id()));
        let path = dir.join("wakeword_profile.json");
        profile.save(&path).unwrap();
        let loaded = WakeWordProfile::load(&path).unwrap();
        assert_eq!(loaded, profile);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(loaded.score(&base) >= loaded.threshold);
        assert_eq!(loaded.score(&vec![0.0; WINDOW_LEN]), 0.0);
        // Negated pattern should score <= 0 (clamped to 0.0).
        let neg: Vec<f32> = base.iter().map(|v| -v).collect();
        assert!(loaded.score(&neg) < loaded.threshold);

        // Legacy profile JSON without new few-shot fields deserializes cleanly.
        let legacy_json = br#"{"phrase":"hey jarvis","threshold":0.7,"prototypes":[]}"#;
        let mut legacy_val: serde_json::Value = serde_json::from_slice(legacy_json).unwrap();
        legacy_val["prototypes"] = serde_json::json!([base]);
        let parsed: WakeWordProfile = serde_json::from_value(legacy_val).unwrap();
        assert_eq!(parsed.phrase, "hey jarvis");
        assert!(parsed.linear_weights.is_none());
        assert!(parsed.is_custom_phrase || !is_default_wake_phrase(&parsed.phrase));
    }

    #[test]
    fn few_shot_training_separates_custom_phrase_from_negative_speech() {
        let pos1: Vec<f32> = (0..WINDOW_LEN)
            .map(|i| if i % 4 == 0 { 1.0 } else { 0.05 })
            .collect();
        let pos2: Vec<f32> = (0..WINDOW_LEN)
            .map(|i| if i % 4 == 0 { 0.95 } else { 0.08 })
            .collect();
        let pos3: Vec<f32> = (0..WINDOW_LEN)
            .map(|i| if i % 4 == 0 { 1.05 } else { 0.02 })
            .collect();
        let neg1: Vec<f32> = (0..WINDOW_LEN)
            .map(|i| if i % 4 == 1 { 1.0 } else { -0.1 })
            .collect();
        let neg2: Vec<f32> = (0..WINDOW_LEN)
            .map(|i| if i % 4 == 2 { 1.0 } else { -0.05 })
            .collect();

        let profile = WakeWordProfile::train_few_shot(
            "hey nova",
            vec![pos1.clone(), pos2, pos3],
            vec![neg1.clone(), neg2.clone()],
        )
        .unwrap();

        assert!(profile.is_custom_phrase);
        assert_eq!(profile.negative_count, 2);
        assert!(profile.linear_weights.is_some());
        assert!(profile.score(&pos1) >= profile.threshold);
        assert!(profile.score(&neg1) < profile.threshold);
        assert!(profile.score(&neg2) < profile.threshold);
    }

    fn wakeword_models_dir() -> Option<std::path::PathBuf> {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../models/pipeline");
        if repo.join("melspectrogram.onnx").exists()
            && repo.join("embedding_model.onnx").exists()
            && repo.join("hey_cadence.onnx").exists()
        {
            return Some(repo);
        }
        #[cfg(target_os = "macos")]
        if let Ok(home) = std::env::var("HOME") {
            let app = std::path::PathBuf::from(home).join("Library/Application Support/dev.cadence.desktop/models/pipeline");
            if app.join("melspectrogram.onnx").exists()
                && app.join("embedding_model.onnx").exists()
                && app.join("hey_cadence.onnx").exists()
            {
                return Some(app);
            }
        }
        None
    }

    #[test]
    fn real_onnx_silence_does_not_trigger() {
        let Some(pipeline_dir) = wakeword_models_dir() else {
            return;
        };
        let mel_path = pipeline_dir.join("melspectrogram.onnx");
        let emb_path = pipeline_dir.join("embedding_model.onnx");
        let model_path = pipeline_dir.join("hey_cadence.onnx");

        let mut detector =
            WakeWordDetector::load(&mel_path, &emb_path, Some(&model_path), None, WakeWordConfig::default())
                .expect("failed to load wakeword pipeline");

        // Step 0 uses constant [1, 1760] mel input shape (480 zero left_context + 1280 chunk).
        let step0 = vec![0.0f32; STEP_SAMPLES];
        assert_eq!(detector.push(&step0).expect("step 0"), None);
        assert_eq!(detector.mel_in.len(), LEFT_CONTEXT_SAMPLES + STEP_SAMPLES);
        assert_eq!(detector.onnx_steps, 1);

        // 3 seconds of 16 kHz silence pushed in uneven chunks fills the 16-frame window then engages bypass.
        let silence = vec![0.0f32; 16_000 * 3];
        for chunk in silence.chunks(500) {
            let triggered = detector.push(chunk).expect("wakeword inference failed");
            assert_eq!(triggered, None, "silence triggered wakeword: {triggered:?}");
        }
        assert!(detector.gate.is_ready(), "pipeline did not fill 16-frame embedding window");
        assert!(
            detector.onnx_steps < 30,
            "silence bypass did not skip ONNX steps: onnx_steps={}",
            detector.onnx_steps
        );

        // Non-silent onset (>= -55 dBFS) immediately exits silence bypass and increments onnx_steps.
        let before_onset = detector.onnx_steps;
        let onset: Vec<f32> = (0..STEP_SAMPLES)
            .map(|i| 0.05 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 16_000.0).sin())
            .collect();
        let _ = detector.push(&onset).expect("speech onset");
        assert_eq!(detector.onnx_steps, before_onset + 1);
        assert_eq!(detector.silent_steps, 0);

        detector.reset();
        assert!(!detector.gate.is_ready());
        assert!(detector.pending_audio.is_empty());
        assert!(detector.mel_buf.is_empty());
        assert_eq!(detector.left_context, [0.0; LEFT_CONTEXT_SAMPLES]);
        assert_eq!(detector.silent_steps, 0);
    }

    #[test]
    fn prepare_step_maintains_fixed_1760_input_and_silence_bypass() {
        let mut left_context = [0.0f32; LEFT_CONTEXT_SAMPLES];
        let mut mel_in = Vec::with_capacity(LEFT_CONTEXT_SAMPLES + STEP_SAMPLES);
        let mut silent_steps = 0usize;

        // Step 0 starts with 480 zero left-context + 1280 chunk = 1760 samples.
        let mut step0 = [0.0005f32; STEP_SAMPLES]; // < -55 dBFS (0.00178)
        step0[STEP_SAMPLES - 1] = 0.0009;
        assert!(!prepare_step(&step0, &mut left_context, &mut mel_in, &mut silent_steps, true, true, true));
        assert_eq!(mel_in.len(), LEFT_CONTEXT_SAMPLES + STEP_SAMPLES);
        assert!(mel_in[..LEFT_CONTEXT_SAMPLES].iter().all(|&x| x == 0.0));
        assert_eq!(silent_steps, 1);

        // Sustained silence past SILENCE_BYPASS_STEPS engages bypass while keeping left_context fresh.
        let quiet_tail = [0.0004f32; STEP_SAMPLES];
        for _ in 0..SILENCE_BYPASS_STEPS {
            let _ = prepare_step(&quiet_tail, &mut left_context, &mut mel_in, &mut silent_steps, true, true, true);
        }
        assert!(silent_steps > SILENCE_BYPASS_STEPS);
        let mut pre_onset = [0.0006f32; STEP_SAMPLES];
        pre_onset[STEP_SAMPLES - 1] = 0.0012;
        assert!(prepare_step(&pre_onset, &mut left_context, &mut mel_in, &mut silent_steps, true, true, true));

        // Speech onset (>= 0.00178) immediately disables bypass and uses the clean pre-onset left_context.
        let speech = [0.05f32; STEP_SAMPLES];
        assert!(!prepare_step(&speech, &mut left_context, &mut mel_in, &mut silent_steps, true, true, true));
        assert_eq!(silent_steps, 0);
        assert_eq!(mel_in.len(), LEFT_CONTEXT_SAMPLES + STEP_SAMPLES);
        assert!((mel_in[LEFT_CONTEXT_SAMPLES - 1] - 0.0012 * INT16_SCALE).abs() < 1e-3);
        assert!((mel_in[LEFT_CONTEXT_SAMPLES] - 0.05 * INT16_SCALE).abs() < 1e-3);
    }
}
