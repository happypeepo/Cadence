//! Conformer encoder, ported op for op from mlx-audio's cohere_asr_v2 (`Subsampler`, `EncoderLayer`,
//! `Encoder`). Batch size 1. Activations stay in the weights' dtype (bf16), as in Python: every scalar
//! is cast to that dtype first, because an f32 scalar would promote the whole graph to f32.

use std::cell::RefCell;
use std::collections::HashMap;

use anyhow::{Context, Result};
use mlx_rs::fast::{self, ScaledDotProductAttentionMask};
use mlx_rs::ops::{self, QuantizedMatmulOptions};
use mlx_rs::error::Exception;
use mlx_rs::transforms::compile::compile;
use mlx_rs::{Array, Dtype};

use crate::Checkpoint;

pub struct EncoderConfig {
    pub hidden: i32,
    pub layers: usize,
    pub heads: i32,
    pub eps: f32,
    pub rope_theta: f32,
    pub conv_kernel: i32,
}

impl EncoderConfig {
    pub fn from_checkpoint(ck: &Checkpoint) -> Result<Self> {
        let c = &ck.config["encoder_config"];
        let int = |k: &str| c[k].as_i64().with_context(|| format!("encoder_config.{k}"));
        let float = |v: &serde_json::Value, k: &str| v.as_f64().with_context(|| format!("encoder_config.{k}"));
        Ok(Self {
            hidden: int("hidden_size")? as i32,
            layers: int("num_hidden_layers")? as usize,
            heads: int("num_attention_heads")? as i32,
            eps: float(&c["rms_norm_eps"], "rms_norm_eps")? as f32,
            rope_theta: float(&c["rope_parameters"]["rope_theta"], "rope_theta")? as f32,
            conv_kernel: int("conv_kernel_size")? as i32,
        })
    }
}

/// Weight lookup plus the layer primitives (Linear, Conv, RMSNorm) the way mlx.nn applies them.
/// Owns its weights: cloning MLX arrays only bumps a reference count.
pub struct Layers {
    weights: HashMap<String, Array>,
    quant: QuantizedMatmulOptions,
    /// Mixed-precision checkpoints: `config.quantization["<layer prefix>"] = {bits, group_size}`, as mlx-lm writes them.
    overrides: HashMap<String, QuantizedMatmulOptions>,
}

fn quant_options(bits: i32, group: i32) -> QuantizedMatmulOptions {
    QuantizedMatmulOptions { group_size: Some(group), bits: Some(bits), transpose: true, ..Default::default() }
}

fn quant_eq(a: QuantizedMatmulOptions, b: QuantizedMatmulOptions) -> bool {
    (a.mode, a.bits, a.group_size, a.transpose) == (b.mode, b.bits, b.group_size, b.transpose)
}

const BN_EPS: f32 = 1e-5;

impl Layers {
    pub fn new(ck: &Checkpoint) -> Self {
        Self::build(ck, None)
    }

    /// Loads only tensors and quantization overrides under `prefix` so Encoder and Decoder do not
    /// pin each other's unfused weights in memory.
    pub fn with_prefix(ck: &Checkpoint, prefix: &str) -> Self {
        Self::build(ck, Some(prefix))
    }

    fn build(ck: &Checkpoint, prefix: Option<&str>) -> Self {
        let (bits, group) = ck.quantization().unwrap_or((4, 64));
        let mut overrides = HashMap::new();
        if let Some(q) = ck.config.get("quantization").and_then(|q| q.as_object()) {
            for (k, v) in q {
                if prefix.is_some_and(|p| !k.starts_with(p)) {
                    continue;
                }
                if let (Some(b), Some(g)) = (v.get("bits").and_then(|x| x.as_i64()), v.get("group_size").and_then(|x| x.as_i64())) {
                    overrides.insert(k.clone(), quant_options(b as i32, g as i32));
                }
            }
        }
        let weights = match prefix {
            Some(p) => ck.weights.iter().filter(|(k, _)| k.starts_with(p)).map(|(k, v)| (k.clone(), v.clone())).collect(),
            None => ck.weights.clone(),
        };
        Self { weights, quant: quant_options(bits, group), overrides }
    }

    /// Quantization of the layer at `prefix`: its own entry, else the checkpoint default.
    pub fn quant_for(&self, prefix: &str) -> QuantizedMatmulOptions {
        self.overrides.get(prefix).copied().unwrap_or(self.quant)
    }

    pub fn has_weight(&self, prefix: &str) -> bool {
        self.weights.contains_key(&format!("{prefix}.weight"))
    }

    pub fn get(&self, name: &str) -> Result<&Array> {
        self.weights.get(name).with_context(|| format!("missing weight {name}"))
    }

