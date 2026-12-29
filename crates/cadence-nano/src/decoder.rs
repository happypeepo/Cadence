//! Transformer decoder with self- and cross-attention KV caches, ported from mlx-audio's cohere_asr_v2
//! (`Attention` with cross=False/True, `DecoderLayer`, `Decoder`, tied output projection). Batch size 1.

use anyhow::{Context, Result};
use mlx_rs::fast::{self, ScaledDotProductAttentionMask};
use mlx_rs::ops::{self, indexing::{IndexOp, TryIndexMutOp}, DequantizeOptions};
use mlx_rs::Array;

use crate::encoder::{silu, Layers};
use crate::Checkpoint;

pub struct Decoder {
    l: Layers,
    layers: usize,
    heads: i32,
    kv_heads: i32,
    head_dim: i32,
    eps: f32,
    rope_theta: f32,
}

/// Per decoder layer: self-attention keys/values so far, and cross-attention keys/values of the audio.
pub struct Cache {
    self_kv: Vec<Option<(Array, Array)>>,
    cross_kv: Vec<Option<(Array, Array)>>,
    offset: i32,
}

impl Cache {
    /// mlx-audio's KVCache: buffers grow in 256-position blocks and new keys/values are written in place.
    /// (Concatenating every step instead made decoding quadratic: p90 latency 30% over Python on FLEURS.)
    fn append(&mut self, i: usize, k: Array, v: Array) -> Result<(Array, Array)> {
        const STEP: i32 = 256;
        let (prev, n) = (self.offset, k.shape()[2]);
        let grow = match &self.self_kv[i] {
            None => true,
            Some((bk, _)) => prev + n > bk.shape()[2],
        };
        if grow {
            let blocks = (STEP + n - 1) / STEP * STEP;
            let new = |a: &Array| ops::zeros_dtype(&[a.shape()[0], a.shape()[1], blocks, a.shape()[3]], a.dtype());
            let (nk, nv) = (new(&k)?, new(&v)?);
            self.self_kv[i] = Some(match self.self_kv[i].take() {
                None => (nk, nv),
                Some((bk, bv)) => (
                    ops::concatenate(&[&bk.index((.., .., ..prev, ..)), &nk], 2)?,
                    ops::concatenate(&[&bv.index((.., .., ..prev, ..)), &nv], 2)?,
                ),
            });
        }
        let (bk, bv) = self.self_kv[i].as_mut().unwrap();
        bk.try_index_mut((.., .., prev..prev + n, ..), &k)?;
        bv.try_index_mut((.., .., prev..prev + n, ..), &v)?;
        Ok((bk.index((.., .., ..prev + n, ..)), bv.index((.., .., ..prev + n, ..))))
    }
}

impl Decoder {
    pub fn new(ck: &Checkpoint) -> Result<Self> {
        let c = &ck.config["decoder_config"];
        let int = |k: &str| c[k].as_i64().with_context(|| format!("decoder_config.{k}"));
        Ok(Self {
            l: Layers::with_prefix(ck, "model.decoder."),
            layers: int("num_hidden_layers")? as usize,
            heads: int("num_attention_heads")? as i32,
            kv_heads: int("num_key_value_heads")? as i32,
            head_dim: int("head_dim")? as i32,
            eps: c["rms_norm_eps"].as_f64().context("decoder_config.rms_norm_eps")? as f32,
            rope_theta: c["rope_parameters"]["rope_theta"].as_f64().context("rope_theta")? as f32,
        })
    }

    pub fn cache(&self) -> Cache {
        Cache { self_kv: vec![None; self.layers], cross_kv: vec![None; self.layers], offset: 0 }
    }

    /// Projects encoder output into the decoder's width (`decoder.proj`).
    pub fn memory(&self, encoded: &Array) -> Result<Array> {
        self.l.linear("model.decoder.proj", encoded)
    }

    /// Logits for the last position of `ids` [1, seq_len], given the projected `memory` and its validity mask [1, 1, 1, T].
    pub fn step(&self, ids: &Array, memory: &Array, valid: &Array, cache: &mut Cache) -> Result<Array> {
        let mut x = self.embed(ids)?;
        let seq_len = ids.shape()[1];
        let causal = seq_len > 1;
        for i in 0..self.layers {
            let p = format!("model.decoder.layers.{i}");
            let h = self.self_attention(&format!("{p}.self_attn"), &self.l.rms_norm(&format!("{p}.input_layernorm"), &x, self.eps)?, causal, cache, i)?;
            x = x.add(h)?;
            let h = self.cross_attention(&format!("{p}.encoder_attn"), &self.l.rms_norm(&format!("{p}.post_attention_layernorm"), &x, self.eps)?, memory, valid, cache, i)?;
            x = x.add(h)?;
            let h = self.mlp(&format!("{p}.mlp"), &self.l.rms_norm(&format!("{p}.final_layernorm"), &x, self.eps)?)?;
            x = x.add(h)?;
        }
        cache.offset += seq_len;
        let x = self.l.rms_norm("model.decoder.norm", &x, self.eps)?;
        // Tied embeddings: QuantizedEmbedding.as_linear. Projects every position and then takes the last,
        // as Python does: MLX picks a different kernel (and rounding) for 1 row than for several.
        let e = "model.decoder.embed_tokens";
        let logits = ops::quantized_matmul(&x, self.l.get(&format!("{e}.weight"))?, self.l.get(&format!("{e}.scales"))?, self.l.get(&format!("{e}.biases"))?, self.l.quant_for(e))?;
        Ok(logits.index((.., -1, ..)))
    }

