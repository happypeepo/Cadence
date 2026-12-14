//! Microphone capture on a dedicated thread, downmixed to mono and resampled incrementally to 16 kHz.
//! Supports both on-demand push-to-talk `Recording` and continuous `AudioBus` standby with hot-plug
//! device recovery and pause/resume stream release.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use crate::segment::P90Tracker;

pub const SR: u32 = 16_000;
const MAX_TAIL: Duration = Duration::from_millis(400);
const MAX_BACKLOG: usize = 60 * SR as usize;

/// Same rule as the phone receiver's segmenter (cadence/phone/segment.py): quiet is below this fraction of
/// the loud (p90) 20 ms frame level so far.
const QUIET: f32 = 0.15;
/// How much trailing audio must be quiet before the recording can stop.
const QUIET_TAIL: f32 = 0.1;

/// Streaming mono resampler to 16 kHz. Pass-through when `rate == SR`.
pub struct StreamResampler {
    resampler: Option<Fft<f32>>,
    pending: Vec<f32>,
    in_buf: [Vec<f32>; 1],
    out_buf: [Vec<f32>; 1],
    total_in: usize,
    total_out: usize,
    delay_left: usize,
    ratio: f64,
}

impl StreamResampler {
    pub fn new(rate: u32) -> Result<Self> {
        if rate == SR {
            return Ok(Self {
                resampler: None,
                pending: Vec::new(),
                in_buf: [Vec::new()],
                out_buf: [Vec::new()],
                total_in: 0,
                total_out: 0,
                delay_left: 0,
                ratio: 1.0,
            });
        }
        let r = Fft::<f32>::new(rate as usize, SR as usize, 1024, 1, FixedSync::Input)?;
        let delay_left = r.output_delay();
        let ratio = r.resample_ratio();
        let in_buf = [vec![0.0f32; r.input_frames_max()]];
        let out_buf = [vec![0.0f32; r.output_frames_max()]];
        Ok(Self {
            resampler: Some(r),
            pending: Vec::with_capacity(in_buf[0].len() * 2),
            in_buf,
            out_buf,
            total_in: 0,
            total_out: 0,
            delay_left,
            ratio,
        })
    }

    pub fn push(&mut self, chunk: &[f32]) -> Result<Vec<f32>> {
        let mut out = Vec::new();
        self.push_into(chunk, &mut out)?;
        Ok(out)
    }

