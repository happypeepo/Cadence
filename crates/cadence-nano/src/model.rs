//! The whole model: frontend, encoder, decoder and tokenizer, with mlx-audio's `generate()` behaviour
//! (35 s chunks split at the quietest 0.1 s in the last 5 s, greedy decoding, chunk texts joined).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, ensure, Context, Result};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{Array, Dtype};
use tokenizers::Tokenizer;

use crate::bias::{BiasTrie, DEFAULT_BETA};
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
    bias_cache: Mutex<Option<(u64, Arc<BiasTrie>)>>,
}

fn bias_cache_key(vocabulary: &[String], beta: f32) -> u64 {
    let mut hasher = DefaultHasher::new();
    vocabulary.hash(&mut hasher);
    let bits = if beta == 0.0 {
        0.0f32.to_bits()
    } else if beta.is_nan() {
        f32::NAN.to_bits()
    } else {
        beta.to_bits()
    };
    bits.hash(&mut hasher);
    hasher.finish()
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
            bias_cache: Mutex::new(None),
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
        self.transcribe_with_hints(audio, language, mode, &[])
    }

    /// Transcribes mono 16 kHz audio with optional vocabulary bias terms.
    /// Returns `(Transcript, bool)` where the bool indicates whether non-empty bias terms were applied.
    pub fn transcribe_with_hints_checked(
        &self,
        audio: &[f32],
        language: Option<&str>,
        mode: &str,
        vocabulary: &[String],
    ) -> Result<(Transcript, bool)> {
        let trie = self.cached_bias(vocabulary, DEFAULT_BETA);
        let bias = (!trie.is_empty()).then_some(trie.as_ref());
        let transcript = self.transcribe_inner(audio, language, mode, bias)?;
        Ok((transcript, bias.is_some()))
    }

    /// Transcribes mono 16 kHz audio with optional vocabulary bias terms.
    pub fn transcribe_with_hints(
        &self,
        audio: &[f32],
        language: Option<&str>,
        mode: &str,
        vocabulary: &[String],
    ) -> Result<Transcript> {
        Ok(self.transcribe_with_hints_checked(audio, language, mode, vocabulary)?.0)
    }

    /// Returns a cached guarded `BiasTrie` keyed by `(vocabulary, beta)`.
    pub fn cached_bias(&self, vocabulary: &[String], beta: f32) -> Arc<BiasTrie> {
        let key = bias_cache_key(vocabulary, beta);
        if let Some((cached_key, trie)) = self.bias_cache.lock().unwrap().as_ref() {
            if *cached_key == key {
                return Arc::clone(trie);
            }
        }
        let trie = Arc::new(self.build_bias(vocabulary, beta));
        *self.bias_cache.lock().unwrap() = Some((key, Arc::clone(&trie)));
        trie
    }

    /// Builds a guarded `BiasTrie` using this model's tokenizer and EOS token.
    pub fn build_bias(&self, vocabulary: &[String], beta: f32) -> BiasTrie {
        BiasTrie::build_guarded(&self.tokenizer, vocabulary, beta, self.eos_token as u32)
    }

    /// Transcribes mono 16 kHz audio with an explicit pre-built `BiasTrie` (or `None`).
    pub fn transcribe_inner(
        &self,
        audio: &[f32],
        language: Option<&str>,
        mode: &str,
        bias: Option<&BiasTrie>,
    ) -> Result<Transcript> {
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
            let tokens = self.transcribe_chunk_with_bias(&audio[position..end], &prompt, budget, bias)?;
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
        self.transcribe_chunk_with_bias(audio, prompt, budget, None)
    }

    /// Greedy decode of one chunk (< 35 s) with optional prefix-trie logit biasing.
    pub fn transcribe_chunk_with_bias(
        &self,
        audio: &[f32],
        prompt: &[i32],
        budget: usize,
        bias: Option<&BiasTrie>,
    ) -> Result<Vec<u32>> {
        let (features, valid) = self.frontend.mel(audio)?;
        let features = features.expand_dims(0)?.as_dtype(self.dtype)?;
        let (encoded, valid) = self.encoder.forward(&features, valid)?;
        self.decode_with_bias(&self.decoder.memory(&encoded)?, valid, prompt, budget, bias)
    }

    /// Greedy decode from projected encoder output `memory` [1, T, hidden] with `valid` real frames.
    pub fn decode(&self, memory: &Array, valid: usize, prompt: &[i32], budget: usize) -> Result<Vec<u32>> {
        self.decode_with_bias(memory, valid, prompt, budget, None)
    }

    /// Greedy decode with optional prefix-trie logit biasing. When `bias` is `None` or empty,
    /// runs the pipelined GPU async-eval loop with zero biasing overhead.
    pub fn decode_with_bias(
        &self,
        memory: &Array,
        valid: usize,
        prompt: &[i32],
        budget: usize,
        bias: Option<&BiasTrie>,
    ) -> Result<Vec<u32>> {
        if budget == 0 {
            return Ok(vec![]);
        }
        let bias = bias.filter(|b| !b.is_empty());
        let t = memory.shape()[1];
        let mask: Vec<bool> = (0..t as usize).map(|i| i < valid).collect();
        let mask = Array::from_slice(&mask, &[1, 1, 1, t]);
        let mut cache = self.decoder.cache();
        let prompt = Array::from_slice(prompt, &[1, prompt.len() as i32]);
        let logits = self.decoder.step(&prompt, memory, &mask, &mut cache)?;

        if let Some(trie) = bias {
            let mut state = 0usize;
            let mut at_boundary = true;
            let mut candidates = Vec::new();
            let mut tokens = Vec::new();
            let mut cur_logits = logits;
            let vocab_size = cur_logits.shape()[1] as usize;
            for step in 0..budget {
                trie.sparse_boost(state, at_boundary, &mut candidates);
                candidates.retain(|&id| (id as usize) < vocab_size);
                let base_id = mlx_rs::ops::indexing::argmax_axis(&cur_logits, -1, true)?;
                let tok = if candidates.is_empty() {
                    base_id.eval()?;
                    base_id.index((0, 0)).item_exact::<u32>()
                } else {
                    let base_val = mlx_rs::ops::max_axis(&cur_logits, -1, true)?.as_dtype(Dtype::Float32)?;
                    let idx = Array::from_slice(&candidates, &[candidates.len() as i32]);
                    let gathered = cur_logits.take_axis(&idx, -1)?.as_dtype(Dtype::Float32)?;
                    mlx_rs::transforms::eval([&base_id, &base_val, &gathered])?;
                    trie.pick_best(
                        base_id.index((0, 0)).item_exact::<u32>(),
                        base_val.index((0, 0)).item_exact::<f32>(),
                        &candidates,
                        gathered.as_slice::<f32>(),
                    )
                };
                if tok as i32 == self.eos_token {
                    break;
                }
                tokens.push(tok);
                state = trie.step(state, tok);
                at_boundary = trie.is_word_boundary(tok);
                if step + 1 < budget {
                    let next_id = Array::from_slice(&[tok as i32], &[1, 1]);
                    cur_logits = self.decoder.step(&next_id, memory, &mask, &mut cache)?;
                }
            }
            return Ok(tokens);
        }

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
            bias_cache: Mutex::new(None),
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

        // Empty BiasTrie matches plain decode identically.
        let empty = BiasTrie::from_sequences(&[], 2.0);
        assert_eq!(nano.decode_with_bias(&mem, 2, &[0], 5, Some(&empty)).unwrap(), vec![1, 2]);

        // Biasing [2] at root overrides natural argmax (1) on step 0.
        let bias = BiasTrie::from_sequences(&[&[2]], 100.0);
        assert_eq!(nano.decode_with_bias(&mem, 2, &[0], 1, Some(&bias)).unwrap(), vec![2]);

        // Moderate boost on [1, 2] preserves natural termination at EOS (3).
        let bias_seq = BiasTrie::from_sequences(&[&[1, 2]], 2.0);
        assert_eq!(nano.decode_with_bias(&mem, 2, &[0], 5, Some(&bias_seq)).unwrap(), vec![1, 2]);
    }

    #[test]
    fn bias_trie_cache_reuses_same_key_and_invalidates_on_change() {
        let nano = tiny_nano(3);
        let vocab_a = vec!["alpha".into()];
        let vocab_b = vec!["beta".into()];
        let t1 = nano.cached_bias(&vocab_a, 2.0);
        let t2 = nano.cached_bias(&vocab_a, 2.0);
        assert!(Arc::ptr_eq(&t1, &t2), "identical (vocab, beta) must reuse cached Arc");

        let t3 = nano.cached_bias(&vocab_a, 3.0);
        assert!(!Arc::ptr_eq(&t1, &t3), "different beta must rebuild");

        let t4 = nano.cached_bias(&vocab_b, 3.0);
        assert!(!Arc::ptr_eq(&t3, &t4), "different vocabulary must rebuild");
    }

    #[test]
    fn sparse_gpu_decode_matches_full_vocab_reference_with_bias() {
        let nano = tiny_nano(3);
        let mem = mlx_rs::ops::zeros::<f32>(&[1, 2, 64]).unwrap().as_dtype(Dtype::Bfloat16).unwrap();
        let sequences: &[&[&[u32]]] = &[
            &[],
            &[&[2]],
            &[&[1, 2]],
            &[&[2, 1]],
            &[&[3]], // EOS candidate must never break EOS safety when guarded
        ];
        for seqs in sequences {
            for beta in [0.5f32, 2.0, 50.0] {
                let trie = BiasTrie::from_sequences(seqs, beta);
                let got = nano.decode_with_bias(&mem, 2, &[0], 5, Some(&trie)).unwrap();
                // Full-vocab reference decode using apply_argmax_with_boundary.
                let mask = Array::from_slice(&[true, true], &[1, 1, 1, 2]);
                let mut cache = nano.decoder.cache();
                let mut logits = nano.decoder.step(&Array::from_slice(&[0i32], &[1, 1]), &mem, &mask, &mut cache).unwrap();
                let mut state = 0usize;
                let mut at_boundary = true;
                let mut want = Vec::new();
                for step in 0..5 {
                    let f32_l = logits.as_dtype(Dtype::Float32).unwrap();
                    f32_l.eval().unwrap();
                    let tok = trie.apply_argmax_with_boundary(f32_l.as_slice::<f32>(), state, at_boundary);
                    if tok as i32 == nano.eos_token {
                        break;
                    }
                    want.push(tok);
                    state = trie.step(state, tok);
                    at_boundary = trie.is_word_boundary(tok);
                    if step + 1 < 5 {
                        logits = nano.decoder.step(&Array::from_slice(&[tok as i32], &[1, 1]), &mem, &mask, &mut cache).unwrap();
                    }
                }
                assert_eq!(got, want, "seqs={seqs:?} beta={beta}");
            }
        }
    }
}
