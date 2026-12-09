//! Milestone 4: the Rust encoder matches mlx-audio's on the fixture clips, given Python's exact input.
//! Needs models/nano-q4 and fixtures/nano-q4 (uv run python -m bench.nano_fixtures); skips otherwise.

use std::path::PathBuf;

use cadence_nano::{encoder::Encoder, Checkpoint};
use mlx_rs::{Array, Dtype};

// 24 bf16 layers amplify rounding, so max-abs is the wrong criterion: Python's own encoder, given input
// nudged by one bf16 step in 1% of values, differs from itself by up to 0.28 max and 6e-3 mean (measured
// 2026-12-09 on these clips). Rust measured 9e-4..5.4e-3 mean, and Python's decoder fed the Rust output
// produced identical tokens on all 5 clips. Token identity is enforced by the decoder milestone.
const MEAN_TOL: f32 = 1e-2;

#[test]
fn encoder_matches_python() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join("fixtures/nano-q4");
    let clips: serde_json::Map<String, serde_json::Value> = match std::fs::read(dir.join("clips.json")) {
        Ok(b) if root.join("models/nano-q4").exists() => serde_json::from_slice(&b).unwrap(),
        _ => return eprintln!("skipping: run bench/step1.sh and bench.nano_fixtures first"),
    };
    let ck = Checkpoint::load(root.join("models/nano-q4")).unwrap();
    let enc = Encoder::new(&ck).unwrap();
    let mut failures = vec![];
    for name in clips.keys() {
        let t = Array::load_safetensors(dir.join(format!("{name}.safetensors"))).unwrap();
        let features = t["features"].as_dtype(Dtype::Bfloat16).unwrap(); // exact: stored values are bf16
        let len = t["lengths"].as_slice::<i32>()[0] as usize;
        let (got, valid) = enc.forward(&features, len).unwrap();
        if let Ok(out) = std::env::var("ENCODED_OUT") {
            // Debug aid: lets a Python script decode the Rust encoder output (see the milestone 4 commit).
            Array::save_safetensors([("encoded", &got)], None, format!("{out}/{name}.safetensors")).unwrap();
        }
        let got = got.as_dtype(Dtype::Float32).unwrap();
        got.eval().unwrap();
        let want = &t["encoded"];
        want.eval().unwrap();
        assert_eq!(got.shape(), want.shape(), "{name} shape");
        let want_valid = t["valid"].as_dtype(Dtype::Int32).unwrap().sum(None).unwrap().item_exact::<i32>() as usize;
        assert_eq!(valid, want_valid, "{name} valid length");
        let (g, w) = (got.as_slice::<f32>(), want.as_slice::<f32>());
        let n = valid * got.shape()[2] as usize; // padding frames are masked downstream
        let mean = g[..n].iter().zip(&w[..n]).map(|(a, b)| (a - b).abs()).sum::<f32>() / n as f32;
        let max = g[..n].iter().zip(&w[..n]).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        eprintln!("{name}: T={} mean_abs_diff={mean:.2e} max_abs_diff={max:.3e}", got.shape()[1]);
        if mean > MEAN_TOL {
            failures.push(format!("{name}: mean abs diff {mean:.2e} > {MEAN_TOL}"));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}
