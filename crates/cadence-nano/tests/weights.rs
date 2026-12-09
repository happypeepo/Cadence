//! Milestone 2: the Rust loader sees exactly the tensors mlx-audio loads (names, shapes, dtypes).
//! Needs models/nano-q4 and fixtures/nano-q4 (uv run python -m bench.nano_fixtures); skips otherwise.

use std::path::PathBuf;

use cadence_nano::{dtype_name, Checkpoint};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn weights_match_python() {
    let (model, manifest) = (root().join("models/nano-q4"), root().join("fixtures/nano-q4/weights.json"));
    if !model.exists() || !manifest.exists() {
        eprintln!("skipping: run bench/step1.sh and bench.nano_fixtures first");
        return;
    }
    let ck = Checkpoint::load(&model).unwrap();
    let expected: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    assert_eq!(ck.quantization(), Some((4, 64)));
    assert_eq!(ck.weights.len(), expected.len(), "tensor count");
    for (name, v) in &expected {
        let a = ck.weights.get(name).unwrap_or_else(|| panic!("missing {name}"));
        let shape: Vec<i32> = v[0].as_array().unwrap().iter().map(|x| x.as_i64().unwrap() as i32).collect();
        assert_eq!(a.shape(), shape.as_slice(), "{name} shape");
        assert_eq!(dtype_name(a.dtype()), v[1].as_str().unwrap(), "{name} dtype");
    }
}
