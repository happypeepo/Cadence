//! Milestone 3: Rust log-mel features match mlx-audio's frontend on the fixture clips.
//! Needs fixtures/nano-q4 (uv run python -m bench.nano_fixtures); skips otherwise.

use std::path::PathBuf;

use cadence_nano::frontend::{Frontend, N_MELS};
use mlx_rs::Array;

// Python computes in float32 on the GPU (different FFT and summation order); outputs are normalized
// log-mels of magnitude ~1-10, so 1e-3 absolute is far below what bf16 (the encoder's input dtype) can resolve.
const TOL: f32 = 1e-3;

#[test]
fn features_match_python() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/nano-q4");
    let clips: serde_json::Map<String, serde_json::Value> = match std::fs::read(dir.join("clips.json")) {
        Ok(b) => serde_json::from_slice(&b).unwrap(),
        Err(_) => return eprintln!("skipping: run bench.nano_fixtures first"),
    };
    let fe = Frontend::new();
    for name in clips.keys() {
        let t = Array::load_safetensors(dir.join(format!("{name}.safetensors"))).unwrap();
        let wave = &t["waveform"];
        let (want, len) = (&t["features_f32"], &t["lengths"]);
        wave.eval().unwrap();
        want.eval().unwrap();
        len.eval().unwrap();
        let (got, frames, valid) = fe.features(wave.as_slice::<f32>()).unwrap();
        assert_eq!(want.shape(), &[1, frames as i32, N_MELS as i32], "{name} shape");
        assert_eq!(len.as_slice::<i32>()[0] as usize, valid, "{name} length");
        let max = got.iter().zip(want.as_slice::<f32>()).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        let w = want.as_slice::<f32>();
        let (i, _) = got.iter().zip(w).map(|(a, b)| (a - b).abs()).enumerate().fold((0, 0f32), |m, (i, d)| if d > m.1 { (i, d) } else { m });
        let bf = |x: f32| f32::from_bits(x.to_bits() & 0xffff_0000);
        let bf_diff = got.iter().zip(w).filter(|(a, b)| bf(**a) != bf(**b)).count();
        eprintln!("{name}: frames={frames} max_abs_diff={max:.2e} at frame {} mel {} (want {:.4}); bf16-truncation differs on {}/{} values",
                  i / N_MELS, i % N_MELS, w[i], bf_diff, got.len());
        assert!(max <= TOL, "{name}: max abs diff {max} > {TOL}");
    }
}
