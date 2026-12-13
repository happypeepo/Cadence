//! Pure-Rust sound cue synthesizer and lazy cpal audio output worker.

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

const IDLE_DROP: Duration = Duration::from_secs(2);
const PCM_INPUT_RATE: u32 = 16_000;
const MAX_CUE_GAIN: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundCue {
    Start,
    Stop,
    Cancel,
    Wake,
    Command,
    Error,
}

fn hann_tone(freq_a: f32, freq_b: Option<f32>, dur_ms: f32, sample_rate: u32, amp: f32) -> Vec<f32> {
    if sample_rate == 0 || dur_ms <= 0.0 || amp <= 0.0 {
        return Vec::new();
    }
    let n = ((sample_rate as f32 * dur_ms / 1000.0).round() as usize).max(2);
    let sr = sample_rate as f32;
    let denom = (n - 1) as f32;
    let scale = if freq_b.is_some() { 0.5 } else { 1.0 } * amp;
    (0..n)
        .map(|i| {
            let t = i as f32 / sr;
            let win = 0.5 * (1.0 - (2.0 * PI * i as f32 / denom).cos());
            let mut s = (2.0 * PI * freq_a * t).sin();
            if let Some(fb) = freq_b {
                s += (2.0 * PI * fb * t).sin();
            }
            (s * win * scale).clamp(-1.0, 1.0)
        })
        .collect()
}

/// Synthesizes a soft 35-55 ms Hann-windowed mono chime at `sample_rate`.
pub fn synthesize_cue(cue: SoundCue, sample_rate: u32, volume: f32) -> Vec<f32> {
    let amp = volume.clamp(0.0, 1.0) * MAX_CUE_GAIN;
    if sample_rate == 0 || amp <= 0.0 {
        return Vec::new();
    }
    match cue {
        SoundCue::Start => {
            let mut out = hann_tone(523.25, None, 20.0, sample_rate, amp);
            out.extend(hann_tone(659.25, None, 26.0, sample_rate, amp));
            out
        }
        SoundCue::Stop => {
            let mut out = hann_tone(659.25, None, 20.0, sample_rate, amp);
            out.extend(hann_tone(493.88, None, 26.0, sample_rate, amp));
            out
        }
        SoundCue::Cancel => {
            let mut out = hann_tone(349.23, None, 22.0, sample_rate, amp);
            out.extend(hann_tone(261.63, None, 24.0, sample_rate, amp));
            out
        }
        SoundCue::Wake => hann_tone(587.33, Some(880.0), 48.0, sample_rate, amp),
        SoundCue::Command => hann_tone(783.99, None, 38.0, sample_rate, amp),
        SoundCue::Error => hann_tone(261.63, Some(277.18), 52.0, sample_rate, amp),
    }
}

/// Linearly resamples mono 16 kHz PCM samples to `target_rate`.
pub fn resample_16k(samples: &[f32], target_rate: u32) -> Vec<f32> {
    if samples.is_empty() || target_rate == 0 {
        return Vec::new();
    }
    if target_rate == PCM_INPUT_RATE {
        return samples.to_vec();
    }
    if samples.len() == 1 {
        let out_len = ((target_rate as u64) / PCM_INPUT_RATE as u64).max(1) as usize;
        return vec![samples[0].clamp(-1.0, 1.0); out_len];
    }
    let out_len = ((samples.len() as u64 * target_rate as u64) / PCM_INPUT_RATE as u64).max(1) as usize;
    let ratio = PCM_INPUT_RATE as f64 / target_rate as f64;
    let max_idx = samples.len() - 1;
    (0..out_len)
        .map(|i| {
            let src = (i as f64 * ratio).min(max_idx as f64);
            let idx = src.floor() as usize;
            let frac = (src - idx as f64) as f32;
            let a = samples[idx];
            let b = samples[(idx + 1).min(max_idx)];
            (a + (b - a) * frac).clamp(-1.0, 1.0)
        })
        .collect()
}

enum OutItem {
    Cue { cue: SoundCue, volume: f32 },
    Pcm { _id: String, samples_16k: Vec<f32>, on_done: Box<dyn FnOnce() + Send> },
}

#[derive(Default)]
struct QueueState {
    items: VecDeque<OutItem>,
    clear_active: bool,
    stop: bool,
}

#[derive(Default)]
struct PlaybackBuffer {
    samples: VecDeque<f32>,
    played_total: usize,
    pending_done: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    finished_done: Vec<Box<dyn FnOnce() + Send>>,
}

impl PlaybackBuffer {
    fn push_clip(&mut self, samples: Vec<f32>, on_done: Option<Box<dyn FnOnce() + Send>>) {
        if let Some(cb) = on_done {
            if samples.is_empty() {
                self.finished_done.push(cb);
            } else {
                let target = self.played_total + self.samples.len() + samples.len();
                self.pending_done.push((target, cb));
            }
        }
        self.samples.extend(samples);
    }

    fn clear(&mut self) {
        self.samples.clear();
        for (_, cb) in self.pending_done.drain(..) {
            self.finished_done.push(cb);
        }
    }

