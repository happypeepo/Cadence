//! Local acoustic speaker diarization using an optional ONNX speaker embedding model.
//!
//! Computes 80-bin log-mel FBank features (using `rustfft`, zero extra dependencies), extracts
//! L2-normalized speaker embeddings via `ort` when `speaker_embed.onnx` is installed locally, and
//! groups utterances with deterministic average-linkage agglomerative clustering.
//!
//! # Optional manifest template (do NOT add to `models.toml` until URL, size & SHA-256 are verified)
//! ```toml
//! [speaker-embed]
//! family = "wespeaker"
//! model = "models/pipeline"
//! license = "Apache-2.0"
//! runtime = "onnx"
//! source = "https://example.invalid/REPLACE_WITH_VERIFIED_COMMIT"
//! [speaker-embed.files]
//! "speaker_embed.onnx" = "REPLACE_WITH_VERIFIED_SHA256_HEX"
//! ```

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{bail, ensure, Context, Result};
use ort::session::Session;
use ort::value::TensorRef;
use rustfft::{num_complex::Complex, Fft, FftPlanner};

pub const MODEL_FILENAME: &str = "speaker_embed.onnx";
pub const SAMPLE_RATE: usize = 16_000;
pub const FBANK_BINS: usize = 80;
pub const DEFAULT_COSINE_THRESHOLD: f32 = 0.60;
pub const DEFAULT_MAX_SPEAKERS: usize = 8;
pub const MIN_EMBED_DURATION_S: f64 = 0.6;
// Kaldi / WeSpeaker FBank expects 16-bit PCM amplitude range so quiet speech stays well above log floor.
const PCM_SCALE: f32 = 32768.0;

const WIN_LEN: usize = 400; // 25 ms at 16 kHz
const HOP_LEN: usize = 160; // 10 ms at 16 kHz
const N_FFT: usize = 512;
const N_BINS: usize = N_FFT / 2 + 1;
const PRE_EMPHASIS: f32 = 0.97;
const MIN_MEL_HZ: f64 = 20.0;
const MAX_MEL_HZ: f64 = 7600.0;

fn ort_err<R>(e: ort::Error<R>) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

