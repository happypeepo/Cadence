//! Cross-platform system / meeting / per-browser audio capture for the Local Notetaker.
//!
//! - macOS 14.2+: native CoreAudio Process Tap (`AudioHardwareCreateProcessTap` + private aggregate
//!   device), supporting either all device audio (`initStereoGlobalTapButExcludeProcesses:`) or
//!   specific browsers/apps (`initStereoMixdownOfProcesses:` over CoreAudio `AudioObjectID`s,
//!   merging parent + helper / WebKit processes), with virtual loopback fallback for all-device mode.
//! - Windows: native `cpal` WASAPI loopback on the default output device (all device audio).
//! - Linux: PipeWire / PulseAudio `.monitor` input source via `cpal` (all device audio) or
//!   `parec --monitor-stream=<idx>` for selected apps discovered via `pactl list sink-inputs`.
//!
//! All platforms downmix to mono and resample to 16 kHz f32, matching `capture::Recording::drain_16k()`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};

use crate::capture::StreamResampler;

/// What audio source(s) the Local Notetaker records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotetakerAudioMode {
    #[default]
    MicOnly,
    MicAndSystem,
    SystemOnly,
}

impl NotetakerAudioMode {
    pub const ALL: [Self; 3] = [Self::MicOnly, Self::MicAndSystem, Self::SystemOnly];

    pub fn label(self) -> &'static str {
        match self {
            Self::MicOnly => "Mic only",
            Self::MicAndSystem => "Mic + Device",
            Self::SystemOnly => "Device only",
        }
    }

    pub fn uses_mic(self) -> bool {
        matches!(self, Self::MicOnly | Self::MicAndSystem)
    }

    pub fn uses_system(self) -> bool {
        matches!(self, Self::MicAndSystem | Self::SystemOnly)
    }
}

/// A selectable browser or application that exposes an OS audio process/stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioAppSource {
    /// Canonical app ID (macOS bundle ID, or Linux process binary/name).
    pub id: String,
    /// Human-readable label shown in the picker (e.g. `"Google Chrome"`, `"Safari"`).
    pub label: String,
    pub is_browser: bool,
    pub is_playing: bool,
    /// CoreAudio `AudioObjectID`s on macOS, or PipeWire/PulseAudio sink-input indices on Linux.
    pub object_ids: Vec<u32>,
}

/// Whether per-browser / per-app capture is supported on this OS.
pub fn supports_app_audio_capture() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// Normalizes a raw macOS bundle ID or Linux binary/app name into a canonical selectable ID.
/// Returns `None` for empty strings, Cadence itself, and OS system audio daemons.
pub fn canonical_app_id(raw_id: &str) -> Option<String> {
    let trimmed = raw_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "dev.cadence.desktop"
        || lower == "cadence-desktop"
        || lower == "systemsoundserverd"
        || lower == "coreaudiod"
        || lower.starts_with("com.apple.cmio.")
        || lower.starts_with("com.apple.accessibility.")
        || lower.starts_with("com.apple.audio.")
        || matches!(
            lower.as_str(),
            "com.apple.audiomxd"
                | "com.apple.universalaccessd"
                | "com.apple.controlcenter"
                | "com.apple.avconferenced"
                | "com.apple.corespeech"
                | "com.apple.loginwindow"
                | "com.apple.powerchime"
                | "com.apple.mediaremoted"
                | "com.apple.assistantd"
                | "com.apple.cloudpaird"
                | "com.apple.telephonyutilities"
                | "com.apple.replayd"
        )
    {
        return None;
    }

    // Safari plays web audio through shared WebKit helper processes.
    if lower.starts_with("com.apple.webkit.") {
        return Some("com.apple.Safari".into());
    }

    // Collapse Chromium/Electron helper bundles (e.g. `com.google.Chrome.helper.Renderer`).
    for marker in [".helper.", ".helper"] {
        if let Some(idx) = lower.find(marker) {
            let base = &trimmed[..idx];
            if !base.is_empty() {
                return Some(base.to_string());
            }
        }
    }

    Some(trimmed.to_string())
}

