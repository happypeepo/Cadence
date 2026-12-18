//! Cross-platform system / meeting audio capture for the Local Notetaker (Objective #14).
//!
//! - macOS 14.2+: native CoreAudio Process Tap (`AudioHardwareCreateProcessTap` + private aggregate
//!   device, capturing Zoom/Meet/Teams/browser audio even on headphones), with automatic fallback
//!   to any virtual loopback device (e.g. BlackHole 2ch, Loopback Audio).
//! - Windows: native `cpal` WASAPI loopback on the default output device.
//! - Linux: PipeWire / PulseAudio `.monitor` input source via `cpal`.
//!
//! All platforms downmix to mono and resample to 16 kHz f32 via `StreamResampler`, matching
//! `capture::Recording::drain_16k()`.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::capture::StreamResampler;

/// Returns true if an input device name represents a virtual loopback or monitor source.
pub fn is_loopback_device_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("blackhole")
        || lower.contains("loopback")
        || lower.contains("soundflower")
        || lower.contains("vb-cable")
        || lower.contains("cable output")
        || lower.starts_with("monitor of ")
        || lower.ends_with(".monitor")
}

/// Root-mean-square energy of a PCM slice (0.0 for empty slices).
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&x| (x as f64) * (x as f64)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Suppresses speaker-to-mic bleed when remote system audio is actively playing and the mic
/// signal is noticeably weaker than the remote signal. On headphones `mic_rms` is ~0 while
/// remote speaks, so this prevents duplicate `Me` transcripts on both headphones and speakers.
pub fn should_suppress_mic_bleed(mic_rms: f32, sys_rms: f32) -> bool {
    const ACTIVE_SYS_RMS: f32 = 0.008;
    const BLEED_RATIO: f32 = 0.65;
    sys_rms >= ACTIVE_SYS_RMS && mic_rms < sys_rms * BLEED_RATIO
}

struct CaptureState {
    resampler: StreamResampler,
    pcm_16k: Vec<f32>,
    channels: usize,
}

impl CaptureState {
    fn push_interleaved(&mut self, samples: &[f32]) {
        if samples.is_empty() || self.channels == 0 {
            return;
        }
        let mono: Vec<f32> = if self.channels == 1 {
            samples.to_vec()
        } else {
            samples
                .chunks_exact(self.channels)
                .map(|frame| frame.iter().sum::<f32>() / self.channels as f32)
                .collect()
        };
        // push_into clears its output, so append instead of resampling straight into pcm_16k.
        if let Ok(out) = self.resampler.push(&mono) {
            self.pcm_16k.extend_from_slice(&out);
        }
    }
}

/// Active system-audio capture handle. Stops and releases all OS audio resources on `Drop`.
pub struct SystemAudioCapture {
    _stream: cpal::Stream,
    #[cfg(target_os = "macos")]
    _tap_guard: Option<macos_tap::TapGuard>,
    state: Arc<Mutex<CaptureState>>,
    source: String,
}

impl SystemAudioCapture {
    /// Starts capturing system / meeting audio on the current OS.
    pub fn start() -> Result<Self> {
        #[cfg(target_os = "macos")]
        {
            return start_macos();
        }
        #[cfg(target_os = "windows")]
        {
            return start_windows();
        }
        #[cfg(target_os = "linux")]
        {
            return start_linux();
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            bail!("System audio capture is not supported on this OS")
        }
    }

    pub fn source_name(&self) -> &str {
        &self.source
    }

    /// Drains newly captured 16 kHz mono f32 samples.
    pub fn drain_16k(&self) -> Vec<f32> {
        let mut g = self.state.lock().unwrap();
        std::mem::take(&mut g.pcm_16k)
    }

    /// Stops capture and returns any remaining 16 kHz mono samples.
    pub fn finish(self) -> Vec<f32> {
        drop(self._stream);
        #[cfg(target_os = "macos")]
        drop(self._tap_guard);
        let mut g = self.state.lock().unwrap();
        std::mem::take(&mut g.pcm_16k)
    }
}

fn open_cpal_input(
    device: &cpal::Device,
    source: String,
    #[cfg(target_os = "macos")] tap_guard: Option<macos_tap::TapGuard>,
) -> Result<SystemAudioCapture> {
    let config = device
        .default_input_config()
        // A Windows output device has no input config; cpal opens its input stream as WASAPI loopback.
        .or_else(|_| device.default_output_config())
        .context("Failed to read system audio input config")?;
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let state = Arc::new(Mutex::new(CaptureState {
        resampler: StreamResampler::new(rate)?,
        pcm_16k: Vec::new(),
        channels,
    }));
    let st = state.clone();
    let err_fn = |err| eprintln!("cadence: system audio stream error: {err}");
    let stream_cfg: cpal::StreamConfig = config.clone().into();

    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            stream_cfg,
            move |data: &[f32], _| st.lock().unwrap().push_interleaved(data),
            err_fn,
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_input_stream(
            stream_cfg,
            move |data: &[i16], _| {
                let f: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                st.lock().unwrap().push_interleaved(&f);
            },
            err_fn,
            None,
        )?,
        cpal::SampleFormat::U16 => device.build_input_stream(
            stream_cfg,
            move |data: &[u16], _| {
                let f: Vec<f32> = data.iter().map(|&s| (s as f32 - 32768.0) / 32768.0).collect();
                st.lock().unwrap().push_interleaved(&f);
            },
            err_fn,
            None,
        )?,
        other => bail!("Unsupported system audio sample format: {other:?}"),
    };
    stream.play().context("Failed to start system audio stream")?;
    Ok(SystemAudioCapture {
        _stream: stream,
        #[cfg(target_os = "macos")]
        _tap_guard: tap_guard,
        state,
        source,
    })
}

