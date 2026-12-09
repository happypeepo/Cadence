//! Diagnostic: per-stage time of transcription, back to back vs after an idle gap.
//! cargo run --release -p cadence-nano --example idle -- <model dir> <dir of .f32 clips> <idle seconds>
use std::time::{Duration, Instant};

use cadence_nano::model::Nano;
use mlx_rs::transforms::eval;

extern "C" {
    fn clock_gettime_nsec_np(clock: u32) -> u64;
    fn pthread_set_qos_class_self_np(qos: u32, rel: i32) -> i32;
}

fn main() -> anyhow::Result<()> {
    if std::env::var("QOS").is_ok() {
        assert_eq!(unsafe { pthread_set_qos_class_self_np(0x21, 0) }, 0); // QOS_CLASS_USER_INTERACTIVE
    }
    let a: Vec<String> = std::env::args().collect();
    let nano = Nano::load(&a[1])?;
    let idle: f64 = a[3].parse()?;
    let mut clips: Vec<_> = std::fs::read_dir(&a[2])?.map(|e| e.unwrap().path()).collect();
    clips.sort();
    let clips: Vec<Vec<f32>> = clips.iter().map(|p| std::fs::read(p).unwrap().chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()).collect();
    let prompt = nano.prompt(Some("en"), "clean")?;
    nano.transcribe(&clips[0], Some("en"), "clean")?; // warm-up
    for round in 0..2 {
        for (i, audio) in clips.iter().enumerate() {
            let gap = if (i + round) % 2 == 0 { 0.0 } else { idle };
            let mode = std::env::var("MODE").unwrap_or_default();
            let pre = if mode == "prefeat" { Some(nano.frontend.mel(audio)?) } else { None };
            if let Some((m, _)) = &pre { m.eval()?; }
            // The gap stands for the user speaking. MODE=partial transcribes the audio so far every PARTIAL_S
            // seconds (live text); MODE=keepalive runs a tiny GPU op every 100 ms; otherwise the GPU idles.
            let start = Instant::now();
            let every: f64 = std::env::var("PARTIAL_S").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
            let mut partials = 0;
            while start.elapsed().as_secs_f64() < gap {
                let el = start.elapsed().as_secs_f64();
                if mode == "partial" && el >= every * (partials + 1) as f64 {
                    let n = ((audio.len() as f64 * el / gap) as usize).max(1600);
                    nano.transcribe(&audio[..n], Some("en"), "clean")?;
                    partials += 1;
                } else if mode == "keepalive" {
                    let w = mlx_rs::ops::ones::<f32>(&[256, 256])?.as_dtype(nano.dtype)?;
                    w.matmul(&w)?.eval()?;
                    std::thread::sleep(Duration::from_millis(100));
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            if mode == "warm" {
                // ~20 ms of GPU work just before the request, as if started at push-to-talk press
                let w = mlx_rs::ops::ones::<f32>(&[1024, 1024])?.as_dtype(nano.dtype)?;
                let mut x = w.clone();
                for _ in 0..12 { x = x.matmul(&w)?; x.eval()?; }
            }
            let t0 = Instant::now();
            let (f, valid) = match pre { Some(p) => p, None => nano.frontend.mel(audio)? };
            let f = f.expand_dims(0)?.as_dtype(nano.dtype)?;
            let t1 = Instant::now();
            let c1 = unsafe { clock_gettime_nsec_np(16) }; // CLOCK_THREAD_CPUTIME_ID
            let (enc, valid) = nano.encoder.forward(&f, valid)?;
            let mem = nano.decoder.memory(&enc)?;
            eval([&mem])?;
            let t2 = Instant::now();
            let cpu = (unsafe { clock_gettime_nsec_np(16) } - c1) as f64 / 1e6;
            let toks = nano.decode(&mem, valid, &prompt, 200)?;
            let t3 = Instant::now();
            let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
            println!("idle {gap:>4}s clip {i}: frontend {:6.1}  encoder {:6.1} (cpu {:5.1})  decode {:6.1} ({} tok, {:.2}/tok)  total {:6.1}",
                ms(t0, t1), ms(t1, t2), cpu, ms(t2, t3), toks.len(), ms(t2, t3) / (toks.len() + 1) as f64, ms(t0, t3));
        }
    }
    Ok(())
}