    /// Resamples `chunk` into `out` (cleared first), reusing internal pre-allocated rubato buffers.
    pub fn push_into(&mut self, chunk: &[f32], out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        if chunk.is_empty() {
            return Ok(());
        }
        self.total_in += chunk.len();
        let Some(r) = self.resampler.as_mut() else {
            out.extend_from_slice(chunk);
            return Ok(());
        };
        self.pending.extend_from_slice(chunk);
        let out_max = self.out_buf[0].len();
        while self.pending.len() >= r.input_frames_next() {
            let n = r.input_frames_next();
            debug_assert!(n <= self.in_buf[0].len());
            self.in_buf[0][..n].copy_from_slice(&self.pending[..n]);
            let in_adapter = SequentialSliceOfVecs::new(&self.in_buf, 1, n)?;
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, out_max)?;
            let (_, nbr_out) = r.process_into_buffer(&in_adapter, &mut out_adapter, None)?;
            self.pending.drain(..n);
            push_trimmed(&self.out_buf[0][..nbr_out], &mut self.delay_left, &mut self.total_out, out);
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<f32>> {
        let Some(mut r) = self.resampler.take() else {
            return Ok(Vec::new());
        };
        let expected_out = (self.ratio * self.total_in as f64).ceil() as usize;
        let mut out = Vec::new();
        let out_max = self.out_buf[0].len();
        if !self.pending.is_empty() {
            let n = self.pending.len();
            let buf_len = r.input_frames_max().max(n);
            let mut input_vec = std::mem::take(&mut self.pending);
            input_vec.resize(buf_len, 0.0);
            let input = [input_vec];
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, out_max)?;
            let indexing = Indexing { input_offset: 0, output_offset: 0, active_channels_mask: None, partial_len: Some(n) };
            let (_, nbr_out) = r.process_into_buffer(&SequentialSliceOfVecs::new(&input, 1, buf_len)?, &mut out_adapter, Some(&indexing))?;
            push_trimmed(&self.out_buf[0][..nbr_out], &mut self.delay_left, &mut self.total_out, &mut out);
        }
        let in_max = r.input_frames_max();
        if self.in_buf[0].len() < in_max {
            self.in_buf[0].resize(in_max, 0.0);
        } else {
            self.in_buf[0][..in_max].fill(0.0);
        }
        while self.total_out < expected_out {
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, out_max)?;
            let indexing = Indexing { input_offset: 0, output_offset: 0, active_channels_mask: None, partial_len: Some(0) };
            let (_, nbr_out) = r.process_into_buffer(&SequentialSliceOfVecs::new(&self.in_buf, 1, in_max)?, &mut out_adapter, Some(&indexing))?;
            if nbr_out == 0 {
                break;
            }
            push_trimmed(&self.out_buf[0][..nbr_out], &mut self.delay_left, &mut self.total_out, &mut out);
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
    tail_rms: VecDeque<f32>,
    tail_len: usize,
    total_frames: usize,
    p90: P90Tracker,
}

impl QuietTracker {
    pub fn new(rate: u32) -> Self {
        let tail_len = (QUIET_TAIL * 50.0) as usize;
        Self {
            frame_samples: (rate as usize / 50).max(1),
            pending: Vec::new(),
            tail_rms: VecDeque::with_capacity(tail_len),
            tail_len,
            total_frames: 0,
            p90: P90Tracker::new(),
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
        let full = (self.pending.len() / self.frame_samples) * self.frame_samples;
        if full == 0 {
            return;
        }
        for f in self.pending[..full].chunks_exact(self.frame_samples) {
            let r = (f.iter().map(|x| x * x).sum::<f32>() / self.frame_samples as f32).sqrt();
            self.p90.push(r);
            self.total_frames += 1;
            if self.tail_len > 0 {
                if self.tail_rms.len() == self.tail_len {
                    self.tail_rms.pop_front();
                }
                self.tail_rms.push_back(r);
            }
        }
        self.pending.drain(..full);
    }

    pub fn is_quiet(&self) -> bool {
        if self.total_frames < self.tail_len {
            return true;
        }
        let loud = self.p90.loud();
        self.tail_rms.iter().all(|&r| r <= QUIET * loud)
    }
}

pub struct LiveState {
    audio_16k: Vec<f32>,
    quiet: QuietTracker,
}

impl LiveState {
    fn append(&mut self, samples: &[f32]) -> Result<()> {
        ensure!(self.audio_16k.len() + samples.len() <= MAX_BACKLOG,
            "recording interrupted: transcription fell behind the microphone");
        self.quiet.push(samples);
        self.audio_16k.extend_from_slice(samples);
        Ok(())
    }
}

#[derive(Clone)]
pub struct AudioReader {
    state: Arc<Mutex<LiveState>>,
    rms_bits: Arc<AtomicU32>,
}

impl AudioReader {
    pub fn rms(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
    }

    /// Lock-free RMS bit handle (`f32::to_bits`) for UI meters.
    pub fn rms_bits(&self) -> Arc<AtomicU32> {
        self.rms_bits.clone()
    }

    /// Drains and returns newly resampled 16 kHz samples since the last call, freeing `LiveState.audio_16k`.
    pub fn drain_16k(&self) -> Vec<f32> {
        let mut st = self.state.lock().unwrap();
        if st.audio_16k.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut st.audio_16k)
    }
}

#[derive(Default)]
struct StopState {
    release: Option<Instant>,
    immediate: bool,
    closed: Option<Instant>,
}

/// One per recording. The input thread observes release/cancel even during a blocked decode.
#[derive(Clone, Default)]
pub struct CaptureControl(Arc<Mutex<StopState>>);

impl CaptureControl {
    pub fn stop(&self) {
        self.0.lock().unwrap().release.get_or_insert_with(Instant::now);
    }

    pub fn cancel(&self) {
        self.0.lock().unwrap().immediate = true;
    }

