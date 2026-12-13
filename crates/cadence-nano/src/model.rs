//! The whole model: frontend, encoder, decoder and tokenizer, with mlx-audio's `generate()` behaviour
//! (35 s chunks split at the quietest 0.1 s in the last 5 s, greedy decoding, chunk texts joined).

use std::path::Path;

use anyhow::{anyhow, bail, ensure, Context, Result};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{Array, Dtype};
use tokenizers::Tokenizer;

use crate::decoder::Decoder;
use crate::encoder::Encoder;
use crate::frontend::{Frontend, SAMPLE_RATE};
use crate::Checkpoint;

pub const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];
const MAX_TOKENS: usize = 1024;
const MAX_POSITIONS: usize = 4096;

pub struct Transcript {
    pub text: String,
    pub tokens: Vec<u32>,
}

pub struct Nano {
    pub frontend: Frontend,
    pub encoder: Encoder,
    pub decoder: Decoder,
    tokenizer: Tokenizer,
    start_token: i32,
    eos_token: i32,
    pub dtype: Dtype,
    pub cache_limit_bytes: Option<usize>,
}

impl Nano {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let ck = Checkpoint::load(dir)?;
        let tokenizer = Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow!("tokenizer.json: {e}"))?;
        let int = |k: &str| ck.config[k].as_i64().with_context(|| format!("config.{k}"));
        Ok(Self {
            frontend: Frontend::new(),
            encoder: Encoder::new(&ck)?,
            decoder: Decoder::new(&ck)?,
            tokenizer,
            start_token: int("decoder_start_token_id")? as i32,
            eos_token: int("eos_token_id")? as i32,
            cache_limit_bytes: ck.config["cadence_recipe"]["cache_limit_mb"]
                .as_u64()
                .and_then(|mb| usize::try_from(mb).ok()?.checked_mul(1_000_000)),
            dtype: ck.weights.get("model.encoder.subsampler.layers.0.weight").context("subsampler weight")?.dtype(),
        })
    }

    /// Decoder prompt; `language` None means auto-detect, `mode` is "verbatim" or "clean".
    pub fn prompt(&self, language: Option<&str>, mode: &str) -> Result<Vec<i32>> {
        let language = match language {
            None | Some("auto") => "unklang",
            Some(l) if LANGUAGES.contains(&l) => l,
            Some(l) => bail!("unsupported language: {l}"),
        };
        ensure!(mode == "verbatim" || mode == "clean", "transcript mode must be verbatim or clean");
        let text = format!("<|startofcontext|><|startoftranscript|><|pnc|><|{mode}|><|{language}|>");
        let enc = self.tokenizer.encode(text, false).map_err(|e| anyhow!("tokenizer: {e}"))?;
        Ok(std::iter::once(self.start_token).chain(enc.get_ids().iter().map(|&i| i as i32)).collect())
    }

    /// Transcribes mono 16 kHz audio.
    pub fn transcribe(&self, audio: &[f32], language: Option<&str>, mode: &str) -> Result<Transcript> {
        let prompt = self.prompt(language, mode)?;
        if audio.is_empty() {
            return Ok(Transcript { text: String::new(), tokens: vec![] });
        }
        let budget = MAX_TOKENS.min(MAX_POSITIONS - prompt.len());
        let (chunk, search, window) = (35 * SAMPLE_RATE, 5 * SAMPLE_RATE, 1600);
        let (mut texts, mut all_tokens, mut position) = (vec![], vec![], 0);
        while position < audio.len() {
            let mut end = (position + chunk).min(audio.len());
            if end < audio.len() {
                // Quietest window wins; the first one on ties, like Python's min().
                let energy = |i: usize| audio[i..i + window].iter().map(|x| x * x).sum::<f32>() / window as f32;
                end = (end - search..end - window).step_by(window).fold((end - search, f32::INFINITY), |best, i| {
                    let e = energy(i);
                    if e < best.1 { (i, e) } else { best }
                }).0;
            }
            let tokens = self.transcribe_chunk(&audio[position..end], &prompt, budget)?;
            let text = self.tokenizer.decode(&tokens, true).map_err(|e| anyhow!("tokenizer: {e}"))?;
            texts.push(text.trim().to_string());
            all_tokens.extend(tokens);
            position = end;
        }
        let no_space = matches!(language, Some("ja") | Some("zh"))
            || (matches!(language, None | Some("auto")) && mostly_chinese_or_japanese(&texts.concat()));
        Ok(Transcript { text: texts.join(if no_space { "" } else { " " }), tokens: all_tokens })
    }

    /// Greedy decode of one chunk (< 35 s); returns the generated token ids without EOS.
    pub fn transcribe_chunk(&self, audio: &[f32], prompt: &[i32], budget: usize) -> Result<Vec<u32>> {
        let (features, valid) = self.frontend.mel(audio)?;
        let features = features.expand_dims(0)?.as_dtype(self.dtype)?;
        let (encoded, valid) = self.encoder.forward(&features, valid)?;
        self.decode(&self.decoder.memory(&encoded)?, valid, prompt, budget)
    }

    /// Greedy decode from projected encoder output `memory` [1, T, hidden] with `valid` real frames.
    pub fn decode(&self, memory: &Array, valid: usize, prompt: &[i32], budget: usize) -> Result<Vec<u32>> {
        if budget == 0 {
            return Ok(vec![]);
        }
        let t = memory.shape()[1];
        let mask: Vec<bool> = (0..t as usize).map(|i| i < valid).collect();
        let mask = Array::from_slice(&mask, &[1, 1, 1, t]);
        let mut cache = self.decoder.cache();
        let prompt = Array::from_slice(prompt, &[1, prompt.len() as i32]);
        let logits = self.decoder.step(&prompt, memory, &mask, &mut cache)?;
        let mut cur_tok = mlx_rs::ops::indexing::argmax_axis(&logits, -1, true)?;
        mlx_rs::transforms::async_eval([&cur_tok])?;

        let mut tokens = Vec::new();
        for step in 0..budget {
            // Queue the next step on the GPU before blocking on the current token's readback.
            let next_tok = if step + 1 < budget {
                let next_logits = self.decoder.step(&cur_tok, memory, &mask, &mut cache)?;
                let nt = mlx_rs::ops::indexing::argmax_axis(&next_logits, -1, true)?;
                mlx_rs::transforms::async_eval([&nt])?;
                Some(nt)
            } else {
                None
            };
            let tok = cur_tok.index((0, 0)).item_exact::<u32>();
            if tok as i32 == self.eos_token {
                break;
            }
            tokens.push(tok);
            if let Some(nt) = next_tok {
                cur_tok = nt;
            }
        }
        Ok(tokens)
    }
}