    /// Load-time row-wise fusion of equal-width Linear / QuantizedLinear projections along axis 0.
    /// Materializes fused tensors and drops unfused sources immediately for zero extra steady-state RAM.
    /// Falls back cleanly (returns `Ok(false)`) if dtypes, shapes, biases, or quantization configs differ.
    pub fn fuse_projections(&mut self, fused_prefix: &str, sources: &[&str]) -> Result<bool> {
        if sources.len() < 2 {
            return Ok(false);
        }
        let mut ws = Vec::with_capacity(sources.len());
        for &src in sources {
            let Some(w) = self.weights.get(&format!("{src}.weight")) else { return Ok(false) };
            ws.push(w);
        }
        let (dtype, shape) = (ws[0].dtype(), ws[0].shape());
        if shape.len() != 2 || ws.iter().any(|w| w.dtype() != dtype || w.shape() != shape) {
            return Ok(false);
        }
        let is_quant = dtype == Dtype::Uint32;
        let q0 = self.quant_for(sources[0]);
        let mut ss = Vec::new();
        let mut bs = Vec::new();
        if is_quant {
            for &src in sources {
                if !quant_eq(self.quant_for(src), q0) {
                    return Ok(false);
                }
                let (Some(s), Some(b)) = (
                    self.weights.get(&format!("{src}.scales")),
                    self.weights.get(&format!("{src}.biases")),
                ) else {
                    return Ok(false);
                };
                ss.push(s);
                bs.push(b);
            }
            let (s_dtype, s_shape) = (ss[0].dtype(), ss[0].shape());
            let (b_dtype, b_shape) = (bs[0].dtype(), bs[0].shape());
            if s_shape.len() != 2
                || b_shape.len() != 2
                || s_shape[0] != shape[0]
                || b_shape[0] != shape[0]
                || ss.iter().any(|s| s.dtype() != s_dtype || s.shape() != s_shape)
                || bs.iter().any(|b| b.dtype() != b_dtype || b.shape() != b_shape)
            {
                return Ok(false);
            }
        }
        let lin_biases: Vec<Option<&Array>> = sources.iter().map(|s| self.weights.get(&format!("{s}.bias"))).collect();
        let bias_count = lin_biases.iter().filter(|b| b.is_some()).count();
        if bias_count != 0 && bias_count != sources.len() {
            return Ok(false);
        }
        let lin_biases: Vec<&Array> = lin_biases.into_iter().flatten().collect();
        if !lin_biases.is_empty() {
            let (bd, bs_shape) = (lin_biases[0].dtype(), lin_biases[0].shape());
            if bs_shape != [shape[0]] || lin_biases.iter().any(|b| b.dtype() != bd || b.shape() != bs_shape) {
                return Ok(false);
            }
        }

        let w_fused = ops::concatenate(&ws, 0)?;
        let quant_fused = if is_quant {
            Some((ops::concatenate(&ss, 0)?, ops::concatenate(&bs, 0)?))
        } else {
            None
        };
        let bias_fused = if !lin_biases.is_empty() {
            Some(ops::concatenate(&lin_biases, 0)?)
        } else {
            None
        };

        let mut to_eval: Vec<&Array> = vec![&w_fused];
        if let Some((s, b)) = &quant_fused {
            to_eval.push(s);
            to_eval.push(b);
        }
        if let Some(b) = &bias_fused {
            to_eval.push(b);
        }
        mlx_rs::transforms::eval(to_eval)?;

        for &src in sources {
            self.weights.remove(&format!("{src}.weight"));
            self.weights.remove(&format!("{src}.scales"));
            self.weights.remove(&format!("{src}.biases"));
            self.weights.remove(&format!("{src}.bias"));
            self.overrides.remove(src);
        }
        self.weights.insert(format!("{fused_prefix}.weight"), w_fused);
        if let Some((s, b)) = quant_fused {
            self.weights.insert(format!("{fused_prefix}.scales"), s);
            self.weights.insert(format!("{fused_prefix}.biases"), b);
            if !quant_eq(q0, self.quant) {
                self.overrides.insert(fused_prefix.to_string(), q0);
            }
        }
        if let Some(b) = bias_fused {
            self.weights.insert(format!("{fused_prefix}.bias"), b);
        }
        Ok(true)
    }

    /// Load-time eval-mode BatchNorm folding into a depthwise Conv1d (`[C_out, K, 1]`).
    /// Materializes folded weight/bias and drops BatchNorm tensors immediately.
    pub fn fold_depthwise_batchnorm(&mut self, conv_prefix: &str, norm_prefix: &str, eps: f32) -> Result<bool> {
        let Some(w) = self.weights.get(&format!("{conv_prefix}.weight")) else { return Ok(false) };
        if w.dtype() == Dtype::Uint32 || w.ndim() != 3 {
            return Ok(false);
        }
        let (c_out, w_dtype) = (w.shape()[0], w.dtype());
        let (Some(bn_w), Some(bn_b), Some(mean), Some(var)) = (
            self.weights.get(&format!("{norm_prefix}.weight")),
            self.weights.get(&format!("{norm_prefix}.bias")),
            self.weights.get(&format!("{norm_prefix}.running_mean")),
            self.weights.get(&format!("{norm_prefix}.running_var")),
        ) else {
            return Ok(false);
        };
        if [bn_w, bn_b, mean, var].iter().any(|a| a.shape() != [c_out]) {
            return Ok(false);
        }
        let conv_b = self.weights.get(&format!("{conv_prefix}.bias"));
        if let Some(b) = conv_b {
            if b.shape() != [c_out] {
                return Ok(false);
            }
        }

        // Fold in f32 to avoid intermediate bf16 rounding before casting back to the weight dtype.
        let scale = bn_w.as_dtype(Dtype::Float32)?.multiply(ops::rsqrt(&var.as_dtype(Dtype::Float32)?.add(Array::from_f32(eps))?)?)?;
        let w_folded = w.as_dtype(Dtype::Float32)?.multiply(scale.reshape(&[c_out, 1, 1])?)?.as_dtype(w_dtype)?;
        let b_f32 = match conv_b {
            Some(b) => b.as_dtype(Dtype::Float32)?,
            None => ops::zeros_dtype(&[c_out], Dtype::Float32)?,
        };
        let b_folded = b_f32
            .subtract(mean.as_dtype(Dtype::Float32)?)?
            .multiply(&scale)?
            .add(bn_b.as_dtype(Dtype::Float32)?)?
            .as_dtype(w_dtype)?;
        mlx_rs::transforms::eval([&w_folded, &b_folded])?;

        self.weights.insert(format!("{conv_prefix}.weight"), w_folded);
        self.weights.insert(format!("{conv_prefix}.bias"), b_folded);
        for suffix in ["weight", "bias", "running_mean", "running_var", "num_batches_tracked"] {
            self.weights.remove(&format!("{norm_prefix}.{suffix}"));
        }
        Ok(true)
    }

    fn add_bias(&self, y: Array, prefix: &str) -> Result<Array> {
        Ok(match self.weights.get(&format!("{prefix}.bias")) {
            Some(b) => y.add(b)?,
            None => y,
        })
    }

    /// nn.Linear, or nn.QuantizedLinear when the weight is packed (uint32).
    pub fn linear(&self, prefix: &str, x: &Array) -> Result<Array> {
        let w = self.get(&format!("{prefix}.weight"))?;
        let y = if w.dtype() == Dtype::Uint32 {
            let (s, b) = (self.get(&format!("{prefix}.scales"))?, self.get(&format!("{prefix}.biases"))?);
            ops::quantized_matmul(x, w, s, b, self.quant_for(prefix))?
        } else {
            ops::matmul(x, w.t())?
        };
        self.add_bias(y, prefix)
    }

    pub fn conv1d(&self, prefix: &str, x: &Array, padding: i32, groups: i32) -> Result<Array> {
        let w = self.get(&format!("{prefix}.weight"))?;
        if w.dtype() == Dtype::Uint32 {
            // A quantized pointwise (kernel 1) conv is a Linear over channels, stored 2-D like one.
            anyhow::ensure!(padding == 0 && groups == 1, "{prefix}: only pointwise convs can be quantized");
            return self.linear(prefix, x);
        }
        let y = ops::conv1d(x, w, 1, padding, 1, groups)?;
        self.add_bias(y, prefix)
    }