    pub fn tail_elapsed(&self) -> Duration {
        let st = self.0.lock().unwrap();
        st.release.zip(st.closed).map_or(Duration::ZERO, |(start, end)| end.saturating_duration_since(start))
    }

    fn should_stop(&self, quiet: bool) -> bool {
        let st = self.0.lock().unwrap();
        st.immediate || st.release.is_some_and(|t| quiet || t.elapsed() >= MAX_TAIL)
    }

    fn finish(&self) {
        let mut st = self.0.lock().unwrap();
        if st.release.is_none() {
            // Legacy callers and calibration finish without a quiet tail.
            st.immediate = true;
        }
    }
}

pub struct Recording {
    control: CaptureControl,
    state: Arc<Mutex<LiveState>>,
    rms_bits: Arc<AtomicU32>,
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
    let device = match want {
        Some(w) => host.input_devices()?.find(|d| name(d) == w)
            .ok_or_else(|| anyhow!("selected microphone disconnected: {w}"))?,
        None => host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))?,
    };
    let dev_name = name(&device);
    let config = device.default_input_config().context("reading the microphone's format")?;
    let (rate, channels) = (config.sample_rate(), config.channels() as usize);
    ensure!(channels > 0, "microphone reported 0 channels");
    let raw = Arc::new(Mutex::new(Vec::with_capacity(rate as usize)));
    let errored = Arc::new(AtomicBool::new(false));
    let stream = match (config.sample_format(), channels) {
        (SampleFormat::F32, 1) => build_mono_f32(&device, config.into(), raw.clone(), errored.clone()),
        (SampleFormat::F32, _) => build::<f32>(&device, config.into(), channels, raw.clone(), errored.clone()),
        (SampleFormat::I16, _) => build::<i16>(&device, config.into(), channels, raw.clone(), errored.clone()),
        (SampleFormat::I32, _) => build::<i32>(&device, config.into(), channels, raw.clone(), errored.clone()),
        (f, _) => bail!("unsupported microphone sample format {f}"),
    }?;
    stream.play().context("starting the microphone")?;
    Ok(OpenedStream { stream: Some(stream), device: dev_name, rate, raw, errored })
}

fn build_stream<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    errored: Arc<AtomicBool>,
    mut on_data: impl FnMut(&[T]) + Send + 'static,
) -> Result<cpal::Stream> {
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &_| on_data(data),
        move |e| {
            eprintln!("microphone: {e}");
            errored.store(true, Ordering::Relaxed);
        },
        None,
    )?;
    Ok(stream)
}

fn build_mono_f32(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    out: Arc<Mutex<Vec<f32>>>,
    errored: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    build_stream::<f32>(device, config, errored.clone(), move |data| {
        if let Some(mut raw) = raw_buffer(&out, data.len(), &errored) {
            raw.extend_from_slice(data);
        }
    })
}

/// The consumer only swaps preallocated buffers. Never wait for it, allocate on
/// the audio callback, or report a dropped input block as continuous speech.
fn raw_buffer<'a>(
    raw: &'a Mutex<Vec<f32>>,
    count: usize,
    errored: &AtomicBool,
) -> Option<std::sync::MutexGuard<'a, Vec<f32>>> {
    for _ in 0..16 {
        if let Ok(buf) = raw.try_lock() {
            if count <= buf.capacity() - buf.len() {
                return Some(buf);
            }
            break;
        }
        std::hint::spin_loop();
    }
    errored.store(true, Ordering::Release);
    None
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
    build_stream::<T>(device, config, errored.clone(), move |data| {
        let Some(mut out) = raw_buffer(&out, data.len() / channels, &errored) else { return };
        if channels == 1 {
            out.extend(data.iter().map(|&s| <f32 as FromSample<T>>::from_sample_(s)));
        } else {
            out.extend(
                data.chunks_exact(channels)
                    .map(|f| f.iter().map(|&s| <f32 as FromSample<T>>::from_sample_(s)).sum::<f32>() / channels as f32),
            );
        }
    })
}