/// Returns `(friendly_label, is_browser)` for a canonical app ID.
pub fn app_display_info(canonical_id: &str) -> (String, bool) {
    let lower = canonical_id.to_ascii_lowercase();
    let known = match lower.as_str() {
        "com.google.chrome" | "chrome" | "google-chrome" | "google chrome" => {
            Some(("Google Chrome", true))
        }
        "com.google.chrome.canary" | "google-chrome-canary" => Some(("Chrome Canary", true)),
        "org.chromium.chromium" | "chromium" => Some(("Chromium", true)),
        "com.apple.safari" | "safari" => Some(("Safari", true)),
        "company.thebrowser.browser" => Some(("Arc", true)),
        "company.thebrowser.dia" => Some(("Dia", true)),
        "com.brave.browser" | "brave" | "brave-browser" => Some(("Brave", true)),
        "org.mozilla.firefox" | "firefox" => Some(("Firefox", true)),
        "app.zen-browser.zen" | "zen" | "zen-browser" => Some(("Zen Browser", true)),
        "com.microsoft.edgemac" | "msedge" | "microsoft-edge" => Some(("Microsoft Edge", true)),
        "com.operasoftware.opera" | "opera" => Some(("Opera", true)),
        "com.vivaldi.vivaldi" | "vivaldi" => Some(("Vivaldi", true)),
        "com.kagi.kagimacos" => Some(("Orion", true)),
        "ai.perplexity.comet" => Some(("Comet", true)),
        "com.spotify.client" | "spotify" => Some(("Spotify", false)),
        "us.zoom.xos" | "zoom" => Some(("Zoom", false)),
        "com.tinyspeck.slackmacgap" | "slack" => Some(("Slack", false)),
        "com.hnc.discord" | "discord" => Some(("Discord", false)),
        "com.microsoft.teams2" | "com.microsoft.teams" => Some(("Microsoft Teams", false)),
        _ => None,
    };
    if let Some((label, is_browser)) = known {
        return (label.to_string(), is_browser);
    }

    let last = canonical_id
        .rsplit('.')
        .next()
        .unwrap_or(canonical_id)
        .trim();
    if last.is_empty() {
        return (canonical_id.to_string(), false);
    }
    let mut chars = last.chars();
    let label = match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {
            format!("{}{}", c.to_ascii_uppercase(), chars.as_str())
        }
        _ => last.to_string(),
    };
    (label, false)
}

/// Groups raw `(app_id, object_id, is_playing)` entries by canonical app ID, merging object IDs
/// and sorting browsers first, then actively playing apps, then alphabetically by label.
pub fn group_audio_apps(raw: Vec<(String, u32, bool)>) -> Vec<AudioAppSource> {
    let mut by_key: BTreeMap<String, AudioAppSource> = BTreeMap::new();
    for (raw_id, oid, is_playing) in raw {
        let Some(canon) = canonical_app_id(&raw_id) else {
            continue;
        };
        let key = canon.to_ascii_lowercase();
        let entry = by_key.entry(key).or_insert_with(|| {
            let (label, is_browser) = app_display_info(&canon);
            AudioAppSource {
                id: canon,
                label,
                is_browser,
                is_playing: false,
                object_ids: Vec::new(),
            }
        });
        entry.is_playing |= is_playing;
        if !entry.object_ids.contains(&oid) {
            entry.object_ids.push(oid);
        }
    }
    let mut apps: Vec<AudioAppSource> = by_key.into_values().collect();
    apps.sort_by(|a, b| {
        (!a.is_browser)
            .cmp(&(!b.is_browser))
            .then_with(|| (!a.is_playing).cmp(&(!b.is_playing)))
            .then_with(|| a.label.to_ascii_lowercase().cmp(&b.label.to_ascii_lowercase()))
    });
    apps
}

