//! Microphone capture on a dedicated thread, downmixed to mono and resampled incrementally to 16 kHz.
//! Supports both on-demand push-to-talk `Recording` and continuous `AudioBus` standby with a 1 s pre-roll
//! ring buffer and automatic device hot-plug recovery.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};

pub const SR: u32 = 16_000;
pub const PRE_ROLL_SAMPLES: usize = SR as usize; // 1 second at 16 kHz

/// Same rule as the phone receiver's segmenter (cadence/phone/segment.py): quiet is below this fraction of
/// the loud (p90) 20 ms frame level so far.
const QUIET: f32 = 0.15;
/// How much trailing audio must be quiet before the recording can stop.
const QUIET_TAIL: f32 = 0.1;

/// Fixed-capacity ring buffer holding up to `cap` most-recent 16 kHz samples.
pub struct RingBuffer {
    buf: VecDeque<f32>,
    cap: usize,
}

impl RingBuffer {
    pub fn new(cap: usize) -> Self {
        Self { buf: VecDeque::with_capacity(cap), cap }
    }

    pub fn push(&mut self, samples: &[f32]) {
        if self.cap == 0 || samples.is_empty() {
            return;
        }
        if samples.len() >= self.cap {
            self.buf.clear();
            self.buf.extend(&samples[samples.len() - self.cap..]);
            return;
        }
        let overflow = (self.buf.len() + samples.len()).saturating_sub(self.cap);
        if overflow > 0 {
            self.buf.drain(..overflow);
        }
        self.buf.extend(samples.iter().copied());
    }

    pub fn snapshot(&self) -> Vec<f32> {
        self.buf.iter().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }
}

/// Streaming mono resampler to 16 kHz. Zero-copy pass-through when `rate == SR`.
pub struct StreamResampler {
    resampler: Option<Fft<f32>>,
    pending: Vec<f32>,
    total_in: usize,
    total_out: usize,
    delay_left: usize,
    ratio: f64,
}

impl StreamResampler {
    pub fn new(rate: u32) -> Result<Self> {
        if rate == SR {
            return Ok(Self { resampler: None, pending: Vec::new(), total_in: 0, total_out: 0, delay_left: 0, ratio: 1.0 });
        }
        let r = Fft::<f32>::new(rate as usize, SR as usize, 1024, 1, FixedSync::Input)?;
        let delay_left = r.output_delay();
        let ratio = r.resample_ratio();
        Ok(Self { resampler: Some(r), pending: Vec::new(), total_in: 0, total_out: 0, delay_left, ratio })
    }

    pub fn push(&mut self, chunk: &[f32]) -> Result<Vec<f32>> {
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        self.total_in += chunk.len();
        let Some(r) = self.resampler.as_mut() else {
            return Ok(chunk.to_vec());
        };
        self.pending.extend_from_slice(chunk);
        let mut out = Vec::new();
        while self.pending.len() >= r.input_frames_next() {
            let n = r.input_frames_next();
            let input = [self.pending[..n].to_vec()];
            let produced = r.process(&SequentialSliceOfVecs::new(&input, 1, n)?, None)?;
            self.pending.drain(..n);
            push_trimmed(&produced.take_data(), &mut self.delay_left, &mut self.total_out, &mut out);
        }
        Ok(out)
    }

    pub fn finish(mut self) -> Result<Vec<f32>> {
        let Some(mut r) = self.resampler.take() else {
            return Ok(Vec::new());
        };
        let expected_out = (self.ratio * self.total_in as f64).ceil() as usize;
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let n = self.pending.len();
            let buf_len = r.input_frames_max().max(n);
            let mut input_vec = std::mem::take(&mut self.pending);
            input_vec.resize(buf_len, 0.0);
            let input = [input_vec];
            let out_max = r.output_frames_max();
            let mut out_vecs = [vec![0.0f32; out_max]];
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut out_vecs, 1, out_max)?;
            let indexing = Indexing { input_offset: 0, output_offset: 0, active_channels_mask: None, partial_len: Some(n) };
            let (_, nbr_out) = r.process_into_buffer(&SequentialSliceOfVecs::new(&input, 1, buf_len)?, &mut out_adapter, Some(&indexing))?;
            push_trimmed(&out_vecs[0][..nbr_out], &mut self.delay_left, &mut self.total_out, &mut out);
        }
        let empty = [vec![0.0f32; r.input_frames_max()]];
        let out_max = r.output_frames_max();
        let mut out_vecs = [vec![0.0f32; out_max]];
        while self.total_out < expected_out {
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut out_vecs, 1, out_max)?;
            let indexing = Indexing { input_offset: 0, output_offset: 0, active_channels_mask: None, partial_len: Some(0) };
            let (_, nbr_out) = r.process_into_buffer(&SequentialSliceOfVecs::new(&empty, 1, r.input_frames_max())?, &mut out_adapter, Some(&indexing))?;
            if nbr_out == 0 {
                break;
            }
            push_trimmed(&out_vecs[0][..nbr_out], &mut self.delay_left, &mut self.total_out, &mut out);
        }
        let excess = self.total_out.saturating_sub(expected_out);
        if excess > 0 && out.len() >= excess {
            out.truncate(out.len() - excess);
        }
        Ok(out)
    }
}

