//! Releases the hotkey before the last word ends and compares transcripts with and without the quiet tail.
//! Audio loops back through BlackHole (macOS `say -a "BlackHole 2ch"`), so nothing is audible.
//! cargo run -p cadence-desktop --example tail
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use cadence_desktop_lib::{capture, engine};

const DEV: &str = "BlackHole 2ch";
const TEXT: &str = "This is the first test of Cadence";

fn main() -> anyhow::Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let entry = engine::manifest(&root.join("models.toml"))?.into_iter().find(|e| e.id == "nano-q4").unwrap();
    let mut host = engine::EngineHost::start(&entry, &root, &root.join("target/release/cadence-engine-host"), Duration::from_secs(60))?;
    Command::new("say").args(["-a", DEV, TEXT]).status()?; // warm up: the first run starts slowly
    let t = Instant::now();
    Command::new("say").args(["-a", DEV, TEXT]).status()?;
    let spoken = t.elapsed();
    let cut = Duration::from_millis(std::env::var("CUT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(250));
    println!("said {TEXT:?} ({} ms); releasing {} ms before it ends", spoken.as_millis(), cut.as_millis());
    for wait in [false, true] {
        let rec = capture::start(Some(DEV))?;
        std::thread::sleep(Duration::from_millis(200));
        let mut say = Command::new("say").args(["-a", DEV, TEXT]).spawn()?;
        std::thread::sleep(spoken - cut);
        let tail = if wait { rec.wait_for_quiet(Duration::from_millis(400)) } else { Duration::ZERO };
        let audio = rec.finish()?;
        say.wait()?;
        let text = host.transcribe(&audio, Some("en"))?["text"].as_str().unwrap_or("").to_string();
        println!("tail {:>3} ms: {text}", tail.as_millis());
    }
    Ok(())
}