/// Parses `pactl list sink-inputs` output into grouped `AudioAppSource` entries.
#[allow(dead_code)]
pub fn parse_pactl_sink_inputs(output: &str) -> Vec<AudioAppSource> {
    let mut raw: Vec<(String, u32, bool)> = Vec::new();
    let mut cur_idx: Option<u32> = None;
    let mut cur_playing = false;
    let mut cur_binary: Option<String> = None;
    let mut cur_name: Option<String> = None;

    let flush = |raw: &mut Vec<(String, u32, bool)>,
                 idx: &mut Option<u32>,
                 playing: &mut bool,
                 binary: &mut Option<String>,
                 name: &mut Option<String>| {
        if let Some(id) = idx.take() {
            if let Some(app_id) = binary.take().or_else(|| name.take()) {
                raw.push((app_id, id, *playing));
            }
        }
        *playing = false;
        *binary = None;
        *name = None;
    };

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Sink Input #") {
            flush(&mut raw, &mut cur_idx, &mut cur_playing, &mut cur_binary, &mut cur_name);
            cur_idx = rest.trim().parse::<u32>().ok();
        } else if let Some(val) = trimmed.strip_prefix("Corked:") {
            cur_playing = val.trim().eq_ignore_ascii_case("no");
        } else if let Some(val) = trimmed.strip_prefix("application.process.binary =") {
            let cleaned = val.trim().trim_matches('"');
            if !cleaned.is_empty() {
                cur_binary = Some(cleaned.to_string());
            }
        } else if let Some(val) = trimmed.strip_prefix("application.name =") {
            let cleaned = val.trim().trim_matches('"');
            if !cleaned.is_empty() {
                cur_name = Some(cleaned.to_string());
            }
        }
    }
    flush(&mut raw, &mut cur_idx, &mut cur_playing, &mut cur_binary, &mut cur_name);
    group_audio_apps(raw)
}

/// Lists selectable browsers/apps currently exposing audio processes or streams on this OS.
pub fn list_audio_apps() -> Vec<AudioAppSource> {
    #[cfg(target_os = "macos")]
    {
        return macos_tap::list_audio_apps_macos();
    }
    #[cfg(target_os = "linux")]
    {
        return list_audio_apps_linux();
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Formats selected canonical app IDs into a friendly comma-separated label.
#[allow(dead_code)]
fn friendly_app_names(apps: &[String]) -> String {
    apps.iter()
        .map(|id| app_display_info(id).0)
        .collect::<Vec<_>>()
        .join(", ")
}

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
    rms_bits: Arc<AtomicU32>,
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
            self.rms_bits.store(rms(&out).to_bits(), Ordering::Relaxed);
            self.pcm_16k.extend_from_slice(&out);
        }
    }
}

enum Backend {
    Cpal {
        _stream: cpal::Stream,
        #[cfg(target_os = "macos")]
        _tap_guard: Option<macos_tap::TapGuard>,
    },
    #[cfg(target_os = "linux")]
    Parec {
        children: Vec<std::process::Child>,
        readers: Vec<std::thread::JoinHandle<()>>,
    },
}

/// Active system-audio or per-app audio capture handle. Releases all OS resources on `Drop`.
pub struct SystemAudioCapture {
    backend: Option<Backend>,
    pcm_16k: Arc<Mutex<CaptureState>>,
    rms_bits: Arc<AtomicU32>,
    source: String,
    #[cfg(target_os = "linux")]
    parec_buf: Arc<Mutex<Vec<f32>>>,
}

impl SystemAudioCapture {
    /// Starts capturing all device / system audio on the current OS.
    pub fn start() -> Result<Self> {
        Self::start_for_apps(&[])
    }

    /// Starts capturing all device audio (when `apps` is empty) or only the specified
    /// canonical browser/app IDs (macOS 14.2+ CoreAudio Process Tap or Linux `parec`).
    pub fn start_for_apps(apps: &[String]) -> Result<Self> {
        #[cfg(target_os = "macos")]
        {
            return start_macos_for_apps(apps);
        }
        #[cfg(target_os = "windows")]
        {
            return start_windows_for_apps(apps);
        }
        #[cfg(target_os = "linux")]
        {
            return start_linux_for_apps(apps);
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = apps;
            bail!("System audio capture is not supported on this OS")
        }
    }

    pub fn source_name(&self) -> &str {
        &self.source
    }

    /// Lock-free RMS bit handle (`f32::to_bits`) for UI meters in Device-only mode.
    pub fn rms_bits(&self) -> Arc<AtomicU32> {
        self.rms_bits.clone()
    }

    /// Drains newly captured 16 kHz mono f32 samples.
    pub fn drain_16k(&self) -> Vec<f32> {
        #[cfg(target_os = "linux")]
        if matches!(self.backend, Some(Backend::Parec { .. })) {
            let mut g = self.parec_buf.lock().unwrap();
            return std::mem::take(&mut *g);
        }
        let mut g = self.pcm_16k.lock().unwrap();
        std::mem::take(&mut g.pcm_16k)
    }

    /// Stops capture and returns any remaining 16 kHz mono samples.
    pub fn finish(mut self) -> Vec<f32> {
        self.shutdown_backend();
        self.drain_16k()
    }