fn push_trimmed(samples: &[f32], delay_left: &mut usize, total_out: &mut usize, dst: &mut Vec<f32>) {
    let skip = (*delay_left).min(samples.len());
    *delay_left -= skip;
    let valid = &samples[skip..];
    *total_out += valid.len();
    dst.extend_from_slice(valid);
}

/// Incremental 20 ms frame RMS tracker for quiet-tail detection at 16 kHz.
pub struct QuietTracker {
    frame_samples: usize,
    pending: Vec<f32>,
    frame_rms: Vec<f32>,
}

impl QuietTracker {
    pub fn new(rate: u32) -> Self {
        Self { frame_samples: (rate as usize / 50).max(1), pending: Vec::new(), frame_rms: Vec::new() }
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
        let full = (self.pending.len() / self.frame_samples) * self.frame_samples;
        if full == 0 {
            return;
        }
        for f in self.pending[..full].chunks_exact(self.frame_samples) {
            let r = (f.iter().map(|x| x * x).sum::<f32>() / self.frame_samples as f32).sqrt();
            self.frame_rms.push(r);
        }
        self.pending.drain(..full);
    }

    pub fn is_quiet(&self) -> bool {
        let tail = (QUIET_TAIL * 50.0) as usize;
        if self.frame_rms.len() < tail {
            return true;
        }
        let mut sorted = self.frame_rms.clone();
        sorted.sort_by(f32::total_cmp);
        let loud = sorted[sorted.len() * 9 / 10];
        self.frame_rms[self.frame_rms.len() - tail..].iter().all(|&r| r <= QUIET * loud)
    }
}

pub struct LiveState {
    audio_16k: Vec<f32>,
    read_cursor: usize,
    quiet: QuietTracker,
    latest_rms: f32,
}

#[derive(Clone)]
pub struct AudioReader {
    state: Arc<Mutex<LiveState>>,
}

impl AudioReader {
    pub fn rms(&self) -> f32 {
        self.state.lock().unwrap().latest_rms
    }

    /// Copies newly resampled 16 kHz samples since the last call without removing them from `audio_16k`.
    pub fn drain_16k(&self) -> Vec<f32> {
        let mut st = self.state.lock().unwrap();
        let out = st.audio_16k[st.read_cursor..].to_vec();
        st.read_cursor = st.audio_16k.len();
        out
    }
}

pub struct Recording {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<LiveState>>,
    handle: Option<JoinHandle<Result<Vec<f32>>>>,
    pub device: String,
}

fn name(d: &cpal::Device) -> String {
    d.description().map(|d| d.to_string()).unwrap_or_else(|_| "microphone".into())
}

/// Names of the input devices, for the settings menu.
pub fn devices() -> Vec<String> {
    cpal::default_host().input_devices().map(|ds| ds.map(|d| name(&d)).collect()).unwrap_or_default()
}

struct OpenedStream {
    stream: Option<cpal::Stream>,
    device: String,
    rate: u32,
    raw: Arc<Mutex<Vec<f32>>>,
    errored: Arc<AtomicBool>,
}