/// Locates the optional local speaker embedding ONNX model, if installed.
pub fn find_model_path(models_root: &Path, config_dir: &Path) -> Option<PathBuf> {
    [
        models_root.join("models/pipeline").join(MODEL_FILENAME),
        config_dir.join("models/pipeline").join(MODEL_FILENAME),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Actionable error message when diarization is requested without an installed embedding model.
pub fn model_install_message(config_dir: &Path) -> String {
    let dest = config_dir.join("models/pipeline").join(MODEL_FILENAME);
    format!(
        "Speaker diarization model not installed. Enable Identify speakers while online to download WeSpeaker ResNet34-LM (~26.5 MB, CC-BY-4.0) automatically to {}",
        dest.display()
    )
}

struct FbankExtractor {
    window: [f32; WIN_LEN],
    mel_filters: Vec<f32>,
    mel_ranges: [(usize, usize); FBANK_BINS],
    fft: Arc<dyn Fft<f32>>,
}

impl FbankExtractor {
    fn new() -> Self {
        let mut window = [0.0f32; WIN_LEN];
        for (i, w) in window.iter_mut().enumerate() {
            // Hamming window matching Kaldi / WeSpeaker FBank defaults.
            *w = (0.54 - 0.46 * (2.0 * PI * i as f64 / (WIN_LEN - 1) as f64).cos()) as f32;
        }

        let hz_to_mel = |f: f64| 2595.0 * (1.0 + f / 700.0).log10();
        let mel_to_hz = |m: f64| 700.0 * (10.0_f64.powf(m / 2595.0) - 1.0);

        let m_min = hz_to_mel(MIN_MEL_HZ);
        let m_max = hz_to_mel(MAX_MEL_HZ);
        let f_pts: Vec<f64> = (0..FBANK_BINS + 2)
            .map(|i| mel_to_hz(m_min + (m_max - m_min) * i as f64 / (FBANK_BINS + 1) as f64))
            .collect();
        let fft_freqs: Vec<f64> = (0..N_BINS)
            .map(|b| b as f64 * SAMPLE_RATE as f64 / N_FFT as f64)
            .collect();

        let mut mel_filters = vec![0.0f32; FBANK_BINS * N_BINS];
        let mut mel_ranges = [(0usize, 0usize); FBANK_BINS];
        for m in 0..FBANK_BINS {
            let (f_lo, f_mid, f_hi) = (f_pts[m], f_pts[m + 1], f_pts[m + 2]);
            let mut start = N_BINS;
            let mut end = 0usize;
            for (b, &f) in fft_freqs.iter().enumerate() {
                let w = if f >= f_lo && f <= f_mid && f_mid > f_lo {
                    (f - f_lo) / (f_mid - f_lo)
                } else if f > f_mid && f <= f_hi && f_hi > f_mid {
                    (f_hi - f) / (f_hi - f_mid)
                } else {
                    0.0
                };
                if w > 0.0 {
                    mel_filters[m * N_BINS + b] = w as f32;
                    start = start.min(b);
                    end = b + 1;
                }
            }
            mel_ranges[m] = if start < end { (start, end) } else { (0, 0) };
        }

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(N_FFT);
        Self { window, mel_filters, mel_ranges, fft }
    }
}

fn fbank_extractor() -> &'static FbankExtractor {
    static EXTRACTOR: OnceLock<FbankExtractor> = OnceLock::new();
    EXTRACTOR.get_or_init(FbankExtractor::new)
}

/// Extracts CMN-normalized 80-bin log-mel FBank features in `[frames, 80]` row-major order.
pub fn log_mel_fbank_80(pcm_16k: &[f32]) -> (usize, Vec<f32>) {
    let ext = fbank_extractor();
    let padded_buf;
    let samples = if pcm_16k.len() < WIN_LEN {
        let mut buf = vec![0.0f32; WIN_LEN];
        buf[..pcm_16k.len()].copy_from_slice(pcm_16k);
        padded_buf = buf;
        padded_buf.as_slice()
    } else {
        pcm_16k
    };

    let n_frames = (samples.len() - WIN_LEN) / HOP_LEN + 1;
    let mut out = vec![0.0f32; n_frames * FBANK_BINS];
    let mut fft_buf = [Complex::new(0.0f32, 0.0f32); N_FFT];
    let mut scratch = vec![Complex::new(0.0f32, 0.0f32); ext.fft.get_inplace_scratch_len()];
    let mut power = [0.0f32; N_BINS];

    for frame in 0..n_frames {
        let start = frame * HOP_LEN;
        let frame_slice = &samples[start..start + WIN_LEN];
        let mean = frame_slice.iter().copied().sum::<f32>() / WIN_LEN as f32 * PCM_SCALE;

        fft_buf.fill(Complex::new(0.0, 0.0));
        let mut prev = frame_slice[0] * PCM_SCALE - mean;
        for (i, &s) in frame_slice.iter().enumerate() {
            let cur = s * PCM_SCALE - mean;
            let pre = if i == 0 {
                cur * (1.0 - PRE_EMPHASIS)
            } else {
                cur - PRE_EMPHASIS * prev
            };
            prev = cur;
            fft_buf[i] = Complex::new(pre * ext.window[i], 0.0);
        }

        ext.fft.process_with_scratch(&mut fft_buf, &mut scratch);
        for (b, c) in fft_buf[..N_BINS].iter().enumerate() {
            power[b] = c.re * c.re + c.im * c.im;
        }

        let row_out = &mut out[frame * FBANK_BINS..(frame + 1) * FBANK_BINS];
        for (m, dst) in row_out.iter_mut().enumerate() {
            let (b0, b1) = ext.mel_ranges[m];
            let filt = &ext.mel_filters[m * N_BINS..];
            let mut energy = 0.0f32;
            for b in b0..b1 {
                energy += filt[b] * power[b];
            }
            *dst = energy.max(1e-10).ln();
        }
    }

    // Per-utterance cepstral mean normalization across time for each mel bin.
    if n_frames > 0 {
        let inv = 1.0 / n_frames as f32;
        for m in 0..FBANK_BINS {
            let mut sum = 0.0f32;
            for f in 0..n_frames {
                sum += out[f * FBANK_BINS + m];
            }
            let bin_mean = sum * inv;
            for f in 0..n_frames {
                out[f * FBANK_BINS + m] -= bin_mean;
            }
        }
    }

    (n_frames, out)
}

/// Optional ONNX speaker embedding extractor returning L2-normalized vectors.
pub struct SpeakerEmbedder {
    session: Session,
    input_name: String,
    output_name: String,
}

impl SpeakerEmbedder {
    pub fn load(path: &Path) -> Result<Self> {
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
            .commit_from_file(path)
            .with_context(|| format!("failed to load speaker embedder from {}", path.display()))?;
        let input_name = session
            .inputs()
            .first()
            .context("speaker embedder ONNX has no inputs")?
            .name()
            .to_owned();
        let output_name = session
            .outputs()
            .first()
            .context("speaker embedder ONNX has no outputs")?
            .name()
            .to_owned();
        Ok(Self { session, input_name, output_name })
    }

    /// Computes an L2-normalized speaker embedding for a 16 kHz mono utterance slice.
    pub fn embed(&mut self, pcm_16k: &[f32]) -> Result<Vec<f32>> {
        ensure!(!pcm_16k.is_empty(), "cannot embed empty audio segment");
        let (n_frames, feats) = log_mel_fbank_80(pcm_16k);
        let tensor = TensorRef::from_array_view(([1usize, n_frames, FBANK_BINS], feats.as_slice()))?;
        let outputs = self.session.run(ort::inputs![self.input_name.as_str() => tensor])?;
        let (_, slice) = outputs
            .get(&self.output_name)
            .context("speaker embedder missing expected output tensor")?
            .try_extract_tensor::<f32>()?;
        if slice.is_empty() {
            bail!("speaker embedder returned empty embedding");
        }
        Ok(l2_normalize(slice))
    }
}

fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>().sqrt();
    if norm <= 1e-12 || !norm.is_finite() {
        return vec![0.0; v.len()];
    }
    let inv = (1.0 / norm) as f32;
    v.iter().map(|&x| x * inv).collect()
}

