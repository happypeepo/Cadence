//! Log-mel frontend, ported from mlx-audio's `CohereAudioFrontend` (cohere_asr/audio.py) with Nano's
//! settings: 16 kHz, n_fft 512, 400-sample Hann window, hop 160, 128 slaney mels, pre-emphasis 0.97,
//! dither 1e-5, per-feature normalization.
//! Everything runs as MLX ops, lazily, in the same order as Python.

use anyhow::Result;
use mlx_rs::ops::{self, indexing::IndexOp};
use mlx_rs::{fft::rfft, random, Array};

include!("filters.rs");
const DITHER: f32 = 1e-5;

pub struct Frontend {
    window: Array,  // N_FFT, the Hann window centered with zeros
    filters: Array, // N_MELS x N_FREQS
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
        let filters = Array::from_slice(&slaney_filters(), &[N_MELS as i32, N_FREQS as i32]);
        Self { window: Array::from_slice(&window, &[N_FFT as i32]), filters }
    }

    /// Features [frames, N_MELS] (f32, lazy: nothing is evaluated) and the valid frame count, for one
    /// mono 16 kHz waveform. Frames past the valid count are 0. Every step is an MLX op in Python's order,
    /// so the whole frontend runs on the GPU inside the encoder's first eval. An earlier version did
    /// pre-emphasis, framing, log and normalization on the CPU; its GPU-CPU round trips made a request
    /// after the GPU had idled ~50% slower than Python's (docs/plan.md).
    pub fn mel(&self, waveform: &[f32]) -> Result<(Array, usize)> {
        let n = waveform.len();
        anyhow::ensure!(n > 0, "empty waveform");
        let f = |v: f32| Array::from_f32(v);
        // Same key as Python: mx.random.key(len(waveform)).
        let key = random::key(n as u64)?;
        let noise = random::normal::<f32>(&[n as i32][..], None, None, &key)?;
        let x = Array::from_slice(waveform, &[n as i32]).add(f(DITHER).multiply(&noise)?)?;
        let x = if n > 1 {
            let rest = x.index(1..).subtract(f(PREEMPH).multiply(x.index(..n as i32 - 1))?)?;
            ops::concatenate(&[x.index(..1), rest], 0)?
        } else {
            x
        };
        let pad = (N_FFT / 2) as i32;
        let x = ops::pad(&x, &[(pad, pad)][..], None, None)?; // pad_mode="constant"
        let frames = 1 + n / HOP; // padded length n + N_FFT, frames of N_FFT every HOP
        let framed = x.as_strided(&[frames as i32, N_FFT as i32][..], &[HOP as i64, 1][..], None)?;
        let spec = rfft(framed.multiply(&self.window)?, None, None)?;
        let mel = self.filters.matmul(spec.abs()?.square()?.t())?; // N_MELS x frames, as Python's fb @ power.T
        let mut mel = mel.add(f(LOG_GUARD))?.log()?;

        // Per-feature normalization over the valid frames (unbiased std), then zero the rest.
        let valid = (n / HOP).min(frames);
        if valid > 0 {
            let v = mel.index((.., ..valid as i32));
            let mean = v.mean_axis(1, true)?;
            let std = if valid > 1 {
                v.subtract(&mean)?.power(f(2.0))?.sum_axis(1, true)?.divide(f((valid - 1) as f32))?.sqrt()?
            } else {
                ops::zeros_like(&mean)?.sqrt()?
            };
            mel = mel.subtract(&mean)?.divide(std.add(f(NORM_EPS))?)?;
        }
        if valid < frames {
            let keep = ops::arange::<_, i32>(None, frames as i32, None)?.lt(f(valid as f32).as_dtype(mlx_rs::Dtype::Int32)?)?;
            mel = ops::select(&keep.reshape(&[1, frames as i32])?, &mel, f(0.0))?;
        }
        Ok((mel.t(), valid))
    }

    /// `mel`, evaluated: (features row-major frames x N_MELS, frames, valid frames).
    pub fn features(&self, waveform: &[f32]) -> Result<(Vec<f32>, usize, usize)> {
        let (mel, valid) = self.mel(waveform)?;
        let mel = mel.contiguous()?; // the transpose is a view; as_slice needs row-major
        mel.eval()?;
        Ok((mel.as_slice::<f32>().to_vec(), mel.shape()[0] as usize, valid))
    }
}