fn open_input(want: Option<&str>) -> Result<OpenedStream> {
    let host = cpal::default_host();
    let device = want
        .and_then(|w| host.input_devices().ok()?.find(|d| name(d) == w))
        .or_else(|| host.default_input_device())
        .ok_or_else(|| anyhow!("no microphone found"))?;
    let dev_name = name(&device);
    let config = device.default_input_config().context("reading the microphone's format")?;
    let (rate, channels) = (config.sample_rate(), config.channels() as usize);
    let raw = Arc::new(Mutex::new(Vec::with_capacity(rate as usize)));
    let errored = Arc::new(AtomicBool::new(false));
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config.into(), channels, raw.clone(), errored.clone()),
        SampleFormat::I16 => build::<i16>(&device, config.into(), channels, raw.clone(), errored.clone()),
        SampleFormat::I32 => build::<i32>(&device, config.into(), channels, raw.clone(), errored.clone()),
        f => bail!("unsupported microphone sample format {f}"),
    }?;
    stream.play().context("starting the microphone")?;
    Ok(OpenedStream { stream: Some(stream), device: dev_name, rate, raw, errored })
}

fn build<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    out: Arc<Mutex<Vec<f32>>>,
    errored: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &_| {
            let mut out = out.lock().unwrap();
            out.extend(
                data.chunks_exact(channels)
                    .map(|f| f.iter().map(|&s| <f32 as FromSample<T>>::from_sample_(s)).sum::<f32>() / channels as f32),
            );
        },
        move |e| {
            eprintln!("microphone: {e}");
            errored.store(true, Ordering::Relaxed);
        },
        None,
    )?;
    Ok(stream)
}

/// Records from the named input device, or the system default when None or no longer connected.
/// The cpal::Stream lives exclusively on the spawned capture thread so `Recording` is Send without unsafe.
pub fn start(device: Option<&str>) -> Result<Recording> {
    let want = device.map(String::from);
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(LiveState {
        audio_16k: Vec::with_capacity(SR as usize * 30),
        read_cursor: 0,
        quiet: QuietTracker::new(SR),
        latest_rms: 0.0,
    }));
    let (init_tx, init_rx) = mpsc::channel();
    let (stop_c, state_c) = (stop.clone(), state.clone());

    let handle = std::thread::spawn(move || capture_thread(want.as_deref(), stop_c, state_c, init_tx));
    let dev_name = match init_rx.recv() {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => {
            let _ = handle.join();
            return Err(e);
        }
        Err(_) => {
            let _ = handle.join();
            bail!("capture thread exited unexpectedly");
        }
    };

    Ok(Recording { stop, state, handle: Some(handle), device: dev_name })
}

fn capture_thread(
    want: Option<&str>,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<LiveState>>,
    init_tx: mpsc::Sender<Result<String>>,
) -> Result<Vec<f32>> {
    let mut opened = match open_input(want) {
        Ok(x) => {
            let _ = init_tx.send(Ok(x.device.clone()));
            x
        }
        Err(e) => {
            let _ = init_tx.send(Err(e));
            bail!("failed to open microphone");
        }
    };

    let mut resampler = StreamResampler::new(opened.rate)?;
    let flush_chunk = |chunk: &[f32], resampler: &mut StreamResampler| -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let s16 = resampler.push(chunk)?;
        if !s16.is_empty() {
            let mut st = state.lock().unwrap();
            st.quiet.push(&s16);
            st.audio_16k.extend_from_slice(&s16);
            let tail = &st.audio_16k[st.audio_16k.len().saturating_sub(SR as usize / 20)..];
            st.latest_rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len().max(1) as f32).sqrt();
        }
        Ok(())
    };

    let mut last_audio = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(15));
        let chunk = std::mem::take(&mut *opened.raw.lock().unwrap());
        if !chunk.is_empty() {
            last_audio = Instant::now();
            flush_chunk(&chunk, &mut resampler)?;
        }
        if opened.errored.load(Ordering::Relaxed) || last_audio.elapsed() > Duration::from_secs(2) {
            // Reopen device on hot-plug/disconnect while recording.
            opened.stream.take();
            if let Ok(reopened) = open_input(want) {
                if reopened.rate != opened.rate {
                    let tail = resampler.finish()?;
                    if !tail.is_empty() {
                        let mut st = state.lock().unwrap();
                        st.quiet.push(&tail);
                        st.audio_16k.extend_from_slice(&tail);
                    }
                    resampler = StreamResampler::new(reopened.rate)?;
                }
                opened = reopened;
                last_audio = Instant::now();
            } else {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }

    opened.stream.take();
    let final_raw = std::mem::take(&mut *opened.raw.lock().unwrap());
    flush_chunk(&final_raw, &mut resampler)?;
    let tail_16k = resampler.finish()?;
    let mut st = state.lock().unwrap();
    if !tail_16k.is_empty() {
        st.quiet.push(&tail_16k);
        st.audio_16k.extend_from_slice(&tail_16k);
    }
    Ok(std::mem::take(&mut st.audio_16k))
}

