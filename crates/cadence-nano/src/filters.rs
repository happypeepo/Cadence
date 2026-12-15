pub const SAMPLE_RATE: usize = 16_000;
pub const N_MELS: usize = 128;
const N_FFT: usize = 512;
const WIN: usize = 400;
const HOP: usize = 160;
const PREEMPH: f32 = 0.97;
const LOG_GUARD: f32 = 5.960_464_5e-8; // 2**-24
const NORM_EPS: f32 = 1e-5;
const N_FREQS: usize = N_FFT / 2 + 1;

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