    pub fn conv2d(&self, prefix: &str, x: &Array, stride: i32, padding: i32, groups: i32) -> Result<Array> {
        let w = self.get(&format!("{prefix}.weight"))?;
        let y = ops::conv_general(x, w, &[stride, stride][..], &[padding, padding][..], None, None, groups, None)?;
        self.add_bias(y, prefix)
    }

    pub fn rms_norm(&self, prefix: &str, x: &Array, eps: f32) -> Result<Array> {
        Ok(fast::rms_norm(x, Some(self.get(&format!("{prefix}.weight"))?), eps)?)
    }
}

/// A scalar in `like`'s dtype (Python's weakly typed float).
pub fn scalar(v: f32, like: &Array) -> Result<Array> {
    Ok(Array::from_f32(v).as_dtype(like.dtype())?)
}

type CompiledUnaryOp = Box<dyn FnMut(&Array) -> Result<Array, Exception>>;
type CompiledBinaryOp = Box<dyn for<'a> FnMut((&'a Array, &'a Array)) -> Result<Array, Exception>>;
type CompiledTernaryOp = Box<dyn for<'a> FnMut((&'a Array, &'a Array, &'a Array)) -> Result<Array, Exception>>;

thread_local! {
    // Compiled once and kept, like Python's @mx.compile: mlx_rs::nn::silu traces and compiles on every call.
    static SILU: RefCell<CompiledUnaryOp> =
        RefCell::new(Box::new(compile(|x: &Array| x.multiply(ops::sigmoid(x)?), true)));

    // Fused SwiGLU: silu(gate) * up
    static SWIGLU: RefCell<CompiledBinaryOp> = RefCell::new(Box::new(compile(
        |(gate, up): (&Array, &Array)| gate.multiply(ops::sigmoid(gate)?)?.multiply(up),
        true,
    )));

    // Fused Conformer GLU + validity mask: a * sigmoid(b) * mask
    static CONFORMER_GLU: RefCell<CompiledTernaryOp> = RefCell::new(Box::new(compile(
        |(a, b, mask): (&Array, &Array, &Array)| a.multiply(ops::sigmoid(b)?)?.multiply(mask),
        true,
    )));

    // Fused Conformer Macaron half-step residual: x + 0.5 * delta
    static HALF_STEP_RESIDUAL: RefCell<CompiledBinaryOp> = RefCell::new(Box::new(compile(
        |(x, delta): (&Array, &Array)| {
            let half = Array::from_f32(0.5).as_dtype(delta.dtype())?;
            x.add(delta.multiply(&half)?)
        },
        true,
    )));
}

/// nn.silu: compiled and shapeless, as in Python, so it runs as one fused kernel.
pub fn silu(x: &Array) -> Result<Array> {
    Ok(SILU.with(|f| f.borrow_mut()(x))?)
}

/// Compiled SwiGLU (`silu(gate) * up`), shapeless across variable sequence lengths.
pub fn swiglu(gate: &Array, up: &Array) -> Result<Array> {
    Ok(SWIGLU.with(|f| f.borrow_mut()((gate, up)))?)
}

/// Compiled Conformer GLU + validity mask (`a * sigmoid(b) * mask`), shapeless across variable sequence lengths.
pub fn conformer_glu(a: &Array, b: &Array, mask: &Array) -> Result<Array> {
    Ok(CONFORMER_GLU.with(|f| f.borrow_mut()((a, b, mask)))?)
}

/// Compiled half-step residual (`x + 0.5 * delta`), shapeless across variable sequence lengths.
pub fn half_step_residual(x: &Array, delta: &Array) -> Result<Array> {
    Ok(HALF_STEP_RESIDUAL.with(|f| f.borrow_mut()((x, delta)))?)
}

/// 1.0 for the first `n` of `total` positions, 0.0 after, shaped [1, total] in `dtype`.
fn prefix_mask(n: usize, total: i32, dtype: Dtype) -> Result<Array> {
    let v: Vec<f32> = (0..total as usize).map(|i| if i < n { 1.0 } else { 0.0 }).collect();
    Ok(Array::from_slice(&v, &[1, total]).as_dtype(dtype)?)
}

pub struct Encoder {
    l: Layers,
    c: EncoderConfig,
}

impl Encoder {
    pub fn new(ck: &Checkpoint) -> Result<Self> {
        let c = EncoderConfig::from_checkpoint(ck)?;
        let mut l = Layers::with_prefix(ck, "model.encoder.");
        for i in 0..c.layers {
            let p = format!("model.encoder.layers.{i}");
            l.fuse_projections(
                &format!("{p}.feed_forward1.gate_up_proj"),
                &[&format!("{p}.feed_forward1.gate_proj"), &format!("{p}.feed_forward1.up_proj")],
            )?;
            l.fuse_projections(
                &format!("{p}.feed_forward2.gate_up_proj"),
                &[&format!("{p}.feed_forward2.gate_proj"), &format!("{p}.feed_forward2.up_proj")],
            )?;
            l.fuse_projections(
                &format!("{p}.self_attn.qkv_proj"),
                &[
                    &format!("{p}.self_attn.q_proj"),
                    &format!("{p}.self_attn.k_proj"),
                    &format!("{p}.self_attn.v_proj"),
                ],
            )?;
            l.fold_depthwise_batchnorm(
                &format!("{p}.conv.depthwise_conv"),
                &format!("{p}.conv.norm"),
                BN_EPS,
            )?;
        }
        Ok(Self { l, c })
    }

    /// features: [1, frames, 128] in the encoder's dtype; `length` valid frames.
    /// Returns (encoded [1, T, hidden], valid length T').
    pub fn forward(&self, features: &Array, length: usize) -> Result<(Array, usize)> {
        let (mut x, length) = self.subsample(features, length)?;
        mlx_rs::transforms::async_eval([&x])?;
        let t = x.shape()[1];
        let valid: Vec<bool> = (0..t as usize).map(|i| i < length).collect();
        let attn_mask = Array::from_slice(&valid, &[1, 1, 1, t]);
        let conv_mask = prefix_mask(length, t, x.dtype())?.reshape(&[1, t, 1])?;
        for i in 0..self.c.layers {
            x = self.layer(&format!("model.encoder.layers.{i}"), &x, &attn_mask, &conv_mask)?;
            // Pipelined async eval bounds the per-layer graph without stalling CPU graph construction on GPU completion.
            mlx_rs::transforms::async_eval([&x])?;
        }
        Ok((self.l.rms_norm("model.encoder.out_norm", &x, self.c.eps)?, length))
    }