/// Cosine similarity in `[-1, 1]`; returns `0.0` if either vector is zero-length or degenerate.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xd = x as f64;
        let yd = y as f64;
        dot += xd * yd;
        na += xd * xd;
        nb += yd * yd;
    }
    let denom = (na * nb).sqrt();
    if denom <= 1e-12 || !denom.is_finite() {
        return 0.0;
    }
    (dot / denom).clamp(-1.0, 1.0) as f32
}

/// Deterministic average-linkage agglomerative speaker clustering ordered by first appearance.
///
/// Segments shorter than `MIN_EMBED_DURATION_S` (0.6 s) are excluded from cluster formation and
/// inherit their nearest-neighbor longer segment's cluster (cosine similarity, breaking ties by
/// temporal proximity). Returned labels are compact `0, 1, 2, ...` ordered by first appearance.
pub fn cluster_speakers(
    embeddings: &[Vec<f32>],
    durations_s: &[f64],
    cosine_threshold: f32,
    max_speakers: usize,
) -> Vec<usize> {
    let n = embeddings.len();
    if n == 0 {
        return Vec::new();
    }

    let max_clusters = max_speakers.max(1);
    let mut long_indices = Vec::new();
    let mut short_indices = Vec::new();
    for i in 0..n {
        let dur = durations_s.get(i).copied().unwrap_or(0.0);
        if dur >= MIN_EMBED_DURATION_S {
            long_indices.push(i);
        } else {
            short_indices.push(i);
        }
    }

    if long_indices.is_empty() {
        return vec![0; n];
    }

    // Precompute symmetric pairwise cosine similarity matrix.
    let mut sim = vec![0.0f32; n * n];
    for i in 0..n {
        sim[i * n + i] = 1.0;
        for j in (i + 1)..n {
            let s = cosine_similarity(&embeddings[i], &embeddings[j]);
            sim[i * n + j] = s;
            sim[j * n + i] = s;
        }
    }

    let mut clusters: Vec<Vec<usize>> = long_indices.iter().map(|&i| vec![i]).collect();
    while clusters.len() > 1 {
        let mut best_pair = (0usize, 1usize);
        let mut best_sim = f32::NEG_INFINITY;
        for c1 in 0..clusters.len() {
            for c2 in (c1 + 1)..clusters.len() {
                let mut sum = 0.0f64;
                for &a in &clusters[c1] {
                    for &b in &clusters[c2] {
                        sum += sim[a * n + b] as f64;
                    }
                }
                let avg = (sum / (clusters[c1].len() * clusters[c2].len()) as f64) as f32;
                if avg > best_sim {
                    best_sim = avg;
                    best_pair = (c1, c2);
                }
            }
        }
        if best_sim < cosine_threshold && clusters.len() <= max_clusters {
            break;
        }
        let (c1, c2) = best_pair;
        let merged = clusters.remove(c2);
        clusters[c1].extend(merged);
    }

    let mut raw_labels = vec![0usize; n];
    for (cid, members) in clusters.iter().enumerate() {
        for &idx in members {
            raw_labels[idx] = cid;
        }
    }

    // Short (< 0.6 s) utterances inherit their nearest-neighbor longer segment's cluster.
    for &si in &short_indices {
        let mut best_long = long_indices[0];
        let mut best_s = sim[si * n + best_long];
        let mut best_dist = si.abs_diff(best_long);
        for &li in &long_indices[1..] {
            let s = sim[si * n + li];
            let dist = si.abs_diff(li);
            if s > best_s + 1e-6 || ((s - best_s).abs() <= 1e-6 && dist < best_dist) {
                best_s = s;
                best_dist = dist;
                best_long = li;
            }
        }
        raw_labels[si] = raw_labels[best_long];
    }

    // Relabel deterministically by first appearance (0, 1, 2, ...).
    let mut remap: Vec<Option<usize>> = vec![None; clusters.len()];
    let mut next_label = 0usize;
    let mut out = vec![0usize; n];
    for i in 0..n {
        let raw = raw_labels[i];
        let label = match remap[raw] {
            Some(existing) => existing,
            None => {
                let assigned = next_label;
                remap[raw] = Some(assigned);
                next_label += 1;
                assigned
            }
        };
        out[i] = label;
    }
    out
}

