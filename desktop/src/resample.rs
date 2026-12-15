use anyhow::Result;
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};

pub const SR: u32 = 16_000;

/// Streaming mono resampler to 16 kHz. Pass-through when `rate == SR`.
pub struct StreamResampler {
    resampler: Option<Fft<f32>>,
    pending: Vec<f32>,
    in_buf: [Vec<f32>; 1],
    out_buf: [Vec<f32>; 1],
    total_in: usize,
    total_out: usize,
    delay_left: usize,
    ratio: f64,
}

impl StreamResampler {
    pub fn new(rate: u32) -> Result<Self> {
        if rate == SR {
            return Ok(Self {
                resampler: None,
                pending: Vec::new(),
                in_buf: [Vec::new()],
                out_buf: [Vec::new()],
                total_in: 0,
                total_out: 0,
                delay_left: 0,
                ratio: 1.0,
            });
        }
        let r = Fft::<f32>::new(rate as usize, SR as usize, 1024, 1, FixedSync::Input)?;
        let delay_left = r.output_delay();
        let ratio = r.resample_ratio();
        let in_buf = [vec![0.0f32; r.input_frames_max()]];
        let out_buf = [vec![0.0f32; r.output_frames_max()]];
        Ok(Self {
            resampler: Some(r),
            pending: Vec::with_capacity(in_buf[0].len() * 2),
            in_buf,
            out_buf,
            total_in: 0,
            total_out: 0,
            delay_left,
            ratio,
        })
    }

    pub fn push(&mut self, chunk: &[f32]) -> Result<Vec<f32>> {
        let mut out = Vec::new();
        self.push_into(chunk, &mut out)?;
        Ok(out)
    }

    /// Resamples `chunk` into `out` (cleared first), reusing internal pre-allocated rubato buffers.
    pub fn push_into(&mut self, chunk: &[f32], out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        if chunk.is_empty() {
            return Ok(());
        }
        self.total_in += chunk.len();
        let Some(r) = self.resampler.as_mut() else {
            out.extend_from_slice(chunk);
            return Ok(());
        };
        self.pending.extend_from_slice(chunk);
        let out_max = self.out_buf[0].len();
        while self.pending.len() >= r.input_frames_next() {
            let n = r.input_frames_next();
            debug_assert!(n <= self.in_buf[0].len());
            self.in_buf[0][..n].copy_from_slice(&self.pending[..n]);
            let in_adapter = SequentialSliceOfVecs::new(&self.in_buf, 1, n)?;
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, out_max)?;
            let (_, nbr_out) = r.process_into_buffer(&in_adapter, &mut out_adapter, None)?;
            self.pending.drain(..n);
            push_trimmed(&self.out_buf[0][..nbr_out], &mut self.delay_left, &mut self.total_out, out);
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<f32>> {
        let Some(mut r) = self.resampler.take() else {
            return Ok(Vec::new());
        };
        let expected_out = (self.ratio * self.total_in as f64).ceil() as usize;
        let mut out = Vec::new();
        let out_max = self.out_buf[0].len();
        if !self.pending.is_empty() {
            let n = self.pending.len();
            let buf_len = r.input_frames_max().max(n);
            let mut input_vec = std::mem::take(&mut self.pending);
            input_vec.resize(buf_len, 0.0);
            let input = [input_vec];
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, out_max)?;
            let indexing = Indexing { input_offset: 0, output_offset: 0, active_channels_mask: None, partial_len: Some(n) };
            let (_, nbr_out) = r.process_into_buffer(&SequentialSliceOfVecs::new(&input, 1, buf_len)?, &mut out_adapter, Some(&indexing))?;
            push_trimmed(&self.out_buf[0][..nbr_out], &mut self.delay_left, &mut self.total_out, &mut out);
        }
        let in_max = r.input_frames_max();
        if self.in_buf[0].len() < in_max {
            self.in_buf[0].resize(in_max, 0.0);
        } else {
            self.in_buf[0][..in_max].fill(0.0);
        }
        while self.total_out < expected_out {
            let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, out_max)?;
            let indexing = Indexing { input_offset: 0, output_offset: 0, active_channels_mask: None, partial_len: Some(0) };
            let (_, nbr_out) = r.process_into_buffer(&SequentialSliceOfVecs::new(&self.in_buf, 1, in_max)?, &mut out_adapter, Some(&indexing))?;
            if nbr_out == 0 {
                break;
            }
            push_trimmed(&self.out_buf[0][..nbr_out], &mut self.delay_left, &mut self.total_out, &mut out);
        }
        let excess = self.total_out.saturating_sub(expected_out);
        if excess > 0 && out.len() >= excess {
            out.truncate(out.len() - excess);
        }
        Ok(out)
    }
}

fn push_trimmed(samples: &[f32], delay_left: &mut usize, total_out: &mut usize, dst: &mut Vec<f32>) {
    let skip = (*delay_left).min(samples.len());
    *delay_left -= skip;
    let valid = &samples[skip..];
    *total_out += valid.len();
    dst.extend_from_slice(valid);
}

pub fn resample(audio: Vec<f32>, rate: u32) -> Result<Vec<f32>> {
    if rate == SR || audio.is_empty() {
        return Ok(audio);
    }
    let len = audio.len();
    let mut r = Fft::<f32>::new(rate as usize, SR as usize, 1024, 1, FixedSync::Input)?;
    let input = [audio];
    let out = r.process_all(&SequentialSliceOfVecs::new(&input, 1, len)?, len, None)?;
    Ok(out.take_data())
}
