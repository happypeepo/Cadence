//! Evaluates `EndpointPipeline` (Silero VAD v6.3 + Smart Turn v3.2) on `data/dictation/synth/*.wav`.
//! cargo run -p cadence-desktop --example endpoint_bench

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, ensure, Context, Result};
use cadence_desktop_lib::vad::{
    EndpointPipeline, EndpointProfile, TurnConfig, TurnEvent, FRAME_SAMPLES, SAMPLE_RATE,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct ClipMeta {
    id: String,
    command: bool,
    eos_s: f64,
}

#[derive(Debug, Serialize)]
struct PauseStats {
    pause_ms: u32,
    clips: usize,
    cutoffs: usize,
    cutoff_rate_pct: f64,
}

#[derive(Debug, Serialize)]
struct LatencyStats {
    clips: usize,
    detected: usize,
    missed: usize,
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    min_ms: f64,
    max_ms: f64,
}

#[derive(Debug, Serialize)]
struct BenchReport {
    profile: String,
    total_clips: usize,
    dictation_clips: usize,
    command_clips: usize,
    mid_sentence_pauses: Vec<PauseStats>,
    end_of_utterance_all: LatencyStats,
    end_of_utterance_dictation: LatencyStats,
    end_of_utterance_command: LatencyStats,
    check_turn_calls: usize,
    elapsed_s: f64,
}

fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    ensure!(bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE", "not a RIFF/WAVE file");

    let mut pos = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into()?) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size).min(bytes.len());
        let body = &bytes[body_start..body_end];

        if id == b"fmt " && body.len() >= 16 {
            audio_format = Some(u16::from_le_bytes(body[0..2].try_into()?));
            channels = Some(u16::from_le_bytes(body[2..4].try_into()?));
            sample_rate = Some(u32::from_le_bytes(body[4..8].try_into()?));
            bits_per_sample = Some(u16::from_le_bytes(body[14..16].try_into()?));
        } else if id == b"data" {
            data_slice = Some(body);
        }

        pos = body_start + size + (size & 1);
    }

    let fmt = audio_format.context("missing fmt chunk")?;
    let ch = channels.context("missing channels")?;
    let sr = sample_rate.context("missing sample_rate")?;
    let bps = bits_per_sample.context("missing bits_per_sample")?;
    let data = data_slice.context("missing data chunk")?;

    ensure!(ch == 1, "expected mono WAV, got {ch} channels");
    ensure!(sr == SAMPLE_RATE as u32, "expected {SAMPLE_RATE} Hz WAV, got {sr} Hz");

    match (fmt, bps) {
        (3, 32) => Ok(data
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()),
        (1, 16) => Ok(data
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect()),
        _ => bail!("unsupported WAV format={fmt}, bits_per_sample={bps}"),
    }
}

fn load_clips(jsonl_path: &Path) -> Result<Vec<ClipMeta>> {
    let file = File::open(jsonl_path).with_context(|| format!("open {}", jsonl_path.display()))?;
    let mut clips = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        clips.push(serde_json::from_str(&line)?);
    }
    Ok(clips)
}

/// Finds a low-energy split index near the midpoint of `[0, eos_s]` to avoid slicing mid-vowel.
fn midpoint_split_sample(audio: &[f32], eos_s: f64) -> usize {
    let eos_samples = ((eos_s * SAMPLE_RATE as f64).round() as usize).min(audio.len());
    let win = 320usize; // 20 ms
    if eos_samples <= win * 2 {
        return eos_samples / 2;
    }
    let lo = (eos_samples * 35 / 100).min(eos_samples - win);
    let hi = (eos_samples * 65 / 100).min(eos_samples - win);
    let mut best_idx = eos_samples / 2;
    let mut best_energy = f64::INFINITY;
    for idx in (lo..=hi).step_by(160) {
        let energy: f64 = audio[idx..idx + win].iter().map(|&x| (x as f64) * (x as f64)).sum();
        if energy < best_energy {
            best_energy = energy;
            best_idx = idx + win / 2;
        }
    }
    best_idx
}

/// Generates deterministic low-amplitude noise (~-72 dBFS) for artificial mid-sentence pauses.
fn low_noise(len: usize) -> Vec<f32> {
    let mut state: u32 = 0x1234_5678;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let unit = ((state >> 9) as f32) / ((1u32 << 23) as f32) * 2.0 - 1.0;
            unit * 2.5e-4
        })
        .collect()
}

