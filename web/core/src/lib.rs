//! Browser bindings. Native capture, platform clocks, file IO and ORT are provided by the browser.
use wasm_bindgen::prelude::*;

#[allow(dead_code)]
#[path = "../../../desktop/src/commands.rs"]
mod commands;
#[allow(dead_code, unused_imports)]
#[path = "../../../desktop/src/dictionary.rs"]
mod dictionary;
#[allow(dead_code)]
#[path = "../../../desktop/src/resample.rs"]
mod resample;
#[allow(dead_code)]
#[path = "../../../desktop/src/segment.rs"]
mod segment;
#[allow(dead_code)]
#[path = "../../../desktop/src/turn.rs"]
mod turn;

#[wasm_bindgen]
pub struct Stream {
    resampler: resample::StreamResampler,
    splitter: segment::Segmenter,
    endpoint: turn::Endpointer,
}

#[wasm_bindgen]
impl Stream {
    #[wasm_bindgen(constructor)]
    pub fn new(rate: u32) -> Result<Stream, String> {
        Ok(Self {
            resampler: resample::StreamResampler::new(rate).map_err(|e| e.to_string())?,
            splitter: segment::Segmenter::new(),
            endpoint: turn::Endpointer::new(Default::default()),
        })
    }
    pub fn resample(&mut self, pcm: &[f32]) -> Result<Vec<f32>, String> {
        self.resampler.push(pcm).map_err(|e| e.to_string())
    }
    pub fn finish(self) -> Result<Vec<f32>, String> {
        self.resampler.finish().map_err(|e| e.to_string())
    }
    pub fn cuts(&mut self, pcm: &[f32]) -> Vec<usize> {
        self.splitter.push(pcm)
    }
    pub fn frame(&mut self, probability: f32) -> String {
        use turn::TurnEvent::*;
        let events = self
            .endpoint
            .push_prob(probability, turn::FRAME_SAMPLES, || 0.);
        match events.last() {
            Some(SpeechStarted { .. }) => "speech",
            Some(CheckTurn) => "check",
            Some(SpeechEnded { .. }) => "end",
            None => "",
        }
        .into()
    }
    // Smart Turn runs asynchronously in ORT Web, after CheckTurn.
    pub fn complete(&mut self, probability: f32) -> bool {
        if probability < turn::TurnConfig::default().turn_threshold {
            return false;
        }
        self.endpoint.reset_turn();
        true
    }
}

#[wasm_bindgen]
pub fn turn_features(pcm: &[f32]) -> Vec<f32> {
    turn::whisper_mel_80(pcm)
}

#[wasm_bindgen]
pub fn join(left: &str, right: &str, lang: &str) -> String {
    segment::join_segments([left, right], Some(lang))
}

#[wasm_bindgen]
pub fn process(
    text: &str,
    rules: &str,
    date: &str,
    time: &str,
    commands: bool,
) -> Result<String, String> {
    use commands::Command;
    use serde_json::json;
    if commands {
        match commands::parse(text) {
            Some(Command::SwitchLanguage(lang)) => {
                return Ok(json!({"language":lang.unwrap_or("auto".into())}).to_string())
            }
            Some(Command::StopListening) => return Ok(json!({"stop":true}).to_string()),
            _ => {}
        }
    }
    let config = serde_json::from_str(rules).map_err(|e| e.to_string())?;
    let mut dict = dictionary::Dictionary::in_memory(config);
    let result = if let Some(rule) = dict.match_snippet(text) {
        dictionary::expand_snippet_body(&rule.body, None, date, time)
    } else {
        dict.replace_words(text).text
    };
    Ok(json!({"text":result}).to_string())
}

include!("../../../crates/cadence-nano/src/filters.rs");

// Valid frames only, without random dither, as expected by the Q4 ONNX encoder.
#[wasm_bindgen]
pub fn features(pcm: &[f32]) -> Vec<f32> {
    use rustfft::{num_complex::Complex32, FftPlanner};
    let fft = FftPlanner::new().plan_fft_forward(N_FFT);
    let mut frame = [Complex32::default(); N_FFT];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let window: Vec<_> = (0..WIN)
        .map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (WIN - 1) as f64).cos()) as f32)
        .collect();
    let filters: Vec<_> = slaney_filters()
        .chunks_exact(N_FREQS)
        .map(|row| {
            row.iter()
                .copied()
                .enumerate()
                .filter(|(_, w)| *w > 0.)
                .collect::<Vec<_>>()
        })
        .collect();
    let n = pcm.len() / HOP;
    if n < 2 {
        return vec![];
    }
    let mut out = vec![0.; n * N_MELS];
    for (index, row) in out.chunks_exact_mut(N_MELS).enumerate() {
        frame.fill(Complex32::default());
        for (i, w) in window.iter().enumerate() {
            let k = (index * HOP + i).wrapping_sub(WIN / 2);
            if let Some(x) = pcm.get(k) {
                let prev = pcm.get(k.wrapping_sub(1)).copied().unwrap_or_default();
                frame[i + (N_FFT - WIN) / 2].re = (x - PREEMPH * prev) * w;
            }
        }
        fft.process_with_scratch(&mut frame, &mut scratch);
        for (v, weights) in row.iter_mut().zip(&filters) {
            *v = (LOG_GUARD
                + weights
                    .iter()
                    .map(|&(k, w)| w * frame[k].norm_sqr())
                    .sum::<f32>())
            .ln();
        }
    }
    for m in 0..N_MELS {
        let bin = out[m..].iter().step_by(N_MELS).map(|&v| v as f64);
        let mean = bin.clone().sum::<f64>() / n as f64;
        let sd = (bin.map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt();
        for v in out[m..].iter_mut().step_by(N_MELS) {
            *v = ((*v as f64 - mean) / (sd + NORM_EPS as f64)) as f32;
        }
    }
    out
}