fn device_label(d: &cpal::Device) -> Option<String> {
    // The bare name: Display appends manufacturer and driver, which never matches a device name.
    d.description().ok().map(|desc| desc.name().to_string())
}

#[cfg(target_os = "macos")]
fn start_macos() -> Result<SystemAudioCapture> {
    let host = cpal::default_host();
    // 1. Prefer native macOS 14.2+ CoreAudio Process Tap (works on headphones, zero setup).
    // The tap's aggregate device needs a real output device as its clock, or it delivers no audio.
    let output_uid = host.default_output_device().and_then(|d| d.id().ok()).map(|id| id.id().to_string());
    if let Some(guard) = output_uid.and_then(|uid| macos_tap::TapGuard::create(&uid).ok()) {
        // A new aggregate device takes a moment to show up in the device list.
        for _ in 0..20 {
            let found = host.input_devices().ok().and_then(|mut devices| {
                devices.find(|d| d.id().is_ok_and(|id| id.id() == guard.device_uid()))
            });
            if let Some(dev) = found {
                match open_cpal_input(&dev, "System Audio (CoreAudio Tap)".into(), Some(guard)) {
                    Ok(cap) => return Ok(cap),
                    Err(e) => eprintln!("cadence: system audio tap: {e:#}"),
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    // 2. Fallback to any installed virtual loopback device (e.g. BlackHole 2ch, Loopback Audio).
    if let Ok(devices) = host.input_devices() {
        for dev in devices {
            if let Some(name) = device_label(&dev) {
                if is_loopback_device_name(&name) {
                    return open_cpal_input(&dev, name, None);
                }
            }
        }
    }
    bail!(
        "Grant Screen & System Audio Recording in System Settings (or install BlackHole 2ch) to capture meeting audio."
    )
}

#[cfg(target_os = "windows")]
fn start_windows() -> Result<SystemAudioCapture> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("No default Windows output device for WASAPI loopback")?;
    let name = device_label(&device).unwrap_or_else(|| "WASAPI Loopback".into());
    open_cpal_input(&device, format!("System Audio ({name})"))
}

#[cfg(target_os = "linux")]
fn start_linux() -> Result<SystemAudioCapture> {
    let host = cpal::default_host();
    if let Ok(devices) = host.input_devices() {
        for dev in devices {
            if let Some(name) = device_label(&dev) {
                if is_loopback_device_name(&name) {
                    return open_cpal_input(&dev, format!("System Audio ({name})"));
                }
            }
        }
    }
    bail!("No PipeWire/PulseAudio monitor source found for system audio capture")
}

#[cfg(target_os = "macos")]
mod macos_tap {
    use anyhow::{bail, Result};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, rc::Retained};
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TAP_SEQ: AtomicU64 = AtomicU64::new(1);

    type OSStatus = i32;
    type AudioObjectID = u32;

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioHardwareCreateProcessTap(
            in_description: *const AnyObject,
            out_tap_id: *mut AudioObjectID,
        ) -> OSStatus;
        fn AudioHardwareDestroyProcessTap(in_tap_id: AudioObjectID) -> OSStatus;
        fn AudioHardwareCreateAggregateDevice(
            in_description: *const c_void,
            out_device_id: *mut AudioObjectID,
        ) -> OSStatus;
        fn AudioHardwareDestroyAggregateDevice(in_device_id: AudioObjectID) -> OSStatus;
    }

    pub(super) struct TapGuard {
        tap_id: AudioObjectID,
        agg_id: AudioObjectID,
        uid: String,
    }

    impl TapGuard {
        pub(super) fn device_uid(&self) -> &str {
            &self.uid
        }

        pub(super) fn create(output_uid: &str) -> Result<Self> {
            let Some(cls) = AnyClass::get(c"CATapDescription") else {
                bail!("CATapDescription unavailable (requires macOS 14.2+)");
            };
            let seq = TAP_SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!("Cadence System Audio Tap {}-{seq}", std::process::id());
            let uid = format!("dev.cadence.tap.{}.{seq}", std::process::id());

            unsafe {
                let empty: Retained<NSArray<NSNumber>> = NSArray::new();
                let alloc: *mut AnyObject = msg_send![cls, alloc];
                let desc: *mut AnyObject =
                    msg_send![alloc, initStereoGlobalTapButExcludeProcesses: &*empty];
                if desc.is_null() {
                    bail!("CATapDescription init failed");
                }
                let _: () = msg_send![desc, setMuteBehavior: 0isize]; // CATapUnmuted
                let _: () = msg_send![desc, setPrivate: true];
                let ns_name = NSString::from_str(&name);
                let _: () = msg_send![desc, setName: &*ns_name];

                let mut tap_id: AudioObjectID = 0;
                let st = AudioHardwareCreateProcessTap(desc, &mut tap_id);
                let tap_uuid: Option<Retained<AnyObject>> = msg_send![desc, UUID];
                let tap_uid_str: Option<Retained<NSString>> = tap_uuid
                    .as_deref()
                    .and_then(|u| msg_send![u, UUIDString]);
                let _: () = msg_send![desc, release];
                if st != 0 || tap_id == 0 {
                    bail!("AudioHardwareCreateProcessTap failed (OSStatus {st})");
                }
                let Some(tap_uid) = tap_uid_str else {
                    AudioHardwareDestroyProcessTap(tap_id);
                    bail!("CATapDescription missing UUID");
                };

                // Build aggregate device wrapping the tap so cpal can open it as a standard input device.
                let k_uid = NSString::from_str("uid");
                let k_name = NSString::from_str("name");
                let k_private = NSString::from_str("private");
                let k_tap_list = NSString::from_str("taps");
                let k_tap_auto = NSString::from_str("tapautostart");
                let k_drift = NSString::from_str("drift");
                let k_main = NSString::from_str("master");
                let k_subdevices = NSString::from_str("subdevices");
                let out_uid = NSString::from_str(output_uid);
                let sub_entry = NSDictionary::<NSString, AnyObject>::from_slices(
                    &[&*k_uid],
                    &[(&*out_uid as &NSString) as *const NSString as *const AnyObject].map(|p| &*p),
                );
                let subdevices = NSArray::from_slice(&[&*sub_entry as &AnyObject]);

                let tap_entry = NSDictionary::<NSString, AnyObject>::from_slices(
                    &[&*k_uid, &*k_drift],
                    &[
                        (&*tap_uid as &NSString) as *const NSString as *const AnyObject,
                        (&*NSNumber::new_bool(true) as &NSNumber) as *const NSNumber as *const AnyObject,
                    ]
                    .map(|p| &*p),
                );
                let taps = NSArray::from_slice(&[&*tap_entry as &AnyObject]);
                let agg_uid = NSString::from_str(&uid);
                let yes = NSNumber::new_bool(true);
                let agg_desc = NSDictionary::<NSString, AnyObject>::from_slices(
                    &[&*k_uid, &*k_name, &*k_private, &*k_tap_auto, &*k_tap_list, &*k_main, &*k_subdevices],
                    &[
                        (&*agg_uid as &NSString) as *const NSString as *const AnyObject,
                        (&*ns_name as &NSString) as *const NSString as *const AnyObject,
                        (&*yes as &NSNumber) as *const NSNumber as *const AnyObject,
                        (&*yes as &NSNumber) as *const NSNumber as *const AnyObject,
                        (&*taps as &NSArray<AnyObject>) as *const NSArray<AnyObject> as *const AnyObject,
                        (&*out_uid as &NSString) as *const NSString as *const AnyObject,
                        (&*subdevices as &NSArray<AnyObject>) as *const NSArray<AnyObject> as *const AnyObject,
                    ]
                    .map(|p| &*p),
                );

                let mut agg_id: AudioObjectID = 0;
                let st2 = AudioHardwareCreateAggregateDevice(
                    (&*agg_desc as *const NSDictionary<NSString, AnyObject>).cast(),
                    &mut agg_id,
                );
                if st2 != 0 || agg_id == 0 {
                    AudioHardwareDestroyProcessTap(tap_id);
                    bail!("AudioHardwareCreateAggregateDevice failed (OSStatus {st2})");
                }
                Ok(Self { tap_id, agg_id, uid })
            }
        }
    }

    impl Drop for TapGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = AudioHardwareDestroyAggregateDevice(self.agg_id);
                let _ = AudioHardwareDestroyProcessTap(self.tap_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_device_detection() {
        assert!(is_loopback_device_name("BlackHole 2ch"));
        assert!(is_loopback_device_name("Loopback Audio"));
        assert!(is_loopback_device_name("Monitor of Built-in Audio Analog Stereo"));
        assert!(is_loopback_device_name("alsa_output.pci.analog-stereo.monitor"));
        assert!(is_loopback_device_name("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(!is_loopback_device_name("MacBook Air Microphone"));
        assert!(!is_loopback_device_name("AirPods Pro"));
    }

    #[test]
    fn bleed_gate_suppresses_weak_mic_under_active_remote_audio() {
        // Remote speaking loudly, mic only picking up speaker bleed -> suppress mic duplicate.
        assert!(should_suppress_mic_bleed(0.015, 0.05));
        // Local user speaking louder than remote -> keep Me segment.
        assert!(!should_suppress_mic_bleed(0.06, 0.04));
        // Remote silent -> never suppress mic.
        assert!(!should_suppress_mic_bleed(0.002, 0.001));
    }

    #[test]
    fn rms_computes_exact_level() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }
}