fn chunk_rms(samples: &[f32]) -> f32 {
    let tail = &samples[samples.len().saturating_sub(SR as usize / 20)..];
    (tail.iter().map(|x| x * x).sum::<f32>() / tail.len().max(1) as f32).sqrt()
}

/// Records from the named input device, or the system default only when None.
/// The cpal::Stream lives exclusively on the spawned capture thread so `Recording` is Send without unsafe.
pub fn start(device: Option<&str>) -> Result<Recording> {
    start_controlled(device, CaptureControl::default(), || {})
}

/// Call from a worker. The capture thread acknowledges stream closure even on startup failure.
pub fn start_controlled(
    device: Option<&str>,
    control: CaptureControl,
    on_closed: impl FnOnce() + Send + 'static,
) -> Result<Recording> {
    let want = device.map(String::from);
    let state = Arc::new(Mutex::new(LiveState {
        audio_16k: Vec::with_capacity(SR as usize),
        quiet: QuietTracker::new(SR),
    }));
    let rms_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
    let (init_tx, init_rx) = mpsc::channel();
    let (control_c, state_c, rms_c) = (control.clone(), state.clone(), rms_bits.clone());
    let handle = std::thread::spawn(move || {
        let result = capture_thread(want.as_deref(), &control_c, state_c, rms_c, init_tx);
        control_c.0.lock().unwrap().closed = Some(Instant::now());
        on_closed();
        result
    });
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

    Ok(Recording { control, state, rms_bits, handle: Some(handle), device: dev_name })
}

fn capture_thread(
    want: Option<&str>,
    control: &CaptureControl,
    state: Arc<Mutex<LiveState>>,
    rms_bits: Arc<AtomicU32>,
    init_tx: mpsc::Sender<Result<String>>,
) -> Result<Vec<f32>> {
    let opened = match (|| {
        ensure!(!control.should_stop(true), "recording stopped before microphone opened");
        let input = open_input(want)?;
        ensure!(!control.should_stop(true), "recording stopped while microphone opened");
        Ok(input)
    })() {
        Ok(x) => {
            init_tx.send(Ok(x.device.clone())).map_err(|_| anyhow!("recording abandoned"))?;
            x
        }
        Err(e) => {
            let _ = init_tx.send(Err(e));
            bail!("failed to open microphone");
        }
    };

    record_opened(opened, control, state, rms_bits)
}

fn record_opened(
    mut opened: OpenedStream,
    control: &CaptureControl,
    state: Arc<Mutex<LiveState>>,
    rms_bits: Arc<AtomicU32>,
) -> Result<Vec<f32>> {
    let mut resampler = StreamResampler::new(opened.rate)?;
    let mut raw_scratch = Vec::with_capacity(opened.rate as usize);
    let mut s16_scratch = Vec::with_capacity(opened.rate as usize);
    let mut flush_chunk = |chunk: &[f32], resampler: &mut StreamResampler| -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        resampler.push_into(chunk, &mut s16_scratch)?;
        if !s16_scratch.is_empty() {
            rms_bits.store(chunk_rms(&s16_scratch).to_bits(), Ordering::Relaxed);
            state.lock().unwrap().append(&s16_scratch)?;
        }
        Ok(())
    };

    let mut last_audio = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(15));
        raw_scratch.clear();
        std::mem::swap(&mut raw_scratch, &mut *opened.raw.lock().unwrap());
        if !raw_scratch.is_empty() {
            last_audio = Instant::now();
            flush_chunk(&raw_scratch, &mut resampler)?;
        }
        ensure!(!opened.errored.load(Ordering::Acquire) && last_audio.elapsed() <= Duration::from_secs(2),
            "recording interrupted: microphone disconnected, stalled or overflowed");
        if control.should_stop(state.lock().unwrap().quiet.is_quiet()) {
            break;
        }
    }

    opened.stream.take();
    ensure!(!opened.errored.load(Ordering::Acquire), "recording interrupted while stopping microphone");
    raw_scratch.clear();
    std::mem::swap(&mut raw_scratch, &mut *opened.raw.lock().unwrap());
    flush_chunk(&raw_scratch, &mut resampler)?;
    let tail_16k = resampler.finish()?;
    let mut st = state.lock().unwrap();
    if !tail_16k.is_empty() {
        st.append(&tail_16k)?;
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
    pub fn control(&self) -> CaptureControl {
        self.control.clone()
    }

    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn reader(&self) -> AudioReader {
        AudioReader { state: self.state.clone(), rms_bits: self.rms_bits.clone() }
    }

    /// Drains and returns newly resampled 16 kHz samples since the last call.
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

    /// Stops the microphone, flushes the resampler, and returns only the remaining undrained tail
    /// 16 kHz samples (or the complete recording if `drain_16k` was never called).
    pub fn finish(mut self) -> Result<Vec<f32>> {
        self.control.finish();
        self.handle.take().expect("capture handle").join().map_err(|_| anyhow!("capture thread panicked"))?
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if self.handle.is_some() {
            // Error exit (e.g. failed calibration). Never join a device thread on the UI.
            self.control.cancel();
        }
    }
}