/// Whether most letters are CJK ideographs or kana (mlx-audio's `_is_chinese_or_japanese_script`).
// shortcut: char::is_alphabetic stands in for Unicode category L (it also counts Nl and some marks); exact if it ever matters.
fn mostly_chinese_or_japanese(text: &str) -> bool {
    let cjk = |c: char| {
        matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F)
    };
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    2 * letters.iter().filter(|&&c| cjk(c)).count() > letters.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use mlx_rs::ops::{quantize, QuantizeOptions};
    use serde_json::json;

    fn tiny_nano(eos_token: i32) -> Nano {
        // 0-layer decoder with 4 vocab entries whose unit-norm dot products chain 0 -> 1 -> 2 -> 3.
        let mut raw = vec![0.0f32; 4 * 64];
        raw[0] = 10.0;
        raw[64] = 12.0;
        raw[64 + 16] = 12.0;
        raw[128 + 16] = 26.0;
        raw[128 + 32] = 26.0;
        raw[192 + 32] = 56.0;
        raw[192 + 48] = 56.0;
        let w = Array::from_slice(&raw, &[4, 64]).as_dtype(Dtype::Bfloat16).unwrap();
        let (qw, qs, qb) = quantize(&w, QuantizeOptions { group_size: Some(64), bits: Some(4), ..Default::default() }).unwrap();

        let mut weights = HashMap::new();
        weights.insert("model.decoder.norm.weight".into(), mlx_rs::ops::ones::<f32>(&[64]).unwrap().as_dtype(Dtype::Bfloat16).unwrap());
        weights.insert("model.decoder.embed_tokens.weight".into(), qw);
        weights.insert("model.decoder.embed_tokens.scales".into(), qs);
        weights.insert("model.decoder.embed_tokens.biases".into(), qb.unwrap());

        let config = json!({
            "quantization": {"bits": 4, "group_size": 64},
            "encoder_config": {
                "hidden_size": 64, "num_hidden_layers": 0, "num_attention_heads": 1,
                "rms_norm_eps": 1e-5, "rope_parameters": {"rope_theta": 10000.0}, "conv_kernel_size": 3
            },
            "decoder_config": {
                "num_hidden_layers": 0, "num_attention_heads": 1, "num_key_value_heads": 1,
                "head_dim": 64, "rms_norm_eps": 1e-5, "rope_parameters": {"rope_theta": 10000.0}
            }
        });
        let ck = Checkpoint { config, weights };
        let tokenizer = Tokenizer::from_bytes(br#"{"version":"1.0","model":{"type":"BPE","vocab":{},"merges":[]}}"#).unwrap();
        Nano {
            frontend: Frontend::new(),
            encoder: Encoder::new(&ck).unwrap(),
            decoder: Decoder::new(&ck).unwrap(),
            tokenizer,
            start_token: 0,
            eos_token,
            dtype: Dtype::Bfloat16,
            cache_limit_bytes: None,
        }
    }

    fn sync_decode(nano: &Nano, memory: &Array, valid: usize, prompt: &[i32], budget: usize) -> Vec<u32> {
        let t = memory.shape()[1];
        let mask: Vec<bool> = (0..t as usize).map(|i| i < valid).collect();
        let mask = Array::from_slice(&mask, &[1, 1, 1, t]);
        let mut cache = nano.decoder.cache();
        let mut ids = Array::from_slice(prompt, &[1, prompt.len() as i32]);
        let mut tokens = vec![];
        for _ in 0..budget {
            let logits = nano.decoder.step(&ids, memory, &mask, &mut cache).unwrap();
            let next = mlx_rs::ops::indexing::argmax_axis(&logits, -1, None).unwrap().index(0).item_exact::<u32>();
            if next as i32 == nano.eos_token {
                break;
            }
            tokens.push(next);
            ids = Array::from_slice(&[next as i32], &[1, 1]);
        }
        tokens
    }

    #[test]
    fn decode_budget_zero_and_async_eval_parity() {
        let nano = tiny_nano(3);
        let mem = mlx_rs::ops::zeros::<f32>(&[1, 2, 64]).unwrap().as_dtype(Dtype::Bfloat16).unwrap();

        assert!(nano.decode(&mem, 2, &[0], 0).unwrap().is_empty());

        for budget in 0..=5 {
            let got = nano.decode(&mem, 2, &[0], budget).unwrap();
            let want = sync_decode(&nano, &mem, 2, &[0], budget);
            assert_eq!(got, want, "budget={budget}");
        }
        assert_eq!(nano.decode(&mem, 2, &[0], 5).unwrap(), vec![1, 2]);
        assert_eq!(nano.decode(&mem, 2, &[0], 1).unwrap(), vec![1]);
    }
}