/// Online centroid-matching diarizer for live Notetaker segments, retaining embeddings
/// (~1 KB per segment, zero audio) so `finalize_clusters()` can refine the whole note at stop.
pub struct OnlineDiarizer {
    threshold: f32,
    max_speakers: usize,
    centroids: Vec<(Vec<f32>, usize)>,
    segment_ids: Vec<u64>,
    embeddings: Vec<Vec<f32>>,
    durations_s: Vec<f64>,
    last_label: usize,
}

impl OnlineDiarizer {
    pub fn new(threshold: f32, max_speakers: usize) -> Self {
        Self {
            threshold,
            max_speakers: max_speakers.max(1),
            centroids: Vec::new(),
            segment_ids: Vec::new(),
            embeddings: Vec::new(),
            durations_s: Vec::new(),
            last_label: 0,
        }
    }

    /// Assigns an immediate 0-based speaker cluster ID for a live segment.
    pub fn assign_live(&mut self, seg_id: u64, embedding: Vec<f32>, duration_s: f64) -> usize {
        self.segment_ids.push(seg_id);
        self.durations_s.push(duration_s);
        if duration_s < MIN_EMBED_DURATION_S && !self.centroids.is_empty() {
            self.embeddings.push(embedding);
            return self.last_label;
        }
        let label = if self.centroids.is_empty() {
            self.centroids.push((embedding.clone(), 1));
            0
        } else {
            let mut best_idx = 0usize;
            let mut best_sim = f32::NEG_INFINITY;
            for (idx, (centroid, _)) in self.centroids.iter().enumerate() {
                let s = cosine_similarity(centroid, &embedding);
                if s > best_sim {
                    best_sim = s;
                    best_idx = idx;
                }
            }
            if best_sim >= self.threshold || self.centroids.len() >= self.max_speakers {
                let (centroid, count) = &mut self.centroids[best_idx];
                let w = *count as f32;
                let mut updated = Vec::with_capacity(centroid.len());
                for (&c, &e) in centroid.iter().zip(embedding.iter()) {
                    updated.push(c * w + e);
                }
                *centroid = l2_normalize(&updated);
                *count += 1;
                best_idx
            } else {
                let idx = self.centroids.len();
                self.centroids.push((embedding.clone(), 1));
                idx
            }
        };
        self.embeddings.push(embedding);
        self.last_label = label;
        label
    }