struct BusSync {
    stream_open: bool,
}

/// Continuous 16 kHz audio bus with hot-plug device recovery and pause/resume stream release,
/// used when always-on listening (wake word) is enabled.
pub struct AudioBus {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    latest_rms: Arc<AtomicU32>,
    want_device: Arc<Mutex<Option<String>>>,
    device_dirty: Arc<AtomicBool>,
    active_device: Arc<Mutex<String>>,
    last_error: Arc<Mutex<Option<String>>>,
    wake: Arc<(Mutex<BusSync>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl AudioBus {
    pub fn start(
        device: Option<&str>,
        stop: Arc<AtomicBool>,
        mut on_chunk: impl FnMut(&[f32]) + Send + 'static,
        on_devices_changed: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        ensure!(!stop.load(Ordering::Acquire), "wake listening cancelled");
        let paused = Arc::new(AtomicBool::new(false));
        let latest_rms = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let want_device = Arc::new(Mutex::new(device.map(String::from)));
        let device_dirty = Arc::new(AtomicBool::new(false));
        let active_device = Arc::new(Mutex::new(String::new()));
        let last_error = Arc::new(Mutex::new(None));
        let wake = Arc::new((Mutex::new(BusSync { stream_open: false }), Condvar::new()));
        let (init_tx, init_rx) = mpsc::channel();

        let (stop_c, paused_c, rms_c, want_c, dirty_c, active_c, err_c, wake_c) = (
            stop.clone(),
            paused.clone(),
            latest_rms.clone(),
            want_device.clone(),
            device_dirty.clone(),
            active_device.clone(),
            last_error.clone(),
            wake.clone(),
        );
        let handle = std::thread::spawn(move || {
            if stop_c.load(Ordering::Acquire) {
                let _ = init_tx.send(Err(anyhow::anyhow!("wake listening cancelled")));
                return;
            }
            let initial_want = want_c.lock().unwrap().clone();
            let first = match open_input(initial_want.as_deref()) {
                Ok(x) => x,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };
            let mut resampler = match StreamResampler::new(first.rate) {
                Ok(r) => r,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };
            *active_c.lock().unwrap() = first.device.clone();
            let mut raw_scratch = Vec::with_capacity(first.rate as usize);
            let mut s16_scratch = Vec::with_capacity(first.rate as usize);
            let mut opened = Some(first);
            {
                let (mu, cvar) = &*wake_c;
                mu.lock().unwrap().stream_open = true;
                cvar.notify_all();
            }
            if init_tx.send(Ok(())).is_err() {
                return;
            }

            let set_stream_open = |open: bool| {
                let (mu, cvar) = &*wake_c;
                let mut sync = mu.lock().unwrap();
                sync.stream_open = open;
                cvar.notify_all();
            };

            let wait_interruptible = |dur: Duration, check_dirty: bool| {
                let (mu, cvar) = &*wake_c;
                let guard = mu.lock().unwrap();
                if stop_c.load(Ordering::Acquire)
                    || (check_dirty && dirty_c.load(Ordering::Acquire))
                    || paused_c.load(Ordering::Acquire)
                {
                    return;
                }
                let _ = cvar.wait_timeout(guard, dur);
            };

            let mut last_audio = Instant::now();
            let mut backoff_ms = 250u64;

            while !stop_c.load(Ordering::Acquire) {
                if paused_c.load(Ordering::Acquire) {
                    if opened.take().is_some() {
                        rms_c.store(0.0f32.to_bits(), Ordering::Relaxed);
                        set_stream_open(false);
                    }
                    let (mu, cvar) = &*wake_c;
                    let guard = mu.lock().unwrap();
                    if paused_c.load(Ordering::Acquire) && !stop_c.load(Ordering::Acquire) {
                        let _ = cvar.wait_timeout(guard, Duration::from_millis(50));
                    }
                    continue;
                }

                if opened.is_none() {
                    dirty_c.store(false, Ordering::Release);
                    let want = want_c.lock().unwrap().clone();
                    match open_input(want.as_deref()) {
                        Ok(reopened) => {
                            if paused_c.load(Ordering::Acquire) || stop_c.load(Ordering::Acquire) {
                                drop(reopened);
                                continue;
                            }
                            resampler = match StreamResampler::new(reopened.rate) {
                                Ok(r) => r,
                                Err(e) => {
                                    drop(reopened);
                                    *err_c.lock().unwrap() = Some(format!("input conversion failed: {e}"));
                                    wait_interruptible(Duration::from_millis(backoff_ms), true);
                                    continue;
                                }
                            };
                            raw_scratch.clear();
                            raw_scratch.reserve(reopened.rate as usize);
                            *active_c.lock().unwrap() = reopened.device.clone();
                            *err_c.lock().unwrap() = None;
                            opened = Some(reopened);
                            set_stream_open(true);
                            last_audio = Instant::now();
                            backoff_ms = 250;
                            on_devices_changed();
                        }
                        Err(e) => {
                            *err_c.lock().unwrap() = Some(format!("{e:#}"));
                            wait_interruptible(Duration::from_millis(backoff_ms), true);
                            backoff_ms = (backoff_ms * 2).min(2000);
                            continue;
                        }
                    }
                }

                wait_interruptible(Duration::from_millis(15), true);
                if stop_c.load(Ordering::Acquire) || paused_c.load(Ordering::Acquire) {
                    continue;
                }

                let mut errored = {
                    let cur = opened.as_ref().expect("opened checked above");
                    raw_scratch.clear();
                    std::mem::swap(&mut raw_scratch, &mut *cur.raw.lock().unwrap());
                    cur.errored.load(Ordering::Acquire)
                };

                if !errored && !raw_scratch.is_empty() {
                    last_audio = Instant::now();
                    backoff_ms = 250;
                    errored = resampler.push_into(&raw_scratch, &mut s16_scratch).is_err();
                    if !errored && !s16_scratch.is_empty() {
                        rms_c.store(chunk_rms(&s16_scratch).to_bits(), Ordering::Relaxed);
                        on_chunk(&s16_scratch);
                    }
                }

                let device_changed = dirty_c.swap(false, Ordering::AcqRel);
                if device_changed || errored || last_audio.elapsed() > Duration::from_secs(2) {
                    opened.take();
                    set_stream_open(false);
                    *active_c.lock().unwrap() = String::new();
                    *err_c.lock().unwrap() = Some("microphone changed or interrupted".into());
                    rms_c.store(0.0f32.to_bits(), Ordering::Relaxed);
                    // Notify the coordinator immediately so a hands-free turn cannot span a gap.
                    on_devices_changed();
                }
            }
            opened.take();
            set_stream_open(false);
        });

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                paused,
                latest_rms,
                want_device,
                device_dirty,
                active_device,
                last_error,
                wake,
                handle: Some(handle),
            }),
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

    pub fn devices() -> Vec<String> {
        devices()
    }

    pub fn active_device(&self) -> String {
        self.active_device.lock().unwrap().clone()
    }

    pub fn rms(&self) -> f32 {
        f32::from_bits(self.latest_rms.load(Ordering::Relaxed))
    }

    /// Lock-free RMS bit handle (`f32::to_bits`) for UI meters.
    pub fn rms_bits(&self) -> Arc<AtomicU32> {
        self.latest_rms.clone()
    }

    /// Updates the desired input device; a true no-op if `device` matches the currently configured one.
    pub fn set_device(&self, device: Option<&str>) {
        let mut w = self.want_device.lock().unwrap();
        if w.as_deref() == device {
            return;
        }
        *w = device.map(String::from);
        drop(w);
        self.device_dirty.store(true, Ordering::Release);
        self.wake.1.notify_all();
    }

    /// Pauses or resumes capture, releasing the underlying CPAL stream while paused so PTT
    /// `capture::start` never opens a duplicate concurrent stream.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        let (mu, cvar) = &*self.wake;
        let mut sync = mu.lock().unwrap();
        cvar.notify_all();
        if paused {
            let deadline = Instant::now() + Duration::from_millis(150);
            while sync.stream_open && !self.stop.load(Ordering::Acquire) {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (g, res) = cvar.wait_timeout(sync, rem).unwrap();
                sync = g;
                if res.timed_out() {
                    break;
                }
            }
        }
    }