    pub fn subsample(&self, features: &Array, mut length: usize) -> Result<(Array, usize)> {
        let p = "model.encoder.subsampler";
        let t = features.shape()[1];
        let mut x = features.multiply(prefix_mask(length, t, features.dtype())?.reshape(&[1, t, 1])?)?;
        x = x.expand_dims(-1)?; // [1, T, F, 1], NHWC
        // layers: 0 conv s2, 1 silu, 2 depthwise conv s2, 3 pointwise conv, 4 silu, 5 depthwise s2, 6 pointwise, 7 silu
        let channels = self.l.get(&format!("{p}.layers.0.weight"))?.shape()[0];
        for (idx, stride, groups, kernel) in [(0, 2, 1, 3), (2, 2, channels, 3), (3, 1, 1, 1), (5, 2, channels, 3), (6, 1, 1, 1)] {
            x = self.l.conv2d(&format!("{p}.layers.{idx}"), &x, stride, kernel / 2, groups)?;
            if stride != 1 {
                length = (length - 1) / stride as usize + 1;
            }
            let t = x.shape()[1];
            x = x.multiply(prefix_mask(length, t, x.dtype())?.reshape(&[1, t, 1, 1])?)?;
            if idx != 2 && idx != 5 {
                x = silu(&x)?; // SiLU follows convs 0, 3 and 6
            }
        }
        // PyTorch's channel-major flattening per time step: [1, T, F, C] -> [1, T, C*F].
        let (t, f, ch) = (x.shape()[1], x.shape()[2], x.shape()[3]);
        x = x.transpose_axes(&[0, 1, 3, 2])?.reshape(&[1, t, ch * f])?;
        Ok((self.l.linear(&format!("{p}.linear"), &x)?, length))
    }

    pub fn layer(&self, p: &str, x: &Array, attn_mask: &Array, conv_mask: &Array) -> Result<Array> {
        let (l, eps) = (&self.l, self.c.eps);
        let ff1 = self.feed_forward(&format!("{p}.feed_forward1"), &l.rms_norm(&format!("{p}.norm_feed_forward1"), x, eps)?)?;
        let mut x = half_step_residual(x, &ff1)?;
        x = x.add(self.attention(&format!("{p}.self_attn"), &l.rms_norm(&format!("{p}.norm_self_att"), &x, eps)?, attn_mask)?)?;
        x = x.add(self.convolution(&format!("{p}.conv"), &l.rms_norm(&format!("{p}.norm_conv"), &x, eps)?, conv_mask)?)?;
        let ff2 = self.feed_forward(&format!("{p}.feed_forward2"), &l.rms_norm(&format!("{p}.norm_feed_forward2"), &x, eps)?)?;
        half_step_residual(&x, &ff2)
    }

    pub fn feed_forward(&self, p: &str, x: &Array) -> Result<Array> {
        let h = if self.l.has_weight(&format!("{p}.gate_up_proj")) {
            let gate_up = self.l.linear(&format!("{p}.gate_up_proj"), x)?;
            let parts = ops::split_equal(&gate_up, 2, -1)?;
            swiglu(&parts[0], &parts[1])?
        } else {
            let gate = self.l.linear(&format!("{p}.gate_proj"), x)?;
            let up = self.l.linear(&format!("{p}.up_proj"), x)?;
            swiglu(&gate, &up)?
        };
        self.l.linear(&format!("{p}.down_proj"), &h)
    }

    pub fn attention(&self, p: &str, x: &Array, mask: &Array) -> Result<Array> {
        let (h, eps) = (self.c.heads, self.c.eps);
        let t = x.shape()[1];
        let d = self.c.hidden / h;
        let format_heads = |y: Array, norm: Option<&str>| -> Result<Array> {
            let mut y = y.reshape(&[1, t, h, d])?;
            if let Some(n) = norm {
                y = self.l.rms_norm(&format!("{p}.{n}"), &y, eps)?;
            }
            Ok(y.transpose_axes(&[0, 2, 1, 3])?)
        };
        let (q_raw, k_raw, v_raw) = if self.l.has_weight(&format!("{p}.qkv_proj")) {
            let mut parts = ops::split_equal(&self.l.linear(&format!("{p}.qkv_proj"), x)?, 3, -1)?.into_iter();
            (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap())
        } else {
            (
                self.l.linear(&format!("{p}.q_proj"), x)?,
                self.l.linear(&format!("{p}.k_proj"), x)?,
                self.l.linear(&format!("{p}.v_proj"), x)?,
            )
        };
        let rope = |y: Array| fast::rope(y, d, false, self.c.rope_theta, 1.0, 0, None);
        let q = rope(format_heads(q_raw, Some("q_norm"))?)?;
        let k = rope(format_heads(k_raw, Some("k_norm"))?)?;
        let v = format_heads(v_raw, None)?;
        let y = fast::scaled_dot_product_attention(q, k, v, (d as f32).powf(-0.5), ScaledDotProductAttentionMask::Array(mask), None)?;
        self.l.linear(&format!("{p}.o_proj"), &y.transpose_axes(&[0, 2, 1, 3])?.reshape(&[1, t, -1])?)
    }