    fn embed(&self, ids: &Array) -> Result<Array> {
        let e = "model.decoder.embed_tokens";
        let take = |n: &str| -> Result<Array> { Ok(self.l.get(&format!("{e}.{n}"))?.take_axis(ids, 0)?) };
        let q = self.l.quant_for(e);
        let opts = DequantizeOptions { group_size: q.group_size, bits: q.bits, ..Default::default() };
        Ok(ops::dequantize(take("weight")?, take("scales")?, &take("biases")?, opts)?)
    }

    fn heads(&self, prefix: &str, x: &Array, n: i32, norm: Option<&str>) -> Result<Array> {
        let t = x.shape()[1];
        let mut y = self.l.linear(prefix, x)?.reshape(&[1, t, n, self.head_dim])?;
        if let Some(norm) = norm {
            y = self.l.rms_norm(norm, &y, self.eps)?;
        }
        Ok(y.transpose_axes(&[0, 2, 1, 3])?)
    }

    fn output(&self, p: &str, y: Array) -> Result<Array> {
        let t = y.shape()[2];
        self.l.linear(&format!("{p}.o_proj"), &y.transpose_axes(&[0, 2, 1, 3])?.reshape(&[1, t, -1])?)
    }

    fn self_attention(&self, p: &str, x: &Array, causal: bool, cache: &mut Cache, i: usize) -> Result<Array> {
        let rope = |y: Array| fast::rope(y, self.head_dim, false, self.rope_theta, 1.0, cache.offset, None);
        let q = rope(self.heads(&format!("{p}.q_proj"), x, self.heads, Some(&format!("{p}.q_norm")))?)?;
        let k = rope(self.heads(&format!("{p}.k_proj"), x, self.kv_heads, Some(&format!("{p}.k_norm")))?)?;
        let v = self.heads(&format!("{p}.v_proj"), x, self.kv_heads, None)?;
        let (k, v) = cache.append(i, k, v)?;
        let mask = causal.then_some(ScaledDotProductAttentionMask::Causal);
        let y = fast::scaled_dot_product_attention(q, k, v, (self.head_dim as f32).powf(-0.5), mask, None)?;
        self.output(p, y)
    }

    fn cross_attention(&self, p: &str, x: &Array, memory: &Array, valid: &Array, cache: &mut Cache, i: usize) -> Result<Array> {
        let q = self.heads(&format!("{p}.q_proj"), x, self.heads, Some(&format!("{p}.q_norm")))?;
        if cache.cross_kv[i].is_none() {
            let k = self.heads(&format!("{p}.k_proj"), memory, self.heads, Some(&format!("{p}.k_norm")))?;
            let v = self.heads(&format!("{p}.v_proj"), memory, self.heads, None)?;
            cache.cross_kv[i] = Some((k, v));
        }
        let (k, v) = cache.cross_kv[i].as_ref().unwrap();
        let y = fast::scaled_dot_product_attention(q, k, v, (self.head_dim as f32).powf(-0.5), ScaledDotProductAttentionMask::Array(valid), None)?;
        self.output(p, y)
    }

    fn mlp(&self, p: &str, x: &Array) -> Result<Array> {
        let h = silu(&self.l.linear(&format!("{p}.gate_proj"), x)?)?.multiply(self.l.linear(&format!("{p}.up_proj"), x)?)?;
        self.l.linear(&format!("{p}.down_proj"), &h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_grows_past_a_block_and_matches_concatenation() {
        let mut c = Cache { self_kv: vec![None], cross_kv: vec![None], offset: 0 };
        let (mut all, mut got) = (vec![], None);
        for step in 0..300 {
            let n = if step == 0 { 6 } else { 1 }; // a prompt, then one token at a time
            let k = ops::full::<f32>(&[1, 2, n, 4], Array::from_f32(c.offset as f32)).unwrap();
            all.push(k.clone());
            got = Some(c.append(0, k.clone(), k).unwrap().0);
            c.offset += n;
        }
        let want = ops::concatenate(&all.iter().collect::<Vec<_>>(), 2).unwrap();
        let got = got.unwrap();
        assert_eq!(got.shape(), &[1, 2, 305, 4]);
        assert_eq!(c.self_kv[0].as_ref().unwrap().0.shape()[2], 512); // grew once, by one block
        assert!(got.eq_values(&want).unwrap());
    }
}