    fn pop_frame(&mut self) -> f32 {
        let Some(s) = self.samples.pop_front() else {
            return 0.0;
        };
        self.played_total += 1;
        let mut i = 0;
        while i < self.pending_done.len() {
            if self.played_total >= self.pending_done[i].0 {
                let (_, cb) = self.pending_done.swap_remove(i);
                self.finished_done.push(cb);
            } else {
                i += 1;
            }
        }
        s
    }

    fn is_idle(&self) -> bool {
        self.samples.is_empty() && self.pending_done.is_empty()
    }
}

struct OpenedOut {
    _stream: cpal::Stream,
    rate: u32,
    errored: Arc<std::sync::atomic::AtomicBool>,
}

fn open_output(buf: Arc<Mutex<PlaybackBuffer>>) -> Result<OpenedOut> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or_else(|| anyhow!("no output audio device found"))?;
    let config = device.default_output_config().context("reading output device format")?;
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let errored = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stream = match config.sample_format() {
        SampleFormat::F32 => build_out_stream::<f32>(&device, config.into(), channels, buf, errored.clone())?,
        SampleFormat::I16 => build_out_stream::<i16>(&device, config.into(), channels, buf, errored.clone())?,
        SampleFormat::I32 => build_out_stream::<i32>(&device, config.into(), channels, buf, errored.clone())?,
        SampleFormat::U16 => build_out_stream::<u16>(&device, config.into(), channels, buf, errored.clone())?,
        fmt => return Err(anyhow!("unsupported output sample format {fmt}")),
    };
    stream.play().context("starting output audio stream")?;
    Ok(OpenedOut { _stream: stream, rate, errored })
}

fn build_out_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    buf: Arc<Mutex<PlaybackBuffer>>,
    errored: Arc<std::sync::atomic::AtomicBool>,
) -> Result<cpal::Stream> {
    let ch = channels.max(1);
    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _: &_| {
            let Ok(mut b) = buf.try_lock() else {
                for s in data.iter_mut() {
                    *s = T::from_sample_(0.0);
                }
                return;
            };
            for frame in data.chunks_mut(ch) {
                let sample = T::from_sample_(b.pop_frame());
                for slot in frame.iter_mut() {
                    *slot = sample;
                }
            }
        },
        move |e| {
            eprintln!("audio_out: {e}");
            errored.store(true, std::sync::atomic::Ordering::Relaxed);
        },
        None,
    )?;
    Ok(stream)
}

/// Lazy audio output worker for sound cues and short 16 kHz PCM playback.
pub struct AudioOut {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl AudioOut {
    pub fn new() -> Self {
        let queue = Arc::new((Mutex::new(QueueState::default()), Condvar::new()));
        let q_w = queue.clone();
        let worker = std::thread::spawn(move || worker_loop(q_w));
        Self { queue, worker: Some(worker) }
    }

    pub fn play_cue(&self, cue: SoundCue, volume: f32) {
        let (mu, cvar) = &*self.queue;
        let mut q = mu.lock().unwrap();
        if !q.stop {
            q.items.push_back(OutItem::Cue { cue, volume });
            cvar.notify_one();
        }
    }

    pub fn play_pcm_16k(&self, id: String, samples: Vec<f32>, on_done: Box<dyn FnOnce() + Send>) {
        let (mu, cvar) = &*self.queue;
        let mut q = mu.lock().unwrap();
        if !q.stop {
            q.items.push_back(OutItem::Pcm { _id: id, samples_16k: samples, on_done });
            cvar.notify_one();
        } else {
            drop(q);
            on_done();
        }
    }