    pub fn convolution(&self, p: &str, x: &Array, mask: &Array) -> Result<Array> {
        let l = &self.l;
        let y = l.conv1d(&format!("{p}.pointwise_conv1"), x, 0, 1)?;
        let parts = ops::split_equal(&y, 2, -1)?;
        let mut y = conformer_glu(&parts[0], &parts[1], mask)?;
        let k = self.c.conv_kernel;
        y = l.conv1d(&format!("{p}.depthwise_conv"), &y, k / 2, self.c.hidden)?;
        let n = format!("{p}.norm");
        if l.has_weight(&n) {
            // Unfolded BatchNorm fallback, eval mode: (x - running_mean) * rsqrt(running_var + eps) * weight + bias
            let var_eps = l.get(&format!("{n}.running_var"))?.add(scalar(BN_EPS, &y)?)?;
            y = y.subtract(l.get(&format!("{n}.running_mean"))?)?.multiply(ops::rsqrt(&var_eps)?)?;
            y = l.get(&format!("{n}.weight"))?.multiply(&y)?.add(l.get(&format!("{n}.bias"))?)?;
        }
        l.conv1d(&format!("{p}.pointwise_conv2"), &silu(&y)?, 0, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlx_rs::ops::{quantize, QuantizeOptions};
    use serde_json::json;

    fn det_vec(len: usize, seed: u64, scale: f32) -> Vec<f32> {
        let mut s = seed ^ 0x9e37_79b9_7f4a_7c15;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let u = ((s >> 40) as f32) / ((1u32 << 24) as f32);
                (u * 2.0 - 1.0) * scale
            })
            .collect()
    }

    fn det_array(shape: &[i32], seed: u64, scale: f32, dtype: Dtype) -> Result<Array> {
        let n: usize = shape.iter().map(|&d| d as usize).product();
        Ok(Array::from_slice(&det_vec(n, seed, scale), shape).as_dtype(dtype)?)
    }

    fn max_and_mean_abs_diff(a: &Array, b: &Array) -> Result<(f32, f32)> {
        let a = a.as_dtype(Dtype::Float32)?.contiguous()?;
        let b = b.as_dtype(Dtype::Float32)?.contiguous()?;
        mlx_rs::transforms::eval([&a, &b])?;
        assert_eq!(a.shape(), b.shape());
        let (sa, sb) = (a.as_slice::<f32>(), b.as_slice::<f32>());
        let mut max = 0f32;
        let mut sum = 0f32;
        for (&x, &y) in sa.iter().zip(sb.iter()) {
            let d = (x - y).abs();
            if d > max {
                max = d;
            }
            sum += d;
        }
        Ok((max, sum / sa.len().max(1) as f32))
    }

    fn insert_linear(
        weights: &mut HashMap<String, Array>,
        prefix: &str,
        out_dim: i32,
        in_dim: i32,
        seed: u64,
        dtype: Dtype,
        quant: Option<(i32, i32)>,
        with_bias: bool,
    ) -> Result<()> {
        let w = det_array(&[out_dim, in_dim], seed, 0.25, dtype)?;
        if let Some((bits, group_size)) = quant {
            let (qw, qs, qb) = quantize(&w, QuantizeOptions { group_size: Some(group_size), bits: Some(bits), ..Default::default() })?;
            weights.insert(format!("{prefix}.weight"), qw);
            weights.insert(format!("{prefix}.scales"), qs);
            weights.insert(format!("{prefix}.biases"), qb.unwrap());
        } else {
            weights.insert(format!("{prefix}.weight"), w);
        }
        if with_bias {
            weights.insert(format!("{prefix}.bias"), det_array(&[out_dim], seed + 1000, 0.1, dtype)?);
        }
        Ok(())
    }

    #[test]
    fn mixed_precision_pointwise_conv() -> Result<()> {
        let ck = Checkpoint {
            config: json!({"quantization": {
                "bits": 4, "group_size": 64, "pw": {"bits": 2, "group_size": 32}
            }}),
            weights: HashMap::from([
                // Each two-bit code is 1, so each weight is 1 * 2 - 1.
                ("pw.weight".into(), Array::from_slice(&[0x55555555u32; 2], &[1, 2])),
                ("pw.scales".into(), Array::from_slice(&[2f32], &[1, 1])),
                ("pw.biases".into(), Array::from_slice(&[-1f32], &[1, 1])),
                ("pw.bias".into(), Array::from_slice(&[3f32], &[1])),
            ]),
        };
        let layers = Layers::new(&ck);
        assert_eq!(layers.quant_for("other").bits, Some(4));
        assert_eq!(layers.quant_for("other").group_size, Some(64));
        let x = Array::from_slice(&[1f32; 64], &[1, 2, 32]);
        let y = layers.conv1d("pw", &x, 0, 1)?;
        assert_eq!(y.shape(), &[1, 2, 1]);
        assert_eq!(y.as_slice::<f32>(), &[35., 35.]);
        assert!(layers.conv1d("pw", &x, 1, 1).is_err());
        Ok(())
    }

    #[test]
    fn folded_batchnorm_matches_unfused_with_and_without_conv_bias() -> Result<()> {
        let hidden = 16;
        let k = 5;
        for dtype in [Dtype::Float32, Dtype::Bfloat16] {
            for with_conv_bias in [false, true] {
                let mut weights = HashMap::new();
                let p = "model.encoder.layers.0.conv";
                weights.insert(format!("{p}.pointwise_conv1.weight"), det_array(&[hidden * 2, 1, hidden], 1, 0.2, dtype)?);
                weights.insert(format!("{p}.pointwise_conv2.weight"), det_array(&[hidden, 1, hidden], 2, 0.2, dtype)?);
                weights.insert(format!("{p}.depthwise_conv.weight"), det_array(&[hidden, k, 1], 3, 0.3, dtype)?);
                if with_conv_bias {
                    weights.insert(format!("{p}.depthwise_conv.bias"), det_array(&[hidden], 4, 0.2, dtype)?);
                }
                weights.insert(format!("{p}.norm.weight"), det_array(&[hidden], 5, 1.2, dtype)?);
                weights.insert(format!("{p}.norm.bias"), det_array(&[hidden], 6, 0.3, dtype)?);
                weights.insert(format!("{p}.norm.running_mean"), det_array(&[hidden], 7, 0.4, dtype)?);
                let var: Vec<f32> = det_vec(hidden as usize, 8, 1.0).into_iter().map(|v| v.abs() + 0.05).collect();
                weights.insert(format!("{p}.norm.running_var"), Array::from_slice(&var, &[hidden]).as_dtype(dtype)?);

                let ck = Checkpoint {
                    config: json!({"encoder_config": {
                        "hidden_size": hidden, "num_hidden_layers": 1, "num_attention_heads": 2,
                        "rms_norm_eps": 1e-5, "rope_parameters": {"rope_theta": 10000.0}, "conv_kernel_size": k
                    }}),
                    weights,
                };
                let c = EncoderConfig::from_checkpoint(&ck)?;
                let unfused = Encoder { l: Layers::new(&ck), c };
                let folded = Encoder::new(&ck)?;

                // Verify BatchNorm tensors were dropped after folding.
                for suffix in ["weight", "bias", "running_mean", "running_var"] {
                    assert!(!folded.l.weights.contains_key(&format!("{p}.norm.{suffix}")));
                }
                assert!(folded.l.weights.contains_key(&format!("{p}.depthwise_conv.bias")));

                let x = det_array(&[1, 13, hidden], 9, 1.0, dtype)?;
                let mask = prefix_mask(10, 13, dtype)?.reshape(&[1, 13, 1])?;
                let y_ref = unfused.convolution(p, &x, &mask)?;
                let y_opt = folded.convolution(p, &x, &mask)?;
                let (max_diff, mean_diff) = max_and_mean_abs_diff(&y_ref, &y_opt)?;
                let tol = if dtype == Dtype::Float32 { 1e-5 } else { 2e-2 };
                assert!(max_diff <= tol, "dtype={dtype:?} bias={with_conv_bias} max={max_diff} mean={mean_diff}");
            }
        }
        Ok(())
    }