    pub fn take_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().take()
    }
}

impl Drop for AudioBus {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.1.notify_all();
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
    fn cancelled_open_acknowledges_without_opening_input() {
        let control = CaptureControl::default();
        control.cancel();
        let (tx, rx) = mpsc::channel();
        assert!(start_controlled(None, control.clone(), move || tx.send(()).unwrap()).is_err());
        assert!(rx.try_recv().is_ok());
        assert!(control.0.lock().unwrap().closed.is_some());
    }

    /// Drive the actual capture loop from prefilled input without an OS device.
    fn fake_recording(errored: bool) -> Recording {
        let control = CaptureControl::default();
        let state = Arc::new(Mutex::new(LiveState { audio_16k: vec![], quiet: QuietTracker::new(SR) }));
        let rms_bits = Arc::new(AtomicU32::new(0));
        let (stop, st, rms) = (control.clone(), state.clone(), rms_bits.clone());
        let handle = std::thread::spawn(move || {
            let opened = OpenedStream {
                stream: None,
                device: "test".into(),
                rate: SR,
                raw: Arc::new(Mutex::new(vec![0.2; SR as usize / 2])),
                errored: Arc::new(AtomicBool::new(errored)),
            };
            let result = record_opened(opened, &stop, st, rms);
            stop.0.lock().unwrap().closed = Some(Instant::now());
            result
        });
        Recording { control, state, rms_bits, handle: Some(handle), device: "test".into() }
    }

