//! Microphone capture: the default input device, downmixed to mono and resampled to 16 kHz when recording stops.
//!
//! shortcut: the stream is opened on hotkey press and closed on release, so there is no pre-roll (plan step 3.2
//! wants 1 s before speech) and the first ~50 ms after the press can be lost while the device starts. Keeping the
//! stream open fixes both but keeps macOS's mic indicator on; decide that with the VAD work (step 3.3).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};

pub const SR: u32 = 16_000;

pub struct Recording {
    _stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    pub device: String,
}

/// cpal::Stream is not Send on every platform; on macOS (CoreAudio) it is only ever touched from the thread
/// that holds the app's Mutex, which serializes access.
unsafe impl Send for Recording {}

fn name(d: &cpal::Device) -> String {
    d.description().map(|d| d.to_string()).unwrap_or_else(|_| "microphone".into())
}

/// Names of the input devices, for the settings menu.
pub fn devices() -> Vec<String> {
    cpal::default_host().input_devices().map(|ds| ds.map(|d| name(&d)).collect()).unwrap_or_default()
}

/// Records from the named input device, or the system default when None or no longer connected.
pub fn start(device: Option<&str>) -> Result<Recording> {
    let host = cpal::default_host();
    let device = device
        .and_then(|want| host.input_devices().ok()?.find(|d| name(d) == want))
        .or_else(|| host.default_input_device())
        .ok_or_else(|| anyhow!("no microphone found"))?;
    let name = name(&device);
    let config = device.default_input_config().context("reading the microphone's format")?;
    let (rate, channels) = (config.sample_rate(), config.channels() as usize);
    let samples = Arc::new(Mutex::new(Vec::with_capacity(rate as usize * 30)));
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config.into(), channels, samples.clone()),
        SampleFormat::I16 => build::<i16>(&device, config.into(), channels, samples.clone()),
        SampleFormat::I32 => build::<i32>(&device, config.into(), channels, samples.clone()),
        f => bail!("unsupported microphone sample format {f}"),
    }?;
    stream.play().context("starting the microphone")?;
    Ok(Recording { _stream: stream, samples, rate, device: name })
}

fn build<T: SizedSample>(device: &cpal::Device, config: cpal::StreamConfig, channels: usize, out: Arc<Mutex<Vec<f32>>>) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &_| {
            let mut out = out.lock().unwrap();
            out.extend(data.chunks_exact(channels).map(|f| f.iter().map(|&s| <f32 as FromSample<T>>::from_sample_(s)).sum::<f32>() / channels as f32));
        },
        |e| eprintln!("microphone: {e}"),
        None,
    )?;
    Ok(stream)
}

/// Same rule as the phone receiver's segmenter (cadence/phone/segment.py): quiet is below this fraction of
/// the loud (p90) 20 ms frame level so far.
const QUIET: f32 = 0.15;
/// How much trailing audio must be quiet before the recording can stop.
const QUIET_TAIL: f32 = 0.1;

/// True when the last QUIET_TAIL seconds are quiet relative to the loudest part of the recording.
pub fn ends_quiet(samples: &[f32], rate: u32) -> bool {
    let frame = rate as usize / 50;
    let rms: Vec<f32> = samples.chunks_exact(frame).map(|f| (f.iter().map(|x| x * x).sum::<f32>() / frame as f32).sqrt()).collect();
    let tail = (QUIET_TAIL * 50.0) as usize;
    if rms.len() < tail {
        return true;
    }
    let mut sorted = rms.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted[sorted.len() * 9 / 10];
    rms[rms.len() - tail..].iter().all(|&r| r <= QUIET * loud)
}

impl Recording {
    /// RMS of the last 50 ms, for the level meter.
    pub fn rms(&self) -> f32 {
        let s = self.samples.lock().unwrap();
        let tail = &s[s.len().saturating_sub(self.rate as usize / 20)..];
        if tail.is_empty() {
            return 0.0;
        }
        (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt()
    }

    /// Keeps recording after the hotkey is released until the audio goes quiet (the user is usually still
    /// finishing the last word), at most `max`. Returns how long it waited.
    pub fn wait_for_quiet(&self, max: Duration) -> Duration {
        let start = Instant::now();
        while start.elapsed() < max && !ends_quiet(&self.samples.lock().unwrap(), self.rate) {
            std::thread::sleep(Duration::from_millis(20));
        }
        start.elapsed()
    }

    /// Stops the microphone and returns mono 16 kHz audio.
    pub fn finish(self) -> Result<Vec<f32>> {
        let rate = self.rate;
        let samples = std::mem::take(&mut *self.samples.lock().unwrap());
        drop(self); // closes the stream (and the mic indicator) before resampling
        resample(samples, rate)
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
    fn resamples_48k_tone_to_16k_keeping_length_and_pitch() {
        let tone = |sr: f32, n: usize| (0..n).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let out = resample(tone(48_000.0, 48_000), 48_000).unwrap();
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        let want = tone(16_000.0, 16_000);
        let err = out[200..15_800].iter().zip(&want[200..15_800]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.01, "max error {err}");
    }
}