    #[test]
    fn fused_projections_match_unfused_dense_and_quantized() -> Result<()> {
        let hidden = 64;
        let inter = 128;
        let cases: &[(&str, Dtype, Option<(i32, i32)>, Option<(i32, i32)>, bool)] = &[
            ("dense-no-bias", Dtype::Float32, None, None, false),
            ("dense-bias", Dtype::Float32, None, None, true),
            ("q4-default", Dtype::Bfloat16, Some((4, 64)), None, false),
            ("q3-default", Dtype::Bfloat16, Some((3, 64)), None, true),
            ("q3-override-on-q4", Dtype::Bfloat16, Some((4, 64)), Some((3, 64)), false),
        ];

        for &(label, dtype, default_q, override_q, with_bias) in cases {
            let active_q = override_q.or(default_q);
            let mut weights = HashMap::new();
            let ff = "model.encoder.layers.0.feed_forward1";
            let attn = "model.encoder.layers.0.self_attn";
            insert_linear(&mut weights, &format!("{ff}.gate_proj"), inter, hidden, 10, dtype, active_q, with_bias)?;
            insert_linear(&mut weights, &format!("{ff}.up_proj"), inter, hidden, 11, dtype, active_q, with_bias)?;
            insert_linear(&mut weights, &format!("{ff}.down_proj"), hidden, inter, 12, dtype, active_q, with_bias)?;
            insert_linear(&mut weights, &format!("{attn}.q_proj"), hidden, hidden, 13, dtype, active_q, with_bias)?;
            insert_linear(&mut weights, &format!("{attn}.k_proj"), hidden, hidden, 14, dtype, active_q, with_bias)?;
            insert_linear(&mut weights, &format!("{attn}.v_proj"), hidden, hidden, 15, dtype, active_q, with_bias)?;
            insert_linear(&mut weights, &format!("{attn}.o_proj"), hidden, hidden, 16, dtype, active_q, with_bias)?;
            weights.insert(format!("{attn}.q_norm.weight"), det_array(&[hidden / 2], 17, 1.0, dtype)?);
            weights.insert(format!("{attn}.k_norm.weight"), det_array(&[hidden / 2], 18, 1.0, dtype)?);

            let mut quant_cfg = serde_json::Map::new();
            if let Some((b, g)) = default_q {
                quant_cfg.insert("bits".into(), json!(b));
                quant_cfg.insert("group_size".into(), json!(g));
            }
            if let Some((b, g)) = override_q {
                for name in [
                    format!("{ff}.gate_proj"), format!("{ff}.up_proj"), format!("{ff}.down_proj"),
                    format!("{attn}.q_proj"), format!("{attn}.k_proj"), format!("{attn}.v_proj"), format!("{attn}.o_proj"),
                ] {
                    quant_cfg.insert(name, json!({"bits": b, "group_size": g}));
                }
            }
            let ck = Checkpoint {
                config: json!({
                    "quantization": quant_cfg,
                    "encoder_config": {
                        "hidden_size": hidden, "num_hidden_layers": 1, "num_attention_heads": 2,
                        "rms_norm_eps": 1e-5, "rope_parameters": {"rope_theta": 10000.0}, "conv_kernel_size": 3
                    }
                }),
                weights,
            };

            let unfused = Encoder { l: Layers::new(&ck), c: EncoderConfig::from_checkpoint(&ck)? };
            let fused = Encoder::new(&ck)?;

            // Unfused source tensors must be dropped; fused tensors must exist.
            assert!(fused.l.has_weight(&format!("{ff}.gate_up_proj")), "{label}");
            assert!(fused.l.has_weight(&format!("{attn}.qkv_proj")), "{label}");
            for gone in [
                format!("{ff}.gate_proj.weight"), format!("{ff}.gate_proj.scales"), format!("{ff}.gate_proj.biases"),
                format!("{ff}.up_proj.weight"), format!("{ff}.up_proj.scales"), format!("{ff}.up_proj.biases"),
                format!("{attn}.q_proj.weight"), format!("{attn}.k_proj.weight"), format!("{attn}.v_proj.weight"),
            ] {
                assert!(!fused.l.weights.contains_key(&gone), "{label}: {gone} should be dropped");
            }

            let x = det_array(&[1, 9, hidden], 20, 0.8, dtype)?;
            let mask = Array::from_slice(&[true, true, true, true, true, true, true, false, false], &[1, 1, 1, 9]);
            let (ff_max, _) = max_and_mean_abs_diff(&unfused.feed_forward(ff, &x)?, &fused.feed_forward(ff, &x)?)?;
            let (attn_max, _) = max_and_mean_abs_diff(&unfused.attention(attn, &x, &mask)?, &fused.attention(attn, &x, &mask)?)?;
            let tol = if dtype == Dtype::Float32 { 1e-5 } else { 2e-2 };
            assert!(ff_max <= tol, "{label}: ff_max={ff_max}");
            assert!(attn_max <= tol, "{label}: attn_max={attn_max}");
        }
        Ok(())
    }

