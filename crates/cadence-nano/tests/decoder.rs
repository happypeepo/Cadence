//! Milestone 5: greedy decoding gives Python's exact tokens and text.
//! Needs models/nano-q4 and fixtures/nano-q4 (uv run python -m bench.nano_fixtures); skips otherwise.

use std::path::PathBuf;

use cadence_nano::{decoder::Decoder, model::Nano, Checkpoint};
use mlx_rs::{Array, Dtype};

fn setup() -> Option<(Nano, PathBuf, serde_json::Map<String, serde_json::Value>)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join("fixtures/nano-q4");
    let clips = std::fs::read(dir.join("clips.json")).ok().filter(|_| root.join("models/nano-q4").exists())?;
    Some((Nano::load(root.join("models/nano-q4")).unwrap(), dir, serde_json::from_slice(&clips).unwrap()))
}

fn want_tokens(t: &std::collections::HashMap<String, Array>) -> Vec<u32> {
    t["tokens"].as_slice::<i32>().iter().map(|&x| x as u32).collect()
}

/// The decoder alone, teacher-forced on Python's tokens from Python's exact decoder memory. Exact
/// free-running token identity is too strict here: logits match Python within one or two bf16 steps
/// (measured max 0.25 at magnitude ~30), and en-1 has a step where the top two are 0.125 apart in Python
/// and tied in Rust. So each step must pick Python's token, or have it within TIE of Rust's top logit.
#[test]
fn decoder_matches_python_from_python_memory() {
    const TIE: f32 = 0.25;
    let Some((nano, dir, clips)) = setup() else { return eprintln!("skipping: fixtures or model missing") };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dec = Decoder::new(&Checkpoint::load(root.join("models/nano-q4")).unwrap()).unwrap();
    for (name, c) in &clips {
        let t = Array::load_safetensors(dir.join(format!("{name}.safetensors"))).unwrap();
        let prompt = nano.prompt(c["language"].as_str(), "verbatim").unwrap();
        let want_prompt: Vec<i32> = c["prompt"].as_array().unwrap().iter().map(|x| x.as_i64().unwrap() as i32).collect();
        assert_eq!(prompt, want_prompt, "{name} prompt");
        let memory = t["memory"].as_dtype(Dtype::Bfloat16).unwrap(); // exact: stored values are bf16
        let valid = t["valid"].as_dtype(Dtype::Int32).unwrap().sum(None).unwrap().item_exact::<i32>() as usize;
        let tt = memory.shape()[1];
        let mask = Array::from_slice(&(0..tt as usize).map(|i| i < valid).collect::<Vec<_>>(), &[1, 1, 1, tt]);
        let mut want: Vec<i32> = t["tokens"].as_slice::<i32>().to_vec();
        want.push(3); // EOS
        let (mut cache, mut ids, mut ties) = (dec.cache(), Array::from_slice(&prompt, &[1, prompt.len() as i32]), 0);
        for (step, &w) in want.iter().enumerate() {
            let logits = dec.step(&ids, &memory, &mask, &mut cache).unwrap().as_dtype(Dtype::Float32).unwrap();
            logits.eval().unwrap();
            let l = logits.as_slice::<f32>();
            let top = l.iter().copied().fold(f32::MIN, f32::max);
            if l[w as usize] < top {
                assert!(top - l[w as usize] <= TIE, "{name} step {step}: Python's token {w} is {} below Rust's top", top - l[w as usize]);
                ties += 1;
            }
            ids = Array::from_slice(&[w], &[1, 1]);
        }
        eprintln!("{name}: {} steps, {ties} within-tie disagreements", want.len());
    }
}

/// Audio in, text out, all in Rust.
#[test]
fn transcribe_matches_python_end_to_end() {
    let Some((nano, dir, clips)) = setup() else { return eprintln!("skipping: fixtures or model missing") };
    let mut differ = vec![];
    for (name, c) in &clips {
        let t = Array::load_safetensors(dir.join(format!("{name}.safetensors"))).unwrap();
        let start = std::time::Instant::now();
        let out = nano.transcribe(t["waveform"].as_slice::<f32>(), c["language"].as_str(), "verbatim").unwrap();
        let same = out.tokens == want_tokens(&t);
        eprintln!("{name}: {} in {:.0} ms: {}", if same { "identical" } else { "DIFFERS" }, start.elapsed().as_secs_f64() * 1e3, out.text);
        if !same || out.text != c["text"].as_str().unwrap() {
            differ.push(name.clone());
        }
    }
    assert!(differ.is_empty(), "transcripts differ from Python: {differ:?}");
}