/// True when the last QUIET_TAIL seconds are quiet relative to the loudest part of the recording.
pub fn ends_quiet(samples: &[f32], rate: u32) -> bool {
    let mut qt = QuietTracker::new(rate);
    qt.push(samples);
    qt.is_quiet()
}

impl Recording {
    pub fn reader(&self) -> AudioReader {
        AudioReader { state: self.state.clone() }
    }

    /// RMS of the last 50 ms, for the level meter.
    pub fn rms(&self) -> f32 {
        self.state.lock().unwrap().latest_rms
    }

    /// Copies newly resampled 16 kHz samples since the last call.
    pub fn drain_16k(&self) -> Vec<f32> {
        self.reader().drain_16k()
    }

    /// Keeps recording after the hotkey is released until the audio goes quiet (the user is usually still
    /// finishing the last word), at most `max`. Returns how long it waited.
    pub fn wait_for_quiet(&self, max: Duration) -> Duration {
        let start = Instant::now();
        while start.elapsed() < max && !self.state.lock().unwrap().quiet.is_quiet() {
            std::thread::sleep(Duration::from_millis(20));
        }
        start.elapsed()
    }

    /// Stops the microphone and returns the complete mono 16 kHz audio.
    pub fn finish(mut self) -> Result<Vec<f32>> {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.take().expect("capture handle").join().map_err(|_| anyhow!("capture thread panicked"))?
    }
}

/// Continuous 16 kHz audio bus with a 1 s pre-roll ring buffer and hot-plug device recovery, used when
/// always-on listening (wake word) is enabled.
pub struct AudioBus {
    stop: Arc<AtomicBool>,
    preroll: Arc<Mutex<RingBuffer>>,
    latest_rms: Arc<Mutex<f32>>,
    want_device: Arc<Mutex<(Option<String>, bool)>>,
    handle: Option<JoinHandle<()>>,
}

impl AudioBus {
    pub fn start(
        device: Option<&str>,
        mut on_chunk: impl FnMut(&[f32]) + Send + 'static,
        on_devices_changed: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let preroll = Arc::new(Mutex::new(RingBuffer::new(PRE_ROLL_SAMPLES)));
        let latest_rms = Arc::new(Mutex::new(0.0f32));
        let want_device = Arc::new(Mutex::new((device.map(String::from), false)));
        let (init_tx, init_rx) = mpsc::channel();

        let (stop_c, preroll_c, rms_c, want_c) = (stop.clone(), preroll.clone(), latest_rms.clone(), want_device.clone());
        let handle = std::thread::spawn(move || {
            let initial_want = want_c.lock().unwrap().0.clone();
            let mut opened = match open_input(initial_want.as_deref()) {
                Ok(x) => {
                    let _ = init_tx.send(Ok(()));
                    x
                }
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };
            let mut resampler = match StreamResampler::new(opened.rate) {
                Ok(r) => r,
                Err(_) => return,
            };
            let mut last_audio = Instant::now();
            let mut backoff_ms = 250u64;

            while !stop_c.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(15));
                let chunk = std::mem::take(&mut *opened.raw.lock().unwrap());
                if !chunk.is_empty() {
                    last_audio = Instant::now();
                    backoff_ms = 250;
                    if let Ok(s16) = resampler.push(&chunk) {
                        if !s16.is_empty() {
                            preroll_c.lock().unwrap().push(&s16);
                            let tail = &s16[s16.len().saturating_sub(SR as usize / 20)..];
                            *rms_c.lock().unwrap() = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len().max(1) as f32).sqrt();
                            on_chunk(&s16);
                        }
                    }
                }
                let device_changed = {
                    let mut w = want_c.lock().unwrap();
                    std::mem::replace(&mut w.1, false)
                };
                if device_changed || opened.errored.load(Ordering::Relaxed) || last_audio.elapsed() > Duration::from_secs(2) {
                    opened.stream.take();
                    let want = want_c.lock().unwrap().0.clone();
                    match open_input(want.as_deref()) {
                        Ok(reopened) => {
                            if reopened.rate != opened.rate {
                                if let Ok(r) = StreamResampler::new(reopened.rate) {
                                    resampler = r;
                                }
                            }
                            opened = reopened;
                            last_audio = Instant::now();
                            backoff_ms = 250;
                            on_devices_changed();
                        }
                        Err(_) => {
                            std::thread::sleep(Duration::from_millis(backoff_ms));
                            backoff_ms = (backoff_ms * 2).min(2000);
                        }
                    }
                }
            }
            opened.stream.take();
        });

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self { stop, preroll, latest_rms, want_device, handle: Some(handle) }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                let _ = handle.join();
                bail!("audio bus exited during startup");
            }
        }
    }

    pub fn pre_roll(&self) -> Vec<f32> {
        self.preroll.lock().unwrap().snapshot()
    }

    pub fn rms(&self) -> f32 {
        *self.latest_rms.lock().unwrap()
    }

    pub fn set_device(&self, device: Option<&str>) {
        let mut w = self.want_device.lock().unwrap();
        w.0 = device.map(String::from);
        w.1 = true;
    }
}

