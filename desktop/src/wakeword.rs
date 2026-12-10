//! Streaming openWakeWord ONNX wake-word detector ("Hey Cadence").
//!
//! Runs the three-stage openWakeWord pipeline over 16 kHz mono `f32` audio in 80 ms (1280-sample)
//! steps: `melspectrogram.onnx` (with 480-sample / 3-hop left context) -> 76-frame mel FIFO ->
//! `embedding_model.onnx` -> 16-frame `[16, 96]` embedding window -> `hey_cadence.onnx` classifier,
//! gated by [`TriggerGate`] for threshold and cooldown suppression.

use std::collections::VecDeque;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use ort::session::Session;
use ort::value::Tensor;

/// 80 ms hop at 16 kHz.
pub const STEP_SAMPLES: usize = 1280;
/// 3 * 160-sample STFT hop left context so `melspectrogram.onnx` emits 8 frames per 1280-sample step.
const LEFT_CONTEXT_SAMPLES: usize = 480;
const MEL_FRAMES: usize = 76;
const MEL_BINS: usize = 32;
pub const EMB_WINDOW: usize = 16;
pub const EMB_DIM: usize = 96;
const INT16_SCALE: f32 = 32767.0;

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

    /// Returns the flattened `[16, 96]` window (oldest-to-newest) when all 16 embeddings are present.
    pub fn window_flat(&self) -> Option<Vec<f32>> {
        if !self.is_ready() {
            return None;
        }
        let mut flat = Vec::with_capacity(EMB_WINDOW * EMB_DIM);
        for emb in &self.embeddings {
            flat.extend_from_slice(emb);
        }
        Some(flat)
    }

    /// Gates a classifier score: triggers only with 16 embeddings, zero cooldown, and `patience`
    /// consecutive frames with `score >= threshold`.
    pub fn evaluate(&mut self, score: f32) -> Option<f32> {
        if !self.is_ready() {
            self.streak = 0;
            return None;
        }
        if self.cooldown > 0 {
            self.cooldown -= 1;
            self.streak = 0;
            return None;
        }
        if score >= self.cfg.threshold {
            self.streak += 1;
            if self.streak >= self.cfg.patience.max(1) {
                self.streak = 0;
                self.cooldown = self.cfg.cooldown_frames;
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
    cls_session: Session,
    pending_audio: Vec<f32>,
    left_context: Vec<f32>,
    mel_buf: VecDeque<[f32; MEL_BINS]>,
    gate: TriggerGate,
}

impl WakeWordDetector {
    /// Loads the melspectrogram, speech-embedding, and wake-word classifier ONNX models.
    pub fn load(
        mel_path: &Path,
        emb_path: &Path,
        model_path: &Path,
        cfg: WakeWordConfig,
    ) -> Result<Self> {
        let env = crate::ort_env()?;
        let mel_session = Session::builder(env)?
            .commit_from_file(mel_path)
            .with_context(|| format!("failed to load melspectrogram model {}", mel_path.display()))?;
        let emb_session = Session::builder(env)?
            .commit_from_file(emb_path)
            .with_context(|| format!("failed to load embedding model {}", emb_path.display()))?;
        let cls_session = Session::builder(env)?
            .commit_from_file(model_path)
            .with_context(|| format!("failed to load wakeword model {}", model_path.display()))?;

        Ok(Self {
            mel_session,
            emb_session,
            cls_session,
            pending_audio: Vec::with_capacity(STEP_SAMPLES * 2),
            left_context: Vec::with_capacity(LEFT_CONTEXT_SAMPLES),
            mel_buf: VecDeque::with_capacity(MEL_FRAMES),
            gate: TriggerGate::new(cfg),
        })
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
        self.left_context.clear();
        self.mel_buf.clear();
        self.gate.reset();
    }

    fn step_frame(&mut self, chunk: &[f32; STEP_SAMPLES]) -> Result<Option<f32>> {
        let mut mel_input = Vec::with_capacity(self.left_context.len() + STEP_SAMPLES);
        mel_input.extend_from_slice(&self.left_context);
        mel_input.extend(chunk.iter().map(|&s| s * INT16_SCALE));

        self.left_context.clear();
        self.left_context.extend(
            chunk[STEP_SAMPLES - LEFT_CONTEXT_SAMPLES..]
                .iter()
                .map(|&s| s * INT16_SCALE),
        );

        let n_samples = mel_input.len();
        let mel_tensor = Tensor::from_array(([1usize, n_samples], mel_input))?;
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

        let mut emb_input = Vec::with_capacity(MEL_FRAMES * MEL_BINS);
        for row in &self.mel_buf {
            emb_input.extend_from_slice(row);
        }
        let emb_tensor = Tensor::from_array(([1usize, MEL_FRAMES, MEL_BINS, 1], emb_input))?;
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

        let Some(cls_input) = self.gate.window_flat() else {
            return Ok(None);
        };
        let cls_tensor = Tensor::from_array(([1usize, EMB_WINDOW, EMB_DIM], cls_input))?;
        let cls_outputs = self.cls_session.run(ort::inputs!["input" => cls_tensor])?;
        let (cls_shape, cls_data) = cls_outputs
            .get("output")
            .context("wakeword model missing 'output'")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            cls_data.len() == 1,
            "unexpected wakeword output shape: {cls_shape:?}"
        );

        Ok(self.gate.evaluate(cls_data[0]))
    }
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
    fn real_onnx_silence_does_not_trigger() {
        let pipeline_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../models/pipeline");
        let mel_path = pipeline_dir.join("melspectrogram.onnx");
        let emb_path = pipeline_dir.join("embedding_model.onnx");
        let model_path = pipeline_dir.join("hey_cadence.onnx");
        if !mel_path.exists() || !emb_path.exists() || !model_path.exists() {
            eprintln!(
                "skipping real_onnx_silence_does_not_trigger: missing model(s) in {}",
                pipeline_dir.display()
            );
            return;
        }

        let mut detector =
            WakeWordDetector::load(&mel_path, &emb_path, &model_path, WakeWordConfig::default())
                .expect("failed to load wakeword pipeline");

        // 3 seconds of 16 kHz silence pushed in uneven chunks (>25 steps) exercises all 3 ONNX stages.
        let silence = vec![0.0f32; 16_000 * 3];
        for chunk in silence.chunks(500) {
            let triggered = detector.push(chunk).expect("wakeword inference failed");
            assert_eq!(triggered, None, "silence triggered wakeword: {triggered:?}");
        }
        assert!(detector.gate.is_ready(), "pipeline did not fill 16-frame embedding window");

        detector.reset();
        assert!(!detector.gate.is_ready());
        assert!(detector.pending_audio.is_empty());
        assert!(detector.mel_buf.is_empty());
    }
}