    #[test]
    fn controlled_finish_honors_the_tail_and_cancel_overrides_release() {
        let rec = fake_recording(false);
        let control = rec.control();
        control.stop();
        let audio = rec.finish().unwrap();
        assert_eq!(audio.len(), SR as usize / 2);
        assert!((MAX_TAIL..=Duration::from_millis(500)).contains(&control.tail_elapsed()));

        let rec = fake_recording(false);
        let control = rec.control();
        control.stop();
        control.cancel();
        // No worker drains or joins the recording while capture receives stop.
        let start = Instant::now();
        while !rec.is_finished() && start.elapsed() < Duration::from_millis(200) {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(rec.is_finished());
        assert!(control.tail_elapsed() <= Duration::from_millis(200));
        rec.finish().unwrap();
    }

    #[test]
    fn dropping_recording_signals_capture_and_disconnect_is_an_error() {
        let rec = fake_recording(false);
        let control = rec.control();
        drop(rec);
        assert!(control.should_stop(false));
        let rec = fake_recording(true);
        assert!(rec.finish().unwrap_err().to_string().contains("interrupted"));
    }

    #[test]
    fn input_buffers_fail_closed_on_backpressure() {
        let mut st = LiveState { audio_16k: vec![0.0; MAX_BACKLOG], quiet: QuietTracker::new(SR) };
        assert!(st.append(&[0.0]).is_err());
        assert_eq!(st.audio_16k.len(), MAX_BACKLOG);

        let raw = Mutex::new(Vec::with_capacity(4));
        let failed = AtomicBool::new(false);
        let mut guard = raw_buffer(&raw, 4, &failed).unwrap();
        guard.extend_from_slice(&[1.0; 4]);
        assert!(raw_buffer(&raw, 1, &failed).is_none());
        assert!(failed.swap(false, Ordering::Relaxed));
        drop(guard);
        assert!(raw_buffer(&raw, 1, &failed).is_none());
        assert!(failed.load(Ordering::Relaxed));
    }

    #[test]
    fn top_decile_tracker_matches_reference_sort() {
        let mut tracker = P90Tracker::new();
        let mut vals = Vec::new();
        let mut rng = 0x1234_5678u32;
        for i in 0..300 {
            let v = match i % 4 {
                0 => 0.0,
                1 => (i as f32) * 0.002,
                2 => (300 - i) as f32 * 0.002,
                _ => {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    (rng % 5_000) as f32 / 5_000.0
                }
            };
            vals.push(v);
            tracker.push(v);
            let mut sorted = vals.clone();
            sorted.sort_by(f32::total_cmp);
            let want = sorted[sorted.len() * 9 / 10];
            assert_eq!(tracker.loud().to_bits(), want.to_bits(), "mismatch at {i}");
        }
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

    #[test]
    fn streaming_resampler_44100_to_16000_parity_and_buffer_reuse() {
        let tone = |sr: f32, n: usize| (0..n).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let src = tone(44_100.0, 44_100);
        let mut sr = StreamResampler::new(44_100).unwrap();
        let in_ptr = sr.in_buf[0].as_ptr();
        let out_ptr = sr.out_buf[0].as_ptr();
        let mut scratch = Vec::with_capacity(4096);
        let mut out = Vec::new();
        for chunk in src.chunks(661) {
            sr.push_into(chunk, &mut scratch).unwrap();
            out.extend_from_slice(&scratch);
            assert_eq!(sr.in_buf[0].as_ptr(), in_ptr, "in_buf reallocated");
            assert_eq!(sr.out_buf[0].as_ptr(), out_ptr, "out_buf reallocated");
        }
        out.extend(sr.finish().unwrap());
        assert!((out.len() as i64 - 16_000).abs() <= 2, "{}", out.len());
        let batch = resample(src, 44_100).unwrap();
        let n = out.len().min(batch.len()).min(15_600);
        let parity_err = out[400..n].iter().zip(&batch[400..n]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(parity_err < 1e-4, "batch parity max error {parity_err}");
        let want = tone(16_000.0, 16_000);
        let err = out[400..15_600].iter().zip(&want[400..15_600]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.05, "tone max error {err}");
    }

    #[test]
    fn audio_reader_drain_consumes_live_state_and_exposes_rms_bits() {
        let state = Arc::new(Mutex::new(LiveState {
            audio_16k: vec![0.1, 0.2, 0.3],
            quiet: QuietTracker::new(SR),
        }));
        let rms_bits = Arc::new(AtomicU32::new(0.42f32.to_bits()));
        let reader = AudioReader { state: state.clone(), rms_bits: rms_bits.clone() };

        assert!((reader.rms() - 0.42).abs() < 1e-6);
        assert_eq!(f32::from_bits(reader.rms_bits().load(Ordering::Relaxed)), reader.rms());

        assert_eq!(reader.drain_16k(), vec![0.1, 0.2, 0.3]);
        assert!(state.lock().unwrap().audio_16k.is_empty());
        assert!(reader.drain_16k().is_empty());

        state.lock().unwrap().audio_16k.extend_from_slice(&[0.4, 0.5]);
        assert_eq!(reader.drain_16k(), vec![0.4, 0.5]);
        assert!(state.lock().unwrap().audio_16k.is_empty());
    }

    #[test]
    fn quiet_tracker_long_stream_is_fast() {
        let start = Instant::now();
        let mut qt = QuietTracker::new(SR);
        let frame = vec![0.2f32; 320];
        for _ in 0..30_000 {
            qt.push(&frame);
        }
        assert!(!qt.is_quiet());
        let quiet = vec![0.001f32; 320 * 6];
        qt.push(&quiet);
        assert!(qt.is_quiet());
        assert!(start.elapsed() < Duration::from_secs(2), "QuietTracker took {:?}", start.elapsed());
    }
}