impl Drop for AudioBus {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn resample(audio: Vec<f32>, rate: u32) -> Result<Vec<f32>> {
    if rate == SR || audio.is_empty() {
        return Ok(audio);
    }
    let len = audio.len();
    let mut r = Fft::<f32>::new(rate as usize, SR as usize, 1024, 1, FixedSync::Input)?;
    let input = [audio];
    let out = r.process_all(&SequentialSliceOfVecs::new(&input, 1, len)?, len, None)?;
    Ok(out.take_data())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_handles_partial_wrap_and_overflow() {
        let mut rb = RingBuffer::new(4);
        assert_eq!(rb.snapshot(), Vec::<f32>::new());
        rb.push(&[1.0, 2.0]);
        assert_eq!(rb.snapshot(), vec![1.0, 2.0]);
        rb.push(&[3.0, 4.0, 5.0]);
        assert_eq!(rb.snapshot(), vec![2.0, 3.0, 4.0, 5.0]);
        rb.push(&[6.0, 7.0, 8.0, 9.0, 10.0]);
        assert_eq!(rb.snapshot(), vec![7.0, 8.0, 9.0, 10.0]);
    }

    #[test]
    fn ends_quiet_only_after_a_quiet_tail() {
        let rate = 16_000;
        let tone = |secs: f32, amp: f32| (0..(secs * rate as f32) as usize).map(move |i| amp * (i as f32 * 0.1).sin());
        let speech: Vec<f32> = tone(1.0, 0.3).collect();
        assert!(!ends_quiet(&speech, rate)); // released mid-word
        let mut s = speech.clone();
        s.extend(tone(0.05, 0.001));
        assert!(!ends_quiet(&s, rate)); // 50 ms of quiet is a gap inside a word, not the end
        s.extend(tone(0.06, 0.001));
        assert!(ends_quiet(&s, rate));
        assert!(ends_quiet(&tone(1.0, 0.0).collect::<Vec<_>>(), rate)); // silence: stop at once
        assert!(ends_quiet(&[], rate));
    }

    #[test]
    fn incremental_quiet_tracker_matches_batch() {
        let rate = 16_000;
        let mut s: Vec<f32> = (0..rate).map(|i| 0.3 * (i as f32 * 0.1).sin()).collect();
        s.extend((0..rate / 10 + 160).map(|i| 0.001 * (i as f32 * 0.1).sin()));
        let mut qt = QuietTracker::new(rate as u32);
        for chunk in s.chunks(123) {
            qt.push(chunk);
        }
        assert_eq!(qt.is_quiet(), ends_quiet(&s, rate as u32));
    }

    #[test]
    fn resamples_48k_tone_to_16k_keeping_length_and_pitch() {
        let tone = |sr: f32, n: usize| (0..n).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let out = resample(tone(48_000.0, 48_000), 48_000).unwrap();
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        let want = tone(16_000.0, 16_000);
        let err = out[200..15_800].iter().zip(&want[200..15_800]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.01, "max error {err}");
    }

    #[test]
    fn streaming_resampler_matches_batch_on_arbitrary_chunks() {
        let tone = |sr: f32, n: usize| (0..n).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let src = tone(48_000.0, 48_000);
        let mut sr = StreamResampler::new(48_000).unwrap();
        let mut out = Vec::new();
        for chunk in src.chunks(500) {
            out.extend(sr.push(chunk).unwrap());
        }
        out.extend(sr.finish().unwrap());
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        let want = tone(16_000.0, 16_000);
        let err = out[400..15_600].iter().zip(&want[400..15_600]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.01, "max error {err}");
    }
}