    pub fn stop_playback(&self) {
        let mut dropped_callbacks = Vec::new();
        {
            let (mu, cvar) = &*self.queue;
            let mut q = mu.lock().unwrap();
            q.clear_active = true;
            for item in q.items.drain(..) {
                if let OutItem::Pcm { on_done, .. } = item {
                    dropped_callbacks.push(on_done);
                }
            }
            cvar.notify_one();
        }
        for cb in dropped_callbacks {
            cb();
        }
    }
}

impl Default for AudioOut {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        {
            let (mu, cvar) = &*self.queue;
            let mut q = mu.lock().unwrap();
            q.stop = true;
            q.clear_active = true;
            cvar.notify_all();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

fn drain_finished(buf: &Arc<Mutex<PlaybackBuffer>>) {
    let callbacks = {
        let mut b = buf.lock().unwrap();
        std::mem::take(&mut b.finished_done)
    };
    for cb in callbacks {
        cb();
    }
}

fn worker_loop(queue: Arc<(Mutex<QueueState>, Condvar)>) {
    let buf = Arc::new(Mutex::new(PlaybackBuffer::default()));
    let mut stream: Option<OpenedOut> = None;
    let mut idle_since: Option<Instant> = None;

    loop {
        let (items, clear_active, stop) = {
            let (mu, cvar) = &*queue;
            let mut q = mu.lock().unwrap();
            while q.items.is_empty() && !q.clear_active && !q.stop {
                if stream.is_some() {
                    let (g, _) = cvar.wait_timeout(q, Duration::from_millis(25)).unwrap();
                    q = g;
                    break;
                } else {
                    q = cvar.wait(q).unwrap();
                }
            }
            let items: Vec<OutItem> = q.items.drain(..).collect();
            let clear_active = std::mem::take(&mut q.clear_active);
            let stop = q.stop;
            (items, clear_active, stop)
        };

        if clear_active {
            buf.lock().unwrap().clear();
            drain_finished(&buf);
        }

        if stop {
            for item in items {
                if let OutItem::Pcm { on_done, .. } = item {
                    on_done();
                }
            }
            buf.lock().unwrap().clear();
            drain_finished(&buf);
            drop(stream.take());
            break;
        }

        if stream.as_ref().is_some_and(|s| s.errored.load(std::sync::atomic::Ordering::Relaxed)) {
            stream.take();
        }

        if !items.is_empty() {
            if stream.is_none() {
                match open_output(buf.clone()) {
                    Ok(opened) => stream = Some(opened),
                    Err(e) => {
                        eprintln!("audio_out: {e:#}");
                    }
                }
            }
            let rate = stream.as_ref().map_or(48_000, |s| s.rate);
            for item in items {
                match item {
                    OutItem::Cue { cue, volume } => {
                        if stream.is_some() {
                            let samples = synthesize_cue(cue, rate, volume);
                            buf.lock().unwrap().push_clip(samples, None);
                        }
                    }
                    OutItem::Pcm { samples_16k, on_done, .. } => {
                        if stream.is_some() {
                            let resampled = resample_16k(&samples_16k, rate);
                            buf.lock().unwrap().push_clip(resampled, Some(on_done));
                        } else {
                            on_done();
                        }
                    }
                }
            }
            idle_since = None;
        }

        drain_finished(&buf);

        if stream.is_some() {
            let is_idle = buf.lock().unwrap().is_idle();
            if is_idle {
                let start = *idle_since.get_or_insert_with(Instant::now);
                if start.elapsed() >= IDLE_DROP {
                    stream.take();
                    idle_since = None;
                }
            } else {
                idle_since = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_cues_are_bounded_soft_and_hann_tapered() {
        let sr = 48_000;
        for cue in [
            SoundCue::Start,
            SoundCue::Stop,
            SoundCue::Cancel,
            SoundCue::Wake,
            SoundCue::Command,
            SoundCue::Error,
        ] {
            let samples = synthesize_cue(cue, sr, 0.8);
            let ms = samples.len() as f32 * 1000.0 / sr as f32;
            assert!((35.0..=55.0).contains(&ms), "cue {cue:?} duration {ms}ms out of 35-55ms range");
            assert!(samples.first().unwrap().abs() < 1e-5, "cue {cue:?} did not start at zero");
            assert!(samples.last().unwrap().abs() < 1e-5, "cue {cue:?} did not end at zero");
            let peak = samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            assert!(peak > 0.01 && peak <= MAX_CUE_GAIN + 1e-4, "cue {cue:?} unexpected peak {peak}");
        }
        assert!(synthesize_cue(SoundCue::Start, 48_000, 0.0).is_empty());
        assert!(synthesize_cue(SoundCue::Start, 0, 1.0).is_empty());
    }

    #[test]
    fn resample_16k_handles_rates_and_edge_cases() {
        assert!(resample_16k(&[], 48_000).is_empty());
        assert_eq!(resample_16k(&[0.25, -0.25], 16_000), vec![0.25, -0.25]);
        let up = resample_16k(&vec![0.5; 160], 48_000);
        assert_eq!(up.len(), 480);
        assert!(up.iter().all(|&s| (s - 0.5).abs() < 1e-5));
        let single = resample_16k(&[0.4], 48_000);
        assert_eq!(single, vec![0.4, 0.4, 0.4]);
    }

    #[test]
    fn playback_buffer_fires_on_done_on_completion_and_clear() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let done = Arc::new(AtomicUsize::new(0));
        let mut pb = PlaybackBuffer::default();
        let d1 = done.clone();
        pb.push_clip(vec![0.1, 0.2], Some(Box::new(move || { d1.fetch_add(1, Ordering::SeqCst); })));
        let d2 = done.clone();
        pb.push_clip(vec![0.3, 0.4], Some(Box::new(move || { d2.fetch_add(1, Ordering::SeqCst); })));

        assert!(!pb.is_idle());
        assert_eq!(pb.pop_frame(), 0.1);
        assert_eq!(pb.finished_done.len(), 0);
        assert_eq!(pb.pop_frame(), 0.2);
        assert_eq!(pb.finished_done.len(), 1);
        for cb in pb.finished_done.drain(..) { cb(); }
        assert_eq!(done.load(Ordering::SeqCst), 1);

        pb.clear();
        assert!(pb.is_idle());
        for cb in pb.finished_done.drain(..) { cb(); }
        assert_eq!(done.load(Ordering::SeqCst), 2);
    }
}