    #[test]
    fn mixed_quantization_falls_back_cleanly_without_fusing() -> Result<()> {
        let hidden = 64;
        let mut weights = HashMap::new();
        let ff = "model.encoder.layers.0.feed_forward1";
        let attn = "model.encoder.layers.0.self_attn";
        // gate_proj is quantized (4-bit), up_proj is dense bf16 -> must NOT fuse.
        insert_linear(&mut weights, &format!("{ff}.gate_proj"), hidden, hidden, 30, Dtype::Bfloat16, Some((4, 64)), false)?;
        insert_linear(&mut weights, &format!("{ff}.up_proj"), hidden, hidden, 31, Dtype::Bfloat16, None, false)?;
        insert_linear(&mut weights, &format!("{ff}.down_proj"), hidden, hidden, 32, Dtype::Bfloat16, Some((4, 64)), false)?;
        // q_proj is 4-bit, k_proj and v_proj are 3-bit -> must NOT fuse.
        insert_linear(&mut weights, &format!("{attn}.q_proj"), hidden, hidden, 33, Dtype::Bfloat16, Some((4, 64)), false)?;
        insert_linear(&mut weights, &format!("{attn}.k_proj"), hidden, hidden, 34, Dtype::Bfloat16, Some((3, 64)), false)?;
        insert_linear(&mut weights, &format!("{attn}.v_proj"), hidden, hidden, 35, Dtype::Bfloat16, Some((3, 64)), false)?;
        insert_linear(&mut weights, &format!("{attn}.o_proj"), hidden, hidden, 36, Dtype::Bfloat16, Some((4, 64)), false)?;
        weights.insert(format!("{attn}.q_norm.weight"), det_array(&[hidden / 2], 37, 1.0, Dtype::Bfloat16)?);
        weights.insert(format!("{attn}.k_norm.weight"), det_array(&[hidden / 2], 38, 1.0, Dtype::Bfloat16)?);

        let ck = Checkpoint {
            config: json!({
                "quantization": {
                    "bits": 4, "group_size": 64,
                    format!("{attn}.k_proj"): {"bits": 3, "group_size": 64},
                    format!("{attn}.v_proj"): {"bits": 3, "group_size": 64},
                },
                "encoder_config": {
                    "hidden_size": hidden, "num_hidden_layers": 1, "num_attention_heads": 2,
                    "rms_norm_eps": 1e-5, "rope_parameters": {"rope_theta": 10000.0}, "conv_kernel_size": 3
                }
            }),
            weights,
        };
        let unfused = Encoder { l: Layers::new(&ck), c: EncoderConfig::from_checkpoint(&ck)? };
        let enc = Encoder::new(&ck)?;

        assert!(!enc.l.has_weight(&format!("{ff}.gate_up_proj")));
        assert!(!enc.l.has_weight(&format!("{attn}.qkv_proj")));
        assert!(enc.l.has_weight(&format!("{ff}.gate_proj")));
        assert!(enc.l.has_weight(&format!("{attn}.q_proj")));

        let x = det_array(&[1, 7, hidden], 39, 0.7, Dtype::Bfloat16)?;
        let mask = Array::from_slice(&[true; 7], &[1, 1, 1, 7]);
        let (ff_max, _) = max_and_mean_abs_diff(&unfused.feed_forward(ff, &x)?, &enc.feed_forward(ff, &x)?)?;
        let (attn_max, _) = max_and_mean_abs_diff(&unfused.attention(attn, &x, &mask)?, &enc.attention(attn, &x, &mask)?)?;
        assert!(ff_max <= 1e-5, "ff_max={ff_max}");
        assert!(attn_max <= 1e-5, "attn_max={attn_max}");
        Ok(())
    }

    #[test]
    fn compiled_ops_match_unfused_across_shapes_and_dtypes() -> Result<()> {
        for dtype in [Dtype::Float32, Dtype::Bfloat16] {
            let tol = if dtype == Dtype::Float32 { 1e-6 } else { 1e-2 };
            for &t in &[3, 11, 29] {
                let a = det_array(&[1, t, 32], 40 + t as u64, 1.5, dtype)?;
                let b = det_array(&[1, t, 32], 50 + t as u64, 1.5, dtype)?;
                let mask = prefix_mask((t as usize).saturating_sub(2), t, dtype)?.reshape(&[1, t, 1])?;

                let sw_got = swiglu(&a, &b)?;
                let sw_want = a.multiply(ops::sigmoid(&a)?)?.multiply(&b)?;
                assert!(max_and_mean_abs_diff(&sw_got, &sw_want)?.0 <= tol);

                let glu_got = conformer_glu(&a, &b, &mask)?;
                let glu_want = a.multiply(ops::sigmoid(&b)?)?.multiply(&mask)?;
                assert!(max_and_mean_abs_diff(&glu_got, &glu_want)?.0 <= tol);

                let half = scalar(0.5, &a)?;
                let res_got = half_step_residual(&a, &b)?;
                let res_want = a.add(b.multiply(&half)?)?;
                assert!(max_and_mean_abs_diff(&res_got, &res_want)?.0 <= tol);
            }
        }
        Ok(())
    }