    /// Runs full-meeting average-linkage clustering and returns `(seg_id, cluster_idx)` pairs.
    pub fn finalize_clusters(&self) -> Vec<(u64, usize)> {
        if self.embeddings.is_empty() {
            return Vec::new();
        }
        let labels = cluster_speakers(
            &self.embeddings,
            &self.durations_s,
            self.threshold,
            self.max_speakers,
        );
        self.segment_ids
            .iter()
            .copied()
            .zip(labels)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_mel_fbank_80_shape_and_cmn() {
        let tone: Vec<f32> = (0..SAMPLE_RATE)
            .map(|i| 0.2 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / SAMPLE_RATE as f32).sin())
            .collect();
        let (frames, feats) = log_mel_fbank_80(&tone);
        assert_eq!(frames, (SAMPLE_RATE - WIN_LEN) / HOP_LEN + 1);
        assert_eq!(feats.len(), frames * FBANK_BINS);
        assert!(feats.iter().all(|v| v.is_finite()));

        // Per-bin CMN should center each mel bin near zero.
        for m in 0..FBANK_BINS {
            let mean = (0..frames).map(|f| feats[f * FBANK_BINS + m]).sum::<f32>() / frames as f32;
            assert!(mean.abs() < 1e-4, "bin {m} mean={mean}");
        }

        // Sub-window input is zero-padded cleanly to 1 frame.
        let (short_frames, short_feats) = log_mel_fbank_80(&[0.01f32; 32]);
        assert_eq!(short_frames, 1);
        assert_eq!(short_feats.len(), FBANK_BINS);
    }

    #[test]
    fn agglomerative_clustering_separates_orthogonal_and_merges_close_speakers() {
        let embs = vec![
            vec![1.0, 0.0, 0.0],   // Speaker 0
            vec![0.0, 1.0, 0.0],   // Speaker 1 (orthogonal)
            vec![0.96, 0.28, 0.0], // Close to Speaker 0 (cos ≈ 0.96 >= 0.65)
            vec![0.2, 0.98, 0.0],  // Close to Speaker 1 (cos ≈ 0.98 >= 0.65)
            vec![0.0, 0.0, 1.0],   // Speaker 2 (orthogonal)
        ];
        let durs = vec![2.0, 1.8, 1.5, 2.2, 1.4];
        let labels = cluster_speakers(&embs, &durs, DEFAULT_COSINE_THRESHOLD, DEFAULT_MAX_SPEAKERS);
        assert_eq!(labels, vec![0, 1, 0, 1, 2]);

        // max_speakers caps total clusters even when orthogonal.
        let capped = cluster_speakers(&embs, &durs, DEFAULT_COSINE_THRESHOLD, 2);
        assert!(*capped.iter().max().unwrap() < 2);
        assert_eq!(capped[0], capped[2]);
        assert_eq!(capped[1], capped[3]);
    }

    #[test]
    fn short_segments_under_600ms_inherit_nearest_neighbor_speaker() {
        // Segment 1 is only 0.3 s ("yeah"): noisy embedding closer to Speaker 1 than Speaker 0.
        // Segment 3 is 0.4 s ("ok"): orthogonal zero-noise embedding, falls back to temporal neighbor (seg 2 = Speaker 1).
        let embs = vec![
            vec![1.0, 0.0],
            vec![0.2, 0.98],
            vec![0.0, 1.0],
            vec![0.0, 0.0],
        ];
        let durs = vec![2.0, 0.3, 1.5, 0.4];
        let labels = cluster_speakers(&embs, &durs, DEFAULT_COSINE_THRESHOLD, DEFAULT_MAX_SPEAKERS);
        assert_eq!(labels, vec![0, 1, 1, 1]);

        // When every segment is < 0.6 s, all deterministically share cluster 0.
        let all_short = cluster_speakers(&embs[..2], &[0.2, 0.3], DEFAULT_COSINE_THRESHOLD, 4);
        assert_eq!(all_short, vec![0, 0]);
    }

    #[test]
    fn online_diarizer_assigns_live_and_refines_on_finalize() {
        let mut d = OnlineDiarizer::new(DEFAULT_COSINE_THRESHOLD, DEFAULT_MAX_SPEAKERS);
        assert_eq!(d.assign_live(10, vec![1.0, 0.0, 0.0], 2.0), 0);
        // Short < 0.6 s utterance inherits previous speaker live.
        assert_eq!(d.assign_live(11, vec![0.1, 0.99, 0.0], 0.3), 0);
        assert_eq!(d.assign_live(12, vec![0.0, 1.0, 0.0], 2.1), 1);
        assert_eq!(d.assign_live(13, vec![0.97, 0.24, 0.0], 1.8), 0);

        let refined = d.finalize_clusters();
        assert_eq!(refined, vec![(10, 0), (11, 1), (12, 1), (13, 0)]);
    }

