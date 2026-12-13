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

impl Layers {
    pub fn new(ck: &Checkpoint) -> Self {
        let (bits, group) = ck.quantization().unwrap_or((4, 64));
        let mut overrides = HashMap::new();
        if let Some(q) = ck.config.get("quantization").and_then(|q| q.as_object()) {
            for (k, v) in q {
                if let (Some(b), Some(g)) = (v.get("bits").and_then(|x| x.as_i64()), v.get("group_size").and_then(|x| x.as_i64())) {
                    overrides.insert(k.clone(), quant_options(b as i32, g as i32));
                }
            }
        }
        Self { weights: ck.weights.clone(), quant: quant_options(bits, group), overrides }
    }

    /// Quantization of the layer at `prefix`: its own entry, else the checkpoint default.
    pub fn quant_for(&self, prefix: &str) -> QuantizedMatmulOptions {
        self.overrides.get(prefix).copied().unwrap_or(self.quant)
    }

    pub fn get(&self, name: &str) -> Result<&Array> {
        self.weights.get(name).with_context(|| format!("missing weight {name}"))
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

thread_local! {
    // Compiled once and kept, like Python's @mx.compile: mlx_rs::nn::silu traces and compiles on every call.
    static SILU: RefCell<CompiledUnaryOp> =
        RefCell::new(Box::new(compile(|x: &Array| x.multiply(ops::sigmoid(x)?), true)));
}

/// nn.silu: compiled and shapeless, as in Python, so it runs as one fused kernel.
pub fn silu(x: &Array) -> Result<Array> {
    Ok(SILU.with(|f| f.borrow_mut()(x))?)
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
        Ok(Self { l: Layers::new(ck), c: EncoderConfig::from_checkpoint(ck)? })
    }

    /// features: [1, frames, 128] in the encoder's dtype; `length` valid frames.
    /// Returns (encoded [1, T, hidden], valid length T').
    pub fn forward(&self, features: &Array, length: usize) -> Result<(Array, usize)> {
        let (mut x, length) = self.subsample(features, length)?;
        let t = x.shape()[1];
        let valid: Vec<bool> = (0..t as usize).map(|i| i < length).collect();
        let attn_mask = Array::from_slice(&valid, &[1, 1, 1, t]);
        let conv_mask = prefix_mask(length, t, x.dtype())?.reshape(&[1, t, 1])?;
        for i in 0..self.c.layers {
            x = self.layer(&format!("model.encoder.layers.{i}"), &x, &attn_mask, &conv_mask)?;
            x.eval()?; // as Python: keeps the graph per layer small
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
        let half = scalar(0.5, x)?;
        let mut x = x.add(self.feed_forward(&format!("{p}.feed_forward1"), &l.rms_norm(&format!("{p}.norm_feed_forward1"), x, eps)?)?.multiply(&half)?)?;
        x = x.add(self.attention(&format!("{p}.self_attn"), &l.rms_norm(&format!("{p}.norm_self_att"), &x, eps)?, attn_mask)?)?;
        x = x.add(self.convolution(&format!("{p}.conv"), &l.rms_norm(&format!("{p}.norm_conv"), &x, eps)?, conv_mask)?)?;
        Ok(x.add(self.feed_forward(&format!("{p}.feed_forward2"), &l.rms_norm(&format!("{p}.norm_feed_forward2"), &x, eps)?)?.multiply(&half)?)?)
    }

    pub fn feed_forward(&self, p: &str, x: &Array) -> Result<Array> {
        let gate = silu(&self.l.linear(&format!("{p}.gate_proj"), x)?)?;
        let h = gate.multiply(self.l.linear(&format!("{p}.up_proj"), x)?)?;
        self.l.linear(&format!("{p}.down_proj"), &h)
    }

    pub fn attention(&self, p: &str, x: &Array, mask: &Array) -> Result<Array> {
        let (h, eps) = (self.c.heads, self.c.eps);
        let t = x.shape()[1];
        let d = self.c.hidden / h;
        let heads = |name: &str, norm: Option<&str>| -> Result<Array> {
            let mut y = self.l.linear(&format!("{p}.{name}"), x)?.reshape(&[1, t, h, d])?;
            if let Some(n) = norm {
                y = self.l.rms_norm(&format!("{p}.{n}"), &y, eps)?;
            }
            Ok(y.transpose_axes(&[0, 2, 1, 3])?)
        };
        let rope = |y: Array| fast::rope(y, d, false, self.c.rope_theta, 1.0, 0, None);
        let q = rope(heads("q_proj", Some("q_norm"))?)?;
        let k = rope(heads("k_proj", Some("k_norm"))?)?;
        let v = heads("v_proj", None)?;
        let y = fast::scaled_dot_product_attention(q, k, v, (d as f32).powf(-0.5), ScaledDotProductAttentionMask::Array(mask), None)?;
        self.l.linear(&format!("{p}.o_proj"), &y.transpose_axes(&[0, 2, 1, 3])?.reshape(&[1, t, -1])?)
    }

    pub fn convolution(&self, p: &str, x: &Array, mask: &Array) -> Result<Array> {
        let l = &self.l;
        let y = l.conv1d(&format!("{p}.pointwise_conv1"), x, 0, 1)?;
        let parts = ops::split_equal(&y, 2, -1)?;
        let mut y = parts[0].multiply(ops::sigmoid(&parts[1])?)?.multiply(mask)?;
        let k = self.c.conv_kernel;
        y = l.conv1d(&format!("{p}.depthwise_conv"), &y, k / 2, self.c.hidden)?;
        // BatchNorm, eval mode: (x - running_mean) * rsqrt(running_var + eps) * weight + bias
        let n = format!("{p}.norm");
        let var_eps = l.get(&format!("{n}.running_var"))?.add(scalar(1e-5, &y)?)?;
        y = y.subtract(l.get(&format!("{n}.running_mean"))?)?.multiply(ops::rsqrt(&var_eps)?)?;
        y = l.get(&format!("{n}.weight"))?.multiply(&y)?.add(l.get(&format!("{n}.bias"))?)?;
        l.conv1d(&format!("{p}.pointwise_conv2"), &silu(&y)?, 0, 1)
    }
}

#[test]
fn mixed_precision_pointwise_conv() -> Result<()> {
    let ck = Checkpoint {
        config: serde_json::json!({"quantization": {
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
