//! The whole model: frontend, encoder, decoder and tokenizer, with mlx-audio's `generate()` behaviour
//! (35 s chunks split at the quietest 0.1 s in the last 5 s, greedy decoding, chunk texts joined).

use std::path::Path;

use anyhow::{anyhow, bail, ensure, Context, Result};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{Array, Dtype};
use tokenizers::Tokenizer;

use crate::decoder::Decoder;
use crate::encoder::Encoder;
use crate::frontend::{Frontend, N_MELS, SAMPLE_RATE};
use crate::Checkpoint;

pub const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];
const MAX_TOKENS: usize = 1024;
const MAX_POSITIONS: usize = 4096;

pub struct Transcript {
    pub text: String,
    pub tokens: Vec<u32>,
}

pub struct Nano {
    frontend: Frontend,
    encoder: Encoder,
    decoder: Decoder,
    tokenizer: Tokenizer,
    start_token: i32,
    eos_token: i32,
    dtype: Dtype,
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
        let (features, frames, valid) = self.frontend.features(audio)?;
        let features = Array::from_slice(&features, &[1, frames as i32, N_MELS as i32]).as_dtype(self.dtype)?;
        let (encoded, valid) = self.encoder.forward(&features, valid)?;
        self.decode(&self.decoder.memory(&encoded)?, valid, prompt, budget)
    }

    /// Greedy decode from projected encoder output `memory` [1, T, hidden] with `valid` real frames.
    pub fn decode(&self, memory: &Array, valid: usize, prompt: &[i32], budget: usize) -> Result<Vec<u32>> {
        let t = memory.shape()[1];
        let mask: Vec<bool> = (0..t as usize).map(|i| i < valid).collect();
        let mask = Array::from_slice(&mask, &[1, 1, 1, t]);
        let mut cache = self.decoder.cache();
        let (mut ids, mut tokens) = (prompt.to_vec(), vec![]);
        for _ in 0..budget {
            let logits = self.decoder.step(&ids, memory, &mask, &mut cache)?;
            let next = mlx_rs::ops::indexing::argmax_axis(&logits, -1, None)?.index(0).item_exact::<u32>();
            if next as i32 == self.eos_token {
                break;
            }
            tokens.push(next);
            ids = vec![next as i32];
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
