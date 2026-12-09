//! Log-mel frontend, ported from mlx-audio's `CohereAudioFrontend` (cohere_asr/audio.py) with Nano's
//! settings: 16 kHz, n_fft 512, 400-sample Hann window, hop 160, 128 slaney mels, pre-emphasis 0.97,
//! dither 1e-5, per-feature normalization.
//! Dither noise and the FFT run in MLX so the noise is bit-identical to Python's; the rest is plain Rust.

use anyhow::Result;
use mlx_rs::{fft::rfft, random, Array};

pub const SAMPLE_RATE: usize = 16_000;
pub const N_MELS: usize = 128;
const N_FFT: usize = 512;
const WIN: usize = 400;
const HOP: usize = 160;
const PREEMPH: f32 = 0.97;
const DITHER: f32 = 1e-5;
const LOG_GUARD: f32 = 5.960_464_5e-8; // 2**-24
const NORM_EPS: f32 = 1e-5;
const N_FREQS: usize = N_FFT / 2 + 1;

pub struct Frontend {
    window: Vec<f32>,   // N_FFT, the Hann window centered with zeros
    filters: Vec<f32>, // N_MELS x N_FREQS, row-major
}

impl Default for Frontend {
    fn default() -> Self {
        Self::new()
    }
}

impl Frontend {
    pub fn new() -> Self {
        // Symmetric Hann (periodic=False), computed in f64 like mlx-audio's Python loop.
        let mut window = vec![0f32; N_FFT];
        let left = (N_FFT - WIN) / 2;
        for n in 0..WIN {
            window[left + n] = (0.5 * (1.0 - (2.0 * std::f64::consts::PI * n as f64 / (WIN - 1) as f64).cos())) as f32;
        }
        Self { window, filters: slaney_filters() }
    }

    /// Features (frames x N_MELS, row-major) and the valid frame count, for one mono 16 kHz waveform.
    /// Frames past the valid count are 0, as in Python.
    pub fn features(&self, waveform: &[f32]) -> Result<(Vec<f32>, usize, usize)> {
        let n = waveform.len();
        anyhow::ensure!(n > 0, "empty waveform");
        // Same key as Python: mx.random.key(len(waveform)).
        let key = random::key(n as u64)?;
        let noise = random::normal::<f32>(&[n as i32][..], None, None, &key)?;
        noise.eval()?;
        let x: Vec<f32> = waveform.iter().zip(noise.as_slice::<f32>()).map(|(w, z)| w + DITHER * z).collect();

        // Pre-emphasis, then center padding with zeros (pad_mode="constant").
        let pad = N_FFT / 2;
        let mut padded = vec![0f32; n + 2 * pad];
        padded[pad] = x[0];
        for i in 1..n {
            padded[pad + i] = x[i] - PREEMPH * x[i - 1];
        }
        let frames = 1 + (padded.len() - N_FFT) / HOP;
        let mut windowed = vec![0f32; frames * N_FFT];
        for f in 0..frames {
            let src = &padded[f * HOP..f * HOP + N_FFT];
            for (k, (s, w)) in src.iter().zip(&self.window).enumerate() {
                windowed[f * N_FFT + k] = s * w;
            }
        }
        let spec = rfft(Array::from_slice(&windowed, &[frames as i32, N_FFT as i32]), None, None)?;
        let power = spec.abs()?.square()?;
        power.eval()?;
        let power = power.as_slice::<f32>(); // frames x N_FREQS

        // log(fb @ power.T), stored transposed: frames x N_MELS.
        let mut mel = vec![0f32; frames * N_MELS];
        for f in 0..frames {
            let p = &power[f * N_FREQS..(f + 1) * N_FREQS];
            for m in 0..N_MELS {
                let fb = &self.filters[m * N_FREQS..(m + 1) * N_FREQS];
                let e: f32 = fb.iter().zip(p).map(|(a, b)| a * b).sum();
                mel[f * N_MELS + m] = (e + LOG_GUARD).ln();
            }
        }

        // Per-feature normalization over the valid frames (unbiased std), then zero the rest.
        let valid = (n / HOP).min(frames);
        if valid > 0 {
            for m in 0..N_MELS {
                let mean = (0..valid).map(|f| mel[f * N_MELS + m]).sum::<f32>() / valid as f32;
                let var = if valid > 1 {
                    (0..valid).map(|f| (mel[f * N_MELS + m] - mean).powi(2)).sum::<f32>() / (valid - 1) as f32
                } else {
                    0.0
                };
                let std = var.sqrt();
                for f in 0..valid {
                    mel[f * N_MELS + m] = (mel[f * N_MELS + m] - mean) / (std + NORM_EPS);
                }
            }
        }
        mel[valid * N_MELS..].fill(0.0);
        Ok((mel, frames, valid))
    }
}

/// Slaney-scale, slaney-normalized triangular filters (N_MELS x N_FREQS), as mlx-audio's `mel_filters`.
/// The mel endpoints are f64 (Python floats there); everything after is f32 like Python's MLX ops,
/// which matters for the top filter (a pure f64 build was off by up to 1e-3 in mel bin 127).
fn slaney_filters() -> Vec<f32> {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    let hz_to_mel = |f: f64| if f >= MIN_LOG_HZ { min_log_mel + (f / MIN_LOG_HZ).ln() / logstep } else { f / F_SP };
    let (m_min, m_max) = (hz_to_mel(0.0) as f32, hz_to_mel(SAMPLE_RATE as f64 / 2.0) as f32);
    let (min_log_mel, logstep) = (min_log_mel as f32, logstep as f32);
    let linspace = |a: f32, b: f32, n: usize| -> Vec<f32> {
        let step = (b - a) / (n - 1) as f32;
        (0..n).map(|i| a + i as f32 * step).collect()
    };
    let f_pts: Vec<f32> = linspace(m_min, m_max, N_MELS + 2)
        .into_iter()
        .map(|m| if m >= min_log_mel { MIN_LOG_HZ as f32 * (logstep * (m - min_log_mel)).exp() } else { F_SP as f32 * m })
        .collect();
    let all_freqs = linspace(0.0, (SAMPLE_RATE / 2) as f32, N_FREQS);
    let mut fb = vec![0f32; N_MELS * N_FREQS];
    for m in 0..N_MELS {
        let enorm = 2.0 / (f_pts[m + 2] - f_pts[m]);
        for (k, &f) in all_freqs.iter().enumerate() {
            let down = (f - f_pts[m]) / (f_pts[m + 1] - f_pts[m]);
            let up = (f_pts[m + 2] - f) / (f_pts[m + 2] - f_pts[m + 1]);
            fb[m * N_FREQS + k] = down.min(up).max(0.0) * enorm;
        }
    }
    fb
}