    #[test]
    fn log_mel_fbank_80_handles_quiet_speech_without_floor_collapse() {
        // -35 dBFS harmonic signal should stay well above 1e-10 floor after PCM_SCALE.
        let amp = 10.0_f32.powf(-35.0 / 20.0);
        let quiet: Vec<f32> = (0..SAMPLE_RATE)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                amp * ((2.0 * std::f32::consts::PI * 220.0 * t).sin()
                    + 0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin())
            })
            .collect();
        let (frames, feats) = log_mel_fbank_80(&quiet);
        assert!(frames > 50);
        let max_abs = feats.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(max_abs > 0.1, "expected dynamic FBank variance, got max_abs={max_abs}");
    }

    #[test]
    #[ignore = "downloads 26.5 MB WeSpeaker ONNX model from Hugging Face into a temp dir"]
    fn real_wespeaker_onnx_download_and_embed() {
        let dir = std::env::temp_dir().join(format!("cadence-diarize-smoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let model_path = crate::engine::ensure_diarize_model(&dir, |_, _| {})
            .expect("download & verify speaker_embed.onnx");
        let mut embedder = SpeakerEmbedder::load(&model_path).expect("load speaker_embed.onnx");

        let synth = |f0: f32| -> Vec<f32> {
            (0..(2 * SAMPLE_RATE))
                .map(|i| {
                    let t = i as f32 / SAMPLE_RATE as f32;
                    0.15 * ((2.0 * std::f32::consts::PI * f0 * t).sin()
                        + 0.6 * (2.0 * std::f32::consts::PI * f0 * 2.0 * t).sin()
                        + 0.3 * (2.0 * std::f32::consts::PI * f0 * 3.0 * t).sin())
                })
                .collect()
        };
        let e1 = embedder.embed(&synth(150.0)).expect("embed 150 Hz");
        let e2 = embedder.embed(&synth(320.0)).expect("embed 320 Hz");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(e1.len(), 256);
        assert_eq!(e2.len(), 256);
        let norm1 = e1.iter().map(|x| x * x).sum::<f32>().sqrt();
        let norm2 = e2.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm1 - 1.0).abs() < 1e-4, "norm1={norm1}");
        assert!((norm2 - 1.0).abs() < 1e-4, "norm2={norm2}");
        assert!(e1.iter().all(|v| v.is_finite()) && e2.iter().all(|v| v.is_finite()));
        eprintln!("WeSpeaker OK: dim={}, cos(150Hz, 320Hz)={:.4}", e1.len(), cosine_similarity(&e1, &e2));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "downloads 26.5 MB WeSpeaker ONNX model and synthesizes 3 macOS voices in a temp dir"]
    fn real_multispeaker_voice_diarization_accuracy() {
        use std::process::Command;

        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir = std::env::temp_dir().join(format!("cadence-diarize-eval-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = Cleanup(dir.clone());

        let list_out = Command::new("say").args(["-v", "?"]).output().expect("run say -v ?");
        let list_txt = String::from_utf8_lossy(&list_out.stdout);
        let available: Vec<String> = list_txt
            .lines()
            .filter_map(|l| l.split("  ").next().map(|s| s.trim().to_string()))
            .collect();
        let pick_voice = |candidates: &[&str]| -> String {
            candidates
                .iter()
                .find(|c| available.iter().any(|v| v == **c))
                .map(|s| s.to_string())
                .unwrap_or_else(|| panic!("none of voices {candidates:?} installed"))
        };
        let voice_a = pick_voice(&["Samantha", "Flo (English (US))", "Reed (English (US))"]);
        let voice_b = pick_voice(&["Daniel", "Eddy (English (UK))", "Albert"]);
        let voice_c = pick_voice(&["Aman (English (India))", "Fred", "Rocko (English (US))"]);
        eprintln!("Testing voices: A={voice_a:?}, B={voice_b:?}, C={voice_c:?}");

        let turns: Vec<(usize, &str, &str)> = vec![
            (0, &voice_a, "Good morning everyone, let us review the deployment timeline for the next release."),
            (1, &voice_b, "Thanks for setting this up. The Linux packaging checks passed on Ubuntu earlier today."),
            (2, &voice_c, "I also verified the Windows installer build and updated the documentation links."),
            (0, &voice_a, "Sounds great. Should we ship the portable bundle right after the hardware checks finish?"),
            (1, &voice_b, "Yes, waiting for one clean run on PipeWire and WASAPI loopback makes sense to me."),
            (2, &voice_c, "Agreed. I will prepare the release checklist and ping the team once everything is green."),
            (0, &voice_a, "Perfect, thank you both for the thorough review. Let us wrap up here."),
        ];

        let synth_wav = |name: &str, voice: &str, text: &str| -> Vec<f32> {
            let aiff = dir.join(format!("{name}.aiff"));
            let wav = dir.join(format!("{name}.wav"));
            let st1 = Command::new("say")
                .args(["-v", voice, "-o"])
                .arg(&aiff)
                .arg(text)
                .status()
                .expect("say failed");
            assert!(st1.success(), "say failed for {voice}");
            let st2 = Command::new("/usr/bin/afconvert")
                .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
                .arg(&aiff)
                .arg(&wav)
                .status()
                .expect("afconvert failed");
            assert!(st2.success(), "afconvert failed for {voice}");
            let bytes = std::fs::read(&wav).unwrap();
            let mut pos = 12usize;
            while pos + 8 <= bytes.len() {
                let id = &bytes[pos..pos + 4];
                let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
                if id == b"data" {
                    let body = &bytes[pos + 8..(pos + 8 + sz).min(bytes.len())];
                    return body
                        .chunks_exact(2)
                        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                        .collect();
                }
                pos += 8 + sz + (sz & 1);
            }
            panic!("WAV missing data chunk: {}", wav.display());
        };

        let model_path = crate::engine::ensure_diarize_model(&dir, |_, _| {})
            .expect("download & verify speaker_embed.onnx");
        let mut embedder = SpeakerEmbedder::load(&model_path).expect("load speaker_embed.onnx");

        let mut embs = Vec::new();
        let mut durs = Vec::new();
        let mut expected = Vec::new();
        let mut online = OnlineDiarizer::new(DEFAULT_COSINE_THRESHOLD, DEFAULT_MAX_SPEAKERS);
        let mut live_labels = Vec::new();

        for (i, (spk, voice, text)) in turns.iter().enumerate() {
            let pcm = synth_wav(&format!("t{i}"), voice, text);
            let dur_s = pcm.len() as f64 / SAMPLE_RATE as f64;
            let emb = embedder.embed(&pcm).expect("embed turn");
            live_labels.push(online.assign_live(i as u64 + 1, emb.clone(), dur_s));
            embs.push(emb);
            durs.push(dur_s);
            expected.push(*spk);
        }

        let mut min_same = f32::INFINITY;
        let mut max_cross = f32::NEG_INFINITY;
        eprintln!("Cosine similarity matrix (7 turns, 3 real voices):");
        for i in 0..embs.len() {
            let row: Vec<String> = (0..embs.len())
                .map(|j| {
                    let s = cosine_similarity(&embs[i], &embs[j]);
                    if i < j {
                        if expected[i] == expected[j] {
                            min_same = min_same.min(s);
                        } else {
                            max_cross = max_cross.max(s);
                        }
                    }
                    format!("{s:+.3}")
                })
                .collect();
            eprintln!("  t{i} (spk {}): {}", expected[i], row.join(" "));
        }
        let margin = min_same - max_cross;
        eprintln!("min_same={min_same:.4} max_cross={max_cross:.4} margin={margin:.4} threshold={DEFAULT_COSINE_THRESHOLD:.2}");

        let finalized: Vec<usize> = online.finalize_clusters().into_iter().map(|(_, l)| l).collect();
        let batch = cluster_speakers(&embs, &durs, DEFAULT_COSINE_THRESHOLD, DEFAULT_MAX_SPEAKERS);
        eprintln!("expected={expected:?} live={live_labels:?} finalized={finalized:?} batch={batch:?}");

        assert_eq!(live_labels, expected, "live labels mismatch (min_same={min_same:.4}, max_cross={max_cross:.4})");
        assert_eq!(finalized, expected, "finalized labels mismatch");
        assert_eq!(batch, expected, "batch labels mismatch");

        // Short < 0.6 s turn inheritance check.
        let short_pcm = synth_wav("short_b", &voice_b, "Yes.");
        let short_dur = short_pcm.len() as f64 / SAMPLE_RATE as f64;
        eprintln!("short turn duration: {short_dur:.3}s");
        let short_emb = embedder.embed(&short_pcm).expect("embed short turn");
        let short_live = online.assign_live(99, short_emb, short_dur);
        if short_dur < MIN_EMBED_DURATION_S {
            assert_eq!(short_live, 0, "short turn should inherit previous live speaker (A=0)");
        }
    }
}