    #[test]
    fn encoder_end_to_end_optimized_matches_unoptimized_reference() -> Result<()> {
        let hidden = 64;
        let inter = 128;
        let heads = 2;
        let k = 5;
        let ch = 8;
        let sub_linear_in = ch * 16; // 128 mel bins / 2 / 2 / 2 = 16 freq bins

        for (label, dtype, quant) in [
            ("dense-f32", Dtype::Float32, None),
            ("q3-bf16", Dtype::Bfloat16, Some((3, 64))),
        ] {
            let mut weights = HashMap::new();
            // Subsampler: layers 0 (1->ch), 2 (dw ch), 3 (ch->ch), 5 (dw ch), 6 (ch->ch), linear
            let sp = "model.encoder.subsampler";
            weights.insert(format!("{sp}.layers.0.weight"), det_array(&[ch, 3, 3, 1], 100, 0.2, dtype)?);
            weights.insert(format!("{sp}.layers.2.weight"), det_array(&[ch, 3, 3, 1], 101, 0.2, dtype)?);
            weights.insert(format!("{sp}.layers.3.weight"), det_array(&[ch, 1, 1, ch], 102, 0.2, dtype)?);
            weights.insert(format!("{sp}.layers.5.weight"), det_array(&[ch, 3, 3, 1], 103, 0.2, dtype)?);
            weights.insert(format!("{sp}.layers.6.weight"), det_array(&[ch, 1, 1, ch], 104, 0.2, dtype)?);
            insert_linear(&mut weights, &format!("{sp}.linear"), hidden, sub_linear_in, 105, dtype, quant, true)?;
            weights.insert("model.encoder.out_norm.weight".into(), det_array(&[hidden], 106, 1.0, dtype)?);
            // Unrelated decoder tensor to prove Encoder::new does not retain decoder weights.
            weights.insert("model.decoder.dummy.weight".into(), det_array(&[4], 107, 1.0, dtype)?);

            for layer in 0..2 {
                let p = format!("model.encoder.layers.{layer}");
                let base = 200 + layer as u64 * 50;
                for (j, norm) in ["norm_feed_forward1", "norm_self_att", "norm_conv", "norm_feed_forward2"].iter().enumerate() {
                    weights.insert(format!("{p}.{norm}.weight"), det_array(&[hidden], base + j as u64, 1.0, dtype)?);
                }
                for (j, ff) in ["feed_forward1", "feed_forward2"].iter().enumerate() {
                    insert_linear(&mut weights, &format!("{p}.{ff}.gate_proj"), inter, hidden, base + 10 + j as u64 * 3, dtype, quant, false)?;
                    insert_linear(&mut weights, &format!("{p}.{ff}.up_proj"), inter, hidden, base + 11 + j as u64 * 3, dtype, quant, false)?;
                    insert_linear(&mut weights, &format!("{p}.{ff}.down_proj"), hidden, inter, base + 12 + j as u64 * 3, dtype, quant, false)?;
                }
                insert_linear(&mut weights, &format!("{p}.self_attn.q_proj"), hidden, hidden, base + 20, dtype, quant, false)?;
                insert_linear(&mut weights, &format!("{p}.self_attn.k_proj"), hidden, hidden, base + 21, dtype, quant, false)?;
                insert_linear(&mut weights, &format!("{p}.self_attn.v_proj"), hidden, hidden, base + 22, dtype, quant, false)?;
                insert_linear(&mut weights, &format!("{p}.self_attn.o_proj"), hidden, hidden, base + 23, dtype, quant, false)?;
                weights.insert(format!("{p}.self_attn.q_norm.weight"), det_array(&[hidden / heads], base + 24, 1.0, dtype)?);
                weights.insert(format!("{p}.self_attn.k_norm.weight"), det_array(&[hidden / heads], base + 25, 1.0, dtype)?);

                weights.insert(format!("{p}.conv.pointwise_conv1.weight"), det_array(&[hidden * 2, 1, hidden], base + 30, 0.2, dtype)?);
                weights.insert(format!("{p}.conv.depthwise_conv.weight"), det_array(&[hidden, k, 1], base + 31, 0.25, dtype)?);
                weights.insert(format!("{p}.conv.norm.weight"), det_array(&[hidden], base + 32, 1.0, dtype)?);
                weights.insert(format!("{p}.conv.norm.bias"), det_array(&[hidden], base + 33, 0.1, dtype)?);
                weights.insert(format!("{p}.conv.norm.running_mean"), det_array(&[hidden], base + 34, 0.2, dtype)?);
                let var: Vec<f32> = det_vec(hidden as usize, base + 35, 0.8).into_iter().map(|v| v.abs() + 0.1).collect();
                weights.insert(format!("{p}.conv.norm.running_var"), Array::from_slice(&var, &[hidden]).as_dtype(dtype)?);
                weights.insert(format!("{p}.conv.pointwise_conv2.weight"), det_array(&[hidden, 1, hidden], base + 36, 0.2, dtype)?);
            }

            let mut quant_cfg = serde_json::Map::new();
            if let Some((b, g)) = quant {
                quant_cfg.insert("bits".into(), json!(b));
                quant_cfg.insert("group_size".into(), json!(g));
            }
            let ck = Checkpoint {
                config: json!({
                    "quantization": quant_cfg,
                    "encoder_config": {
                        "hidden_size": hidden, "num_hidden_layers": 2, "num_attention_heads": heads,
                        "rms_norm_eps": 1e-5, "rope_parameters": {"rope_theta": 10000.0}, "conv_kernel_size": k
                    }
                }),
                weights,
            };

            let reference = Encoder { l: Layers::new(&ck), c: EncoderConfig::from_checkpoint(&ck)? };
            let optimized = Encoder::new(&ck)?;

            assert!(!optimized.l.weights.contains_key("model.decoder.dummy.weight"));
            for layer in 0..2 {
                let p = format!("model.encoder.layers.{layer}");
                assert!(optimized.l.has_weight(&format!("{p}.feed_forward1.gate_up_proj")));
                assert!(optimized.l.has_weight(&format!("{p}.feed_forward2.gate_up_proj")));
                assert!(optimized.l.has_weight(&format!("{p}.self_attn.qkv_proj")));
                assert!(!optimized.l.has_weight(&format!("{p}.conv.norm")));
                assert!(!optimized.l.has_weight(&format!("{p}.self_attn.q_proj")));
                assert!(!optimized.l.has_weight(&format!("{p}.feed_forward1.gate_proj")));
            }

            for (frames, valid) in [(33i32, 27usize), (49, 41)] {
                let features = det_array(&[1, frames, 128], 500 + frames as u64, 0.5, dtype)?;
                // Reference forward with synchronous eval per layer on unfused/unfolded weights.
                let (mut x_ref, len_ref) = reference.subsample(&features, valid)?;
                let t = x_ref.shape()[1];
                let attn_mask = Array::from_slice(&(0..t as usize).map(|i| i < len_ref).collect::<Vec<_>>(), &[1, 1, 1, t]);
                let conv_mask = prefix_mask(len_ref, t, x_ref.dtype())?.reshape(&[1, t, 1])?;
                for i in 0..reference.c.layers {
                    x_ref = reference.layer(&format!("model.encoder.layers.{i}"), &x_ref, &attn_mask, &conv_mask)?;
                    x_ref.eval()?;
                }
                let y_ref = reference.l.rms_norm("model.encoder.out_norm", &x_ref, reference.c.eps)?;

                let (y_opt, len_opt) = optimized.forward(&features, valid)?;
                assert_eq!(len_opt, len_ref);
                let (max_diff, mean_diff) = max_and_mean_abs_diff(&y_ref, &y_opt)?;
                let (max_tol, mean_tol) = if dtype == Dtype::Float32 { (1e-4, 2e-5) } else { (5e-2, 5e-3) };
                assert!(
                    max_diff <= max_tol && mean_diff <= mean_tol,
                    "{label} frames={frames}: max_diff={max_diff} mean_diff={mean_diff}"
                );
            }
        }
        Ok(())
    }
}