fn stream_audio(pipe: &mut EndpointPipeline, audio: &[f32]) -> Result<Vec<TurnEvent>> {
    pipe.reset();
    let mut events = Vec::new();
    let mut pos = 0usize;
    while pos < audio.len() {
        let end = (pos + FRAME_SAMPLES).min(audio.len());
        events.extend(pipe.push(&audio[pos..end], &audio[..end])?);
        pos = end;
    }
    Ok(events)
}

fn summarize_latencies(clips: usize, mut latencies_ms: Vec<f64>) -> LatencyStats {
    let detected = latencies_ms.len();
    let missed = clips.saturating_sub(detected);
    if latencies_ms.is_empty() {
        return LatencyStats {
            clips,
            detected,
            missed,
            mean_ms: 0.0,
            p50_ms: 0.0,
            p95_ms: 0.0,
            min_ms: 0.0,
            max_ms: 0.0,
        };
    }
    latencies_ms.sort_by(f64::total_cmp);
    let sum: f64 = latencies_ms.iter().sum();
    let pct = |p: f64| -> f64 {
        let pos = p * (latencies_ms.len() - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let frac = pos - lo as f64;
        latencies_ms[lo] + (latencies_ms[hi] - latencies_ms[lo]) * frac
    };
    LatencyStats {
        clips,
        detected,
        missed,
        mean_ms: sum / detected as f64,
        p50_ms: pct(0.50),
        p95_ms: pct(0.95),
        min_ms: latencies_ms[0],
        max_ms: latencies_ms[detected - 1],
    }
}

fn parse_profile_arg() -> Result<(EndpointProfile, &'static str)> {
    let mut args = std::env::args().skip(1);
    let mut profile = (EndpointProfile::Dictation, "dictation");
    while let Some(arg) = args.next() {
        let value = if arg == "--profile" {
            args.next().context("missing value for --profile (dictation|conversational)")?
        } else if let Some(v) = arg.strip_prefix("--profile=") {
            v.to_string()
        } else {
            bail!("unknown argument: {arg} (expected --profile dictation|conversational)");
        };
        profile = match value.to_ascii_lowercase().as_str() {
            "dictation" => (EndpointProfile::Dictation, "dictation"),
            "conversational" => (EndpointProfile::Conversational, "conversational"),
            other => bail!("invalid --profile '{other}' (expected dictation|conversational)"),
        };
    }
    Ok(profile)
}

fn main() -> Result<()> {
    let (profile, profile_name) = parse_profile_arg()?;
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let models_dir = repo_root.join("models/pipeline");
    let synth_dir = repo_root.join("data/dictation/synth");

    let clips = load_clips(&synth_dir.join("clips.jsonl"))?;
    let mut pipe = EndpointPipeline::load(
        models_dir.join("silero_vad.onnx"),
        models_dir.join("smart-turn-v3.2-cpu.onnx"),
        TurnConfig::for_profile(profile, false),
    )?;

    let mut audio_cache: Vec<(ClipMeta, Vec<f32>)> = Vec::with_capacity(clips.len());
    for clip in clips {
        let wav = read_wav_16k_mono(&synth_dir.join(format!("{}.wav", clip.id)))?;
        audio_cache.push((clip, wav));
    }

    let t0 = Instant::now();
    let mut check_turn_calls = 0usize;

    // Scenario A: Mid-sentence pauses (400 ms and 800 ms low noise near speech midpoint).
    let mut mid_sentence_pauses = Vec::new();
    for &pause_ms in &[400u32, 800u32] {
        let pause = low_noise((pause_ms as usize * SAMPLE_RATE) / 1000);
        let mut tested = 0usize;
        let mut cutoffs = 0usize;

        for (meta, wav) in &audio_cache {
            if meta.command {
                continue;
            }
            tested += 1;
            let split = midpoint_split_sample(wav, meta.eos_s);
            let mut stitched = Vec::with_capacity(wav.len() + pause.len());
            stitched.extend_from_slice(&wav[..split]);
            stitched.extend_from_slice(&pause);
            stitched.extend_from_slice(&wav[split..]);

            let events = stream_audio(&mut pipe, &stitched)?;
            let mut started = false;
            let mut ended_in_pause = false;
            let pause_end = split + pause.len() + FRAME_SAMPLES;
            for ev in events {
                match ev {
                    TurnEvent::SpeechStarted { offset_samples } if offset_samples < split => {
                        started = true;
                    }
                    TurnEvent::CheckTurn => check_turn_calls += 1,
                    TurnEvent::SpeechEnded { offset_samples }
                        if started && offset_samples >= split && offset_samples <= pause_end =>
                    {
                        ended_in_pause = true;
                    }
                    _ => {}
                }
            }
            if ended_in_pause {
                cutoffs += 1;
            }
        }

        let cutoff_rate_pct = if tested == 0 {
            0.0
        } else {
            100.0 * cutoffs as f64 / tested as f64
        };
        mid_sentence_pauses.push(PauseStats {
            pause_ms,
            clips: tested,
            cutoffs,
            cutoff_rate_pct,
        });
    }

    // Scenario B: End of utterance (clip + 2.5 s trailing silence) -> added latency past eos_s.
    let trailing_silence = vec![0.0f32; SAMPLE_RATE * 25 / 10];
    let mut all_latencies = Vec::new();
    let mut dict_latencies = Vec::new();
    let mut cmd_latencies = Vec::new();
    let mut dict_count = 0usize;
    let mut cmd_count = 0usize;

    for (meta, wav) in &audio_cache {
        if meta.command {
            cmd_count += 1;
        } else {
            dict_count += 1;
        }
        let mut padded = Vec::with_capacity(wav.len() + trailing_silence.len());
        padded.extend_from_slice(wav);
        padded.extend_from_slice(&trailing_silence);

        let events = stream_audio(&mut pipe, &padded)?;
        let mut last_end_samples: Option<usize> = None;
        for ev in events {
            match ev {
                TurnEvent::CheckTurn => check_turn_calls += 1,
                TurnEvent::SpeechEnded { offset_samples } => {
                    last_end_samples = Some(offset_samples);
                }
                TurnEvent::SpeechStarted { .. } => {}
            }
        }

        if let Some(end_samples) = last_end_samples {
            let added_ms = (end_samples as f64 / SAMPLE_RATE as f64 - meta.eos_s) * 1000.0;
            all_latencies.push(added_ms);
            if meta.command {
                cmd_latencies.push(added_ms);
            } else {
                dict_latencies.push(added_ms);
            }
        }
    }

    let report = BenchReport {
        profile: profile_name.to_string(),
        total_clips: audio_cache.len(),
        dictation_clips: dict_count,
        command_clips: cmd_count,
        mid_sentence_pauses,
        end_of_utterance_all: summarize_latencies(audio_cache.len(), all_latencies),
        end_of_utterance_dictation: summarize_latencies(dict_count, dict_latencies),
        end_of_utterance_command: summarize_latencies(cmd_count, cmd_latencies),
        check_turn_calls,
        elapsed_s: t0.elapsed().as_secs_f64(),
    };

    println!(
        "Endpoint benchmark (profile={}): {} clips ({} dictation, {} command) in {:.2}s",
        report.profile, report.total_clips, report.dictation_clips, report.command_clips, report.elapsed_s
    );
    let total_cutoffs: usize = report.mid_sentence_pauses.iter().map(|p| p.cutoffs).sum();
    let total_pause_trials: usize = report.mid_sentence_pauses.iter().map(|p| p.clips).sum();
    let overall_cutoff_pct = if total_pause_trials == 0 {
        0.0
    } else {
        100.0 * total_cutoffs as f64 / total_pause_trials as f64
    };
    println!(
        "  Cutoff rate summary: {}/{} false cutoffs ({:.1}%)",
        total_cutoffs, total_pause_trials, overall_cutoff_pct
    );
    for p in &report.mid_sentence_pauses {
        println!(
            "  Mid-sentence pause {:>3} ms: {}/{} false cutoffs ({:.1}% cutoff rate)",
            p.pause_ms, p.cutoffs, p.clips, p.cutoff_rate_pct
        );
    }
    println!(
        "  End-of-utterance latency (all):       detected {}/{}, mean {:.1} ms, p50 {:.1} ms, p95 {:.1} ms",
        report.end_of_utterance_all.detected,
        report.end_of_utterance_all.clips,
        report.end_of_utterance_all.mean_ms,
        report.end_of_utterance_all.p50_ms,
        report.end_of_utterance_all.p95_ms,
    );
    println!(
        "  End-of-utterance latency (dictation): detected {}/{}, mean {:.1} ms, p50 {:.1} ms, p95 {:.1} ms",
        report.end_of_utterance_dictation.detected,
        report.end_of_utterance_dictation.clips,
        report.end_of_utterance_dictation.mean_ms,
        report.end_of_utterance_dictation.p50_ms,
        report.end_of_utterance_dictation.p95_ms,
    );
    println!(
        "  End-of-utterance latency (command):   detected {}/{}, mean {:.1} ms, p50 {:.1} ms, p95 {:.1} ms",
        report.end_of_utterance_command.detected,
        report.end_of_utterance_command.clips,
        report.end_of_utterance_command.mean_ms,
        report.end_of_utterance_command.p50_ms,
        report.end_of_utterance_command.p95_ms,
    );
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
