//! End-to-end check of capture + transcription without the hotkey: records the default mic while macOS `say`
//! speaks through the speakers, then transcribes with the Rust host.
//! MIC=<input name> OUT=<say -a output name> cargo run -p cadence-desktop --example mic -- "text to say"
//! With MIC="BlackHole 2ch" OUT="BlackHole 2ch" the audio loops back digitally (silent, exact).
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cadence_desktop_lib::{capture, engine};

fn main() -> anyhow::Result<()> {
    let text = std::env::args().nth(1).unwrap_or_else(|| "Testing the Cadence microphone path, one two three.".into());
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let entry = engine::manifest(&root.join("models.toml"))?.into_iter().find(|e| e.id == "nano-q4").unwrap();
    let mut host = engine::EngineHost::start(&entry, &root, &root.join("target/release/cadence-engine-host"), Duration::from_secs(60))?;

    let rec = capture::start(std::env::var("MIC").ok().as_deref())?;
    println!("recording from {}", rec.device);
    std::thread::sleep(Duration::from_millis(300));
    std::process::Command::new("say").args(std::env::var("OUT").map(|o| vec!["-a".to_string(), o]).unwrap_or_default()).arg(&text).status()?;
    std::thread::sleep(Duration::from_millis(300));
    let stopped = Instant::now();
    let audio = rec.finish()?;
    let rms = (audio.iter().map(|x| x * x).sum::<f32>() / audio.len().max(1) as f32).sqrt();
    let resample_ms = stopped.elapsed().as_secs_f64() * 1e3;
    let t = host.transcribe(&audio, Some("en"))?;
    println!("audio {:.2} s, rms {rms:.4}, resample {resample_ms:.1} ms, stop-to-text {:.0} ms, engine {:.0} ms",
        audio.len() as f64 / 16_000.0, stopped.elapsed().as_secs_f64() * 1e3, t["latency_s"].as_f64().unwrap_or(0.0) * 1e3);
    println!("said:  {text}\nheard: {}", t["text"].as_str().unwrap_or(""));
    Ok(())
}