    fn shutdown_backend(&mut self) {
        if let Some(backend) = self.backend.take() {
            match backend {
                Backend::Cpal {
                    _stream,
                    #[cfg(target_os = "macos")]
                    _tap_guard,
                } => {
                    drop(_stream);
                    #[cfg(target_os = "macos")]
                    drop(_tap_guard);
                }
                #[cfg(target_os = "linux")]
                Backend::Parec { children, readers } => {
                    for mut child in children {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    for h in readers {
                        let _ = h.join();
                    }
                }
            }
        }
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        self.shutdown_backend();
    }
}

fn build_stream_for_config(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    state: &Arc<Mutex<CaptureState>>,
) -> Result<cpal::Stream> {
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
    Ok(stream)
}

fn candidate_input_configs(
    device: &cpal::Device,
    primary: cpal::SupportedStreamConfig,
) -> Vec<cpal::SupportedStreamConfig> {
    let mut out = vec![primary];
    let preferred = [16_000u32, 48_000, 44_100, 24_000];
    if let Ok(ranges) = device.supported_input_configs() {
        for r in ranges {
            let mut add = |sr: u32| {
                let cfg = r.with_sample_rate(sr);
                if !out.iter().any(|c| {
                    c.sample_rate() == cfg.sample_rate()
                        && c.channels() == cfg.channels()
                        && c.sample_format() == cfg.sample_format()
                }) {
                    out.push(cfg);
                }
            };
            for sr in preferred {
                if sr >= r.min_sample_rate() && sr <= r.max_sample_rate() {
                    add(sr);
                }
            }
            add(r.max_sample_rate());
            add(r.min_sample_rate());
        }
    }
    out
}

fn open_cpal_input(
    device: &cpal::Device,
    source: String,
    #[cfg(target_os = "macos")] tap_guard: Option<macos_tap::TapGuard>,
) -> Result<SystemAudioCapture> {
    let primary = device
        .default_input_config()
        // A Windows output device has no input config; cpal opens its input stream as WASAPI loopback.
        .or_else(|_| device.default_output_config())
        .context("Failed to read system audio input config")?;
    let candidates = candidate_input_configs(device, primary);
    let mut last_err = None;
    for config in candidates {
        let rate = config.sample_rate();
        let channels = config.channels() as usize;
        let resampler = match StreamResampler::new(rate) {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        let rms_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let state = Arc::new(Mutex::new(CaptureState {
            resampler,
            pcm_16k: Vec::new(),
            channels,
            rms_bits: rms_bits.clone(),
        }));
        match build_stream_for_config(device, &config, &state) {
            Ok(stream) => {
                stream.play().context("Failed to start system audio stream")?;
                return Ok(SystemAudioCapture {
                    backend: Some(Backend::Cpal {
                        _stream: stream,
                        #[cfg(target_os = "macos")]
                        _tap_guard: tap_guard,
                    }),
                    pcm_16k: state,
                    rms_bits,
                    source,
                    #[cfg(target_os = "linux")]
                    parec_buf: Arc::new(Mutex::new(Vec::new())),
                });
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("No supported system audio input config")))
}

fn device_label(d: &cpal::Device) -> Option<String> {
    // The bare name: Display appends manufacturer and driver, which never matches a device name.
    d.description().ok().map(|desc| desc.name().to_string())
}

#[cfg(target_os = "macos")]
fn start_macos_for_apps(apps: &[String]) -> Result<SystemAudioCapture> {
    let host = cpal::default_host();
    let output_uid = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.id().to_string());

    let (target_oids, label): (Option<Vec<u32>>, String) = if apps.is_empty() {
        (None, "All Device Audio (CoreAudio Tap)".into())
    } else {
        let wanted: Vec<String> = apps.iter().map(|a| a.to_ascii_lowercase()).collect();
        let available = macos_tap::list_audio_apps_macos();
        let mut oids = Vec::new();
        for src in &available {
            if wanted.iter().any(|w| w == &src.id.to_ascii_lowercase()) {
                for &oid in &src.object_ids {
                    if !oids.contains(&oid) {
                        oids.push(oid);
                    }
                }
            }
        }
        let names = friendly_app_names(apps);
        if oids.is_empty() {
            bail!(
                "Selected browser/app ({names}) has no active audio stream yet — play audio in it first or choose All device audio."
            );
        }
        (Some(oids), format!("{names} (CoreAudio Tap)"))
    };

    // Prefer native macOS 14.2+ CoreAudio Process Tap (works on headphones, zero setup).
    // The tap's aggregate device needs a real output device as its clock, or it delivers no audio.
    if let Some(uid) = output_uid {
        match macos_tap::TapGuard::create(&uid, target_oids.as_deref()) {
            Ok(guard) => {
                // A new aggregate device takes a moment to show up in the device list.
                for _ in 0..20 {
                    let found = host.input_devices().ok().and_then(|mut devices| {
                        devices.find(|d| d.id().is_ok_and(|id| id.id() == guard.device_uid()))
                    });
                    if let Some(dev) = found {
                        match open_cpal_input(&dev, label.clone(), Some(guard)) {
                            Ok(cap) => return Ok(cap),
                            Err(e) => eprintln!("cadence: system audio tap: {e:#}"),
                        }
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            Err(e) => {
                if target_oids.is_some() {
                    bail!("Failed to tap selected app audio ({e:#}). Grant Screen & System Audio Recording in System Settings.");
                }
                eprintln!("cadence: system audio tap unavailable: {e:#}");
            }
        }
    }

    if target_oids.is_some() {
        bail!("Could not open CoreAudio tap for {}. Grant Screen & System Audio Recording in System Settings.", friendly_app_names(apps));
    }

    // Fallback for all-device audio: virtual loopback device (e.g. BlackHole 2ch, Loopback Audio).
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
        "Grant Screen & System Audio Recording in System Settings (or install BlackHole 2ch) to capture device audio."
    )
}

#[cfg(target_os = "windows")]
fn start_windows_for_apps(apps: &[String]) -> Result<SystemAudioCapture> {
    if !apps.is_empty() {
        bail!("Per-app audio capture is not yet supported on Windows — choose All device audio for WASAPI loopback.");
    }
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("No default Windows output device for WASAPI loopback")?;
    let name = device_label(&device).unwrap_or_else(|| "WASAPI Loopback".into());
    open_cpal_input(&device, format!("All Device Audio ({name})"))
}

#[cfg(target_os = "linux")]
fn list_audio_apps_linux() -> Vec<AudioAppSource> {
    let Ok(out) = std::process::Command::new("pactl")
        .args(["list", "sink-inputs"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_pactl_sink_inputs(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(target_os = "linux")]
fn start_linux_for_apps(apps: &[String]) -> Result<SystemAudioCapture> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    if apps.is_empty() {
        let host = cpal::default_host();
        if let Ok(devices) = host.input_devices() {
            for dev in devices {
                if let Some(name) = device_label(&dev) {
                    if is_loopback_device_name(&name) {
                        return open_cpal_input(&dev, format!("All Device Audio ({name})"));
                    }
                }
            }
        }
        bail!("No PipeWire/PulseAudio monitor source found for system audio capture");
    }

    let wanted: Vec<String> = apps.iter().map(|a| a.to_ascii_lowercase()).collect();
    let available = list_audio_apps_linux();
    let mut stream_ids = Vec::new();
    for src in &available {
        if wanted.iter().any(|w| w == &src.id.to_ascii_lowercase()) {
            stream_ids.extend_from_slice(&src.object_ids);
        }
    }
    let names = friendly_app_names(apps);
    if stream_ids.is_empty() {
        bail!(
            "Selected browser/app ({names}) has no active PipeWire/PulseAudio stream yet — play audio in it first or choose All device audio."
        );
    }

    let buf = Arc::new(Mutex::new(Vec::<f32>::new()));
    let rms_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
    let mut children = Vec::new();
    let mut readers = Vec::new();
    for idx in stream_ids {
        let mut child = Command::new("parec")
            .args([
                "--raw",
                "--format=float32le",
                "--rate=16000",
                "--channels=1",
                &format!("--monitor-stream={idx}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Install pulseaudio-utils (parec) to capture individual browser/app audio on Linux")?;
        if let Some(mut stdout) = child.stdout.take() {
            let buf_c = buf.clone();
            let rms_c = rms_bits.clone();
            readers.push(std::thread::spawn(move || {
                let mut raw = [0u8; 4096];
                let mut carry = Vec::<u8>::new();
                while let Ok(n) = stdout.read(&mut raw) {
                    if n == 0 {
                        break;
                    }
                    carry.extend_from_slice(&raw[..n]);
                    let full = (carry.len() / 4) * 4;
                    if full == 0 {
                        continue;
                    }
                    let samples: Vec<f32> = carry[..full]
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    carry.drain(..full);
                    rms_c.store(rms(&samples).to_bits(), Ordering::Relaxed);
                    buf_c.lock().unwrap().extend_from_slice(&samples);
                }
            }));
        }
        children.push(child);
    }

    let dummy_state = Arc::new(Mutex::new(CaptureState {
        resampler: StreamResampler::new(16_000)?,
        pcm_16k: Vec::new(),
        channels: 1,
        rms_bits: rms_bits.clone(),
    }));
    Ok(SystemAudioCapture {
        backend: Some(Backend::Parec { children, readers }),
        pcm_16k: dummy_state,
        rms_bits,
        source: format!("{names} (PipeWire/PulseAudio)"),
        parec_buf: buf,
    })
}

#[cfg(target_os = "macos")]
mod macos_tap {
    use super::{group_audio_apps, AudioAppSource};
    use anyhow::{bail, Result};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, rc::Retained};
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TAP_SEQ: AtomicU64 = AtomicU64::new(1);

    type OSStatus = i32;
    type AudioObjectID = u32;

    const K_AUDIO_OBJECT_SYSTEM_OBJECT: AudioObjectID = 1;
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = 0x676c6f62; // 'glob'
    const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;
    const K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST: u32 = 0x70727323; // 'prs#'
    const K_AUDIO_PROCESS_PROPERTY_BUNDLE_ID: u32 = 0x70626964; // 'pbid'
    const K_AUDIO_PROCESS_PROPERTY_IS_RUNNING_OUTPUT: u32 = 0x7069726f; // 'piro'

    #[repr(C)]
    struct AudioObjectPropertyAddress {
        m_selector: u32,
        m_scope: u32,
        m_element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyDataSize(
            in_object_id: AudioObjectID,
            in_address: *const AudioObjectPropertyAddress,
            in_qualifier_data_size: u32,
            in_qualifier_data: *const c_void,
            out_data_size: *mut u32,
        ) -> OSStatus;
        fn AudioObjectGetPropertyData(
            in_object_id: AudioObjectID,
            in_address: *const AudioObjectPropertyAddress,
            in_qualifier_data_size: u32,
            in_qualifier_data: *const c_void,
            io_data_size: *mut u32,
            out_data: *mut c_void,
        ) -> OSStatus;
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

    fn process_object_ids() -> Vec<AudioObjectID> {
        let addr = AudioObjectPropertyAddress {
            m_selector: K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST,
            m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut size: u32 = 0;
        let st = unsafe {
            AudioObjectGetPropertyDataSize(
                K_AUDIO_OBJECT_SYSTEM_OBJECT,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
            )
        };
        if st != 0 || size == 0 {
            return Vec::new();
        }
        let count = (size as usize) / std::mem::size_of::<AudioObjectID>();
        let mut objs = vec![0 as AudioObjectID; count];
        let st2 = unsafe {
            AudioObjectGetPropertyData(
                K_AUDIO_OBJECT_SYSTEM_OBJECT,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                objs.as_mut_ptr().cast(),
            )
        };
        if st2 != 0 {
            return Vec::new();
        }
        objs.truncate((size as usize) / std::mem::size_of::<AudioObjectID>());
        objs
    }

    fn process_bundle_id(oid: AudioObjectID) -> Option<String> {
        let addr = AudioObjectPropertyAddress {
            m_selector: K_AUDIO_PROCESS_PROPERTY_BUNDLE_ID,
            m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut cf_ptr: *mut NSString = std::ptr::null_mut();
        let mut size = std::mem::size_of::<*mut NSString>() as u32;
        let st = unsafe {
            AudioObjectGetPropertyData(
                oid,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                (&mut cf_ptr as *mut *mut NSString).cast(),
            )
        };
        if st != 0 || cf_ptr.is_null() {
            return None;
        }
        // CoreAudio GetPropertyData returns a +1 retained CFStringRef (toll-free bridged to NSString).
        let ns = unsafe { Retained::from_raw(cf_ptr) }?;
        let s = ns.to_string();
        (!s.is_empty()).then_some(s)
    }

    fn process_is_running_output(oid: AudioObjectID) -> bool {
        let addr = AudioObjectPropertyAddress {
            m_selector: K_AUDIO_PROCESS_PROPERTY_IS_RUNNING_OUTPUT,
            m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut running: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let st = unsafe {
            AudioObjectGetPropertyData(
                oid,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                (&mut running as *mut u32).cast(),
            )
        };
        st == 0 && running != 0
    }

    pub(super) fn list_audio_apps_macos() -> Vec<AudioAppSource> {
        let raw: Vec<(String, u32, bool)> = process_object_ids()
            .into_iter()
            .filter_map(|oid| {
                let bid = process_bundle_id(oid)?;
                Some((bid, oid, process_is_running_output(oid)))
            })
            .collect();
        group_audio_apps(raw)
    }

    fn cadence_self_object_ids() -> Vec<AudioObjectID> {
        process_object_ids()
            .into_iter()
            .filter(|&oid| {
                process_bundle_id(oid)
                    .is_some_and(|b| b.eq_ignore_ascii_case("dev.cadence.desktop"))
            })
            .collect()
    }

    fn ns_number_array(ids: &[AudioObjectID]) -> Retained<NSArray<NSNumber>> {
        let nums: Vec<Retained<NSNumber>> = ids.iter().map(|&id| NSNumber::new_u32(id)).collect();
        let refs: Vec<&NSNumber> = nums.iter().map(|n| &**n).collect();
        NSArray::from_slice(&refs)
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

        pub(super) fn create(
            output_uid: &str,
            target_object_ids: Option<&[AudioObjectID]>,
        ) -> Result<Self> {
            let Some(cls) = AnyClass::get(c"CATapDescription") else {
                bail!("CATapDescription unavailable (requires macOS 14.2+)");
            };
            let seq = TAP_SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!("Cadence System Audio Tap {}-{seq}", std::process::id());
            let uid = format!("dev.cadence.tap.{}.{seq}", std::process::id());

            unsafe {
                let alloc: *mut AnyObject = msg_send![cls, alloc];
                let desc: *mut AnyObject = match target_object_ids {
                    Some(oids) => {
                        let procs = ns_number_array(oids);
                        msg_send![alloc, initStereoMixdownOfProcesses: &*procs]
                    }
                    None => {
                        let excluded = ns_number_array(&cadence_self_object_ids());
                        msg_send![alloc, initStereoGlobalTapButExcludeProcesses: &*excluded]
                    }
                };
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
        assert!(should_suppress_mic_bleed(0.015, 0.05));
        assert!(!should_suppress_mic_bleed(0.06, 0.04));
        assert!(!should_suppress_mic_bleed(0.002, 0.001));
    }

    #[test]
    fn rms_computes_exact_level() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn notetaker_audio_mode_helpers() {
        assert!(NotetakerAudioMode::MicOnly.uses_mic());
        assert!(!NotetakerAudioMode::MicOnly.uses_system());
        assert!(NotetakerAudioMode::MicAndSystem.uses_mic());
        assert!(NotetakerAudioMode::MicAndSystem.uses_system());
        assert!(!NotetakerAudioMode::SystemOnly.uses_mic());
        assert!(NotetakerAudioMode::SystemOnly.uses_system());
        assert_eq!(NotetakerAudioMode::SystemOnly.label(), "Device only");
    }

    #[test]
    fn canonical_app_id_normalizes_browser_helpers_webkit_and_filters_daemons() {
        assert_eq!(
            canonical_app_id("com.google.Chrome.helper").as_deref(),
            Some("com.google.Chrome")
        );
        assert_eq!(
            canonical_app_id("com.google.Chrome.helper.Renderer").as_deref(),
            Some("com.google.Chrome")
        );
        assert_eq!(
            canonical_app_id("company.thebrowser.Browser.helper").as_deref(),
            Some("company.thebrowser.Browser")
        );
        assert_eq!(
            canonical_app_id("com.apple.WebKit.GPU").as_deref(),
            Some("com.apple.Safari")
        );
        assert_eq!(
            canonical_app_id("com.apple.WebKit.WebContent").as_deref(),
            Some("com.apple.Safari")
        );
        assert_eq!(canonical_app_id("dev.cadence.desktop"), None);
        assert_eq!(canonical_app_id("com.apple.audiomxd"), None);
        assert_eq!(canonical_app_id("com.apple.controlcenter"), None);
        assert_eq!(canonical_app_id("systemsoundserverd"), None);
        assert_eq!(canonical_app_id("  "), None);
    }

    #[test]
    fn group_audio_apps_sorts_browsers_and_playing_first_and_merges_object_ids() {
        let grouped = group_audio_apps(vec![
            ("com.spotify.client".into(), 10, true),
            ("com.google.Chrome".into(), 145, false),
            ("com.google.Chrome.helper".into(), 146, true),
            ("com.google.Chrome.helper".into(), 146, true),
            ("com.google.Chrome.helper".into(), 147, false),
            ("org.mozilla.firefox".into(), 200, false),
            ("com.apple.audiomxd".into(), 999, false),
        ]);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0].label, "Google Chrome");
        assert!(grouped[0].is_browser && grouped[0].is_playing);
        assert_eq!(grouped[0].object_ids, vec![145, 146, 147]);
        assert_eq!(grouped[1].label, "Firefox");
        assert!(grouped[1].is_browser && !grouped[1].is_playing);
        assert_eq!(grouped[2].label, "Spotify");
        assert!(!grouped[2].is_browser && grouped[2].is_playing);
    }

    #[test]
    fn parse_pactl_sink_inputs_extracts_browsers_and_playing_state() {
        let sample = r#"
Sink Input #42
    Corked: no
    Properties:
        application.name = "Google Chrome"
        application.process.binary = "chrome"

Sink Input #57
    Corked: yes
    Properties:
        application.name = "Firefox"
        application.process.binary = "firefox"
"#;
        let apps = parse_pactl_sink_inputs(sample);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].label, "Google Chrome");
        assert!(apps[0].is_playing && apps[0].is_browser);
        assert_eq!(apps[0].object_ids, vec![42]);
        assert_eq!(apps[1].label, "Firefox");
        assert!(!apps[1].is_playing && apps[1].is_browser);
        assert_eq!(apps[1].object_ids, vec![57]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_list_audio_apps_smoke() {
        let apps = list_audio_apps();
        // Should not panic and never include Cadence itself or OS daemons.
        assert!(!apps.iter().any(|a| a.id.eq_ignore_ascii_case("dev.cadence.desktop")));
        eprintln!("Detected macOS audio apps ({}): {:?}", apps.len(), apps);
    }

    #[test]
    fn start_for_apps_missing_app_returns_actionable_error() {
        let err = SystemAudioCapture::start_for_apps(&["com.cadence.NonExistentBrowser".into()])
            .err()
            .expect("missing app must fail rather than falling back to all device audio");
        let msg = format!("{err:#}");
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            assert!(
                msg.contains("has no active audio stream yet")
                    || msg.contains("has no active PipeWire/PulseAudio stream yet"),
                "unexpected error: {msg}"
            );
        } else {
            assert!(msg.contains("not yet supported on Windows"), "unexpected error: {msg}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "exercises real macOS CoreAudio Process Tap (requires Screen & System Audio Recording TCC)"]
    fn macos_live_tap_creation_smoke() {
        // 1. All device audio tap.
        match SystemAudioCapture::start_for_apps(&[]) {
            Ok(cap) => {
                eprintln!("Global tap opened: {}", cap.source_name());
                let _bits = cap.rms_bits();
                std::thread::sleep(std::time::Duration::from_millis(250));
                let samples = cap.finish();
                eprintln!("Global tap drained {} samples (16 kHz mono)", samples.len());
            }
            Err(e) => {
                eprintln!("Global tap unavailable (TCC or audio device): {e:#}");
            }
        }
        // 2. Per-browser tap if a browser is currently registered with CoreAudio.
        if let Some(browser) = list_audio_apps().into_iter().find(|a| a.is_browser) {
            match SystemAudioCapture::start_for_apps(std::slice::from_ref(&browser.id)) {
                Ok(cap) => {
                    eprintln!("Per-browser tap opened: {} ({})", cap.source_name(), browser.id);
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let samples = cap.finish();
                    eprintln!("Per-browser tap drained {} samples (16 kHz mono)", samples.len());
                }
                Err(e) => {
                    eprintln!("Per-browser tap failed for {}: {e:#}", browser.id);
                }
            }
        } else {
            eprintln!("No browser currently exposing a CoreAudio process object");
        }
    }
}
