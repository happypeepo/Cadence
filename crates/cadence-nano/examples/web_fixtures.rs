//! Reference outputs for the browser engine (web/tests/q3.spec.mjs), from the browser's own mel features.
//! node web/scripts/mel.mjs fixtures/web-q3
//! cargo run --release -p cadence-nano --example web_fixtures -- <model dir> fixtures/web-q3
//! For each <clip>.mel writes FP32 stages (<clip>.<stage>.bin) and token ids (<clip>.json). `de` and `ja`
//! clips use that language, all others English. The stages run with FP32 weights, like the browser;
//! `tokens_bf16` comes from the shipped BF16 path.
use std::path::Path;

use cadence_nano::{decoder::Decoder, encoder::Encoder, model::Nano, Checkpoint};
use mlx_rs::ops::{self, indexing::argmax_axis};
use mlx_rs::{Array, Dtype};

fn save(path: std::path::PathBuf, a: &Array) -> anyhow::Result<()> {
    let a = a.contiguous()?;
    a.eval()?;
    Ok(std::fs::write(path, a.as_slice::<f32>().iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())?)
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(&args[2]);
    let nano = Nano::load(&args[1])?;
    let mut ck = Checkpoint::load(&args[1])?;
    for w in ck.weights.values_mut() {
        if w.dtype() == Dtype::Bfloat16 {
            *w = w.as_dtype(Dtype::Float32)?;
        }
    }
    let (encoder, decoder) = (Encoder::new(&ck)?, Decoder::new(&ck)?);
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|x| x != "mel") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        let mel: Vec<f32> = std::fs::read(&path)?.chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        let frames = mel.len() / 128;
        let mel = Array::from_slice(&mel, &[1, frames as i32, 128]);
        let prompt = nano.prompt(Some(if name == "de" || name == "ja" { name } else { "en" }), "verbatim")?;

        let (x, t) = encoder.subsample(&mel, frames)?;
        save(dir.join(format!("{name}.sub.bin")), &x)?;
        let mask = Array::from_slice(&vec![true; t], &[1, 1, 1, t as i32]);
        let ones = ops::ones::<f32>(&[1, t as i32, 1])?;
        save(dir.join(format!("{name}.layer0.bin")), &encoder.layer("model.encoder.layers.0", &x, &mask, &ones)?)?;
        let (encoded, valid) = encoder.forward(&mel, frames)?;
        assert_eq!(valid, t);
        save(dir.join(format!("{name}.encoded.bin")), &encoded)?;
        let memory = decoder.memory(&encoded)?;
        save(dir.join(format!("{name}.memory.bin")), &memory)?;

        let mut cache = decoder.cache();
        let mut ids = Array::from_slice(&prompt, &[1, prompt.len() as i32]);
        let mut tokens = vec![];
        while tokens.len() < 511 {
            let next = argmax_axis(&decoder.step(&ids, &memory, &mask, &mut cache)?, -1, true)?.item_exact::<u32>();
            if next == 3 {
                break;
            }
            tokens.push(next);
            ids = Array::from_slice(&[next as i32], &[1, 1]);
        }
        let (encoded, _) = nano.encoder.forward(&mel.as_dtype(nano.dtype)?, frames)?;
        let shipped = nano.decode(&nano.decoder.memory(&encoded)?, t, &prompt, 511)?;
        println!("{name}: {frames} mel frames, {t} encoded, {} tokens, bf16 equal: {}", tokens.len(), tokens == shipped);
        let json = serde_json::json!({"frames": frames, "encoded": t, "prompt": prompt, "tokens": tokens, "tokens_bf16": shipped});
        std::fs::write(dir.join(format!("{name}.json")), json.to_string())?;
    }
    Ok(())
}
