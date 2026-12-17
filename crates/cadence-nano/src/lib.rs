//! Rust MLX runtime for Cohere Transcribe 2.0 Nano (4-bit), ported from mlx-audio's `cohere_asr_v2`.
//! Milestones and parity rules: docs/plan.md, "Rust runtime for Nano q4".

pub mod bias;
pub mod decoder;
pub mod encoder;
pub mod frontend;
pub mod model;

use std::collections::HashMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use mlx_rs::{Array, Dtype};

/// `config.json` of an MLX checkpoint, kept as JSON: the port reads fields as it needs them.
pub struct Checkpoint {
    pub config: serde_json::Value,
    pub weights: HashMap<String, Array>,
}

impl Checkpoint {
    /// Loads `config.json` and every `*.safetensors` file in `dir`, with names as stored
    /// (the converted checkpoint already uses mlx-audio's parameter names; checked by the weights test).
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let config: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.join("config.json")).with_context(|| format!("reading {}/config.json", dir.display()))?,
        )?;
        let mut weights = HashMap::new();
        let mut files: Vec<_> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "safetensors"))
            .collect();
        files.sort();
        if files.is_empty() {
            bail!("no .safetensors files in {}", dir.display());
        }
        for f in files {
            let part = Array::load_safetensors(&f).with_context(|| format!("loading {}", f.display()))?;
            weights.extend(part);
        }
        Ok(Self { config, weights })
    }

    /// (bits, group_size) of the affine quantization, if the checkpoint is quantized.
    pub fn quantization(&self) -> Option<(i32, i32)> {
        let q = self.config.get("quantization")?;
        Some((q.get("bits")?.as_i64()? as i32, q.get("group_size")?.as_i64()? as i32))
    }
}

/// Dtype name as mlx-audio's Python side prints it (`str(dtype)` without the `mlx.core.` prefix).
pub fn dtype_name(d: Dtype) -> &'static str {
    match d {
        Dtype::Bool => "bool",
        Dtype::Uint8 => "uint8",
        Dtype::Uint16 => "uint16",
        Dtype::Uint32 => "uint32",
        Dtype::Uint64 => "uint64",
        Dtype::Int8 => "int8",
        Dtype::Int16 => "int16",
        Dtype::Int32 => "int32",
        Dtype::Int64 => "int64",
        Dtype::Float16 => "float16",
        Dtype::Float32 => "float32",
        Dtype::Float64 => "float64",
        Dtype::Bfloat16 => "bfloat16",
        Dtype::Complex64 => "complex64",
    }
}
