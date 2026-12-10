//! Pause detection for transcribing while the user talks: cut 16 kHz audio at pauses so at release only
//! the tail remains to transcribe. Port of `cadence/phone/segment.py` (6 s minimum, 500 ms pause).

pub const SR: usize = 16_000;
pub const FRAME: usize = SR / 50; // 20 ms (320 samples)
pub const MIN_PAUSE_FRAMES: usize = 25; // 500 ms of quiet
pub const MIN_SEGMENT: usize = 6 * SR;
const QUIET: f32 = 0.15;

/// Causal incremental pause detector over 16 kHz mono f32 audio.
pub struct Segmenter {
    rms: Vec<f32>,
    pending: Vec<f32>,
    run: usize,
    last_cut: usize,
}

impl Segmenter {
    pub fn new() -> Self {
        Self { rms: Vec::new(), pending: Vec::new(), run: 0, last_cut: 0 }
    }

    pub fn last_cut(&self) -> usize {
        self.last_cut
    }

    /// Feeds 16 kHz mono audio and returns any new sample indices where a quiet pause cut occurs.
    pub fn push(&mut self, audio: &[f32]) -> Vec<usize> {
        if !audio.is_empty() {
            self.pending.extend_from_slice(audio);
        }
        let n = self.pending.len() / FRAME;
        if n == 0 {
            return Vec::new();
        }
        let mut cuts = Vec::new();
        for fr in self.pending[..n * FRAME].chunks_exact(FRAME) {
            let r = (fr.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / FRAME as f64).sqrt() as f32;
            self.rms.push(r);
            // shortcut: p90 over all history is O(frames) per frame; fine for ~60 s utterances, use a sliding window if that grows.
            let loud = percentile_90(&self.rms);
            if r < QUIET * loud {
                self.run += 1;
            } else {
                self.run = 0;
            }
            let frame_idx = self.rms.len() - 1;
            if self.run == MIN_PAUSE_FRAMES {
                let cut = frame_idx.saturating_sub(MIN_PAUSE_FRAMES / 2) * FRAME;
                if cut.saturating_sub(self.last_cut) >= MIN_SEGMENT {
                    cuts.push(cut);
                    self.last_cut = cut;
                }
            }
        }
        self.pending.drain(..n * FRAME);
        cuts
    }
}

impl Default for Segmenter {
    fn default() -> Self {
        Self::new()
    }
}

/// Linear-interpolated 90th percentile, matching `numpy.percentile(..., 90)`.
fn percentile_90(vals: &[f32]) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    let mut s = vals.to_vec();
    s.sort_by(f32::total_cmp);
    let pos = 0.9 * (s.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = (pos - lo as f64) as f32;
    s[lo] + (s[hi] - s[lo]) * frac
}

/// All pause cut points in a finished 16 kHz recording, matching streaming discovery.
pub fn split_points(audio: &[f32]) -> Vec<usize> {
    Segmenter::new().push(audio)
}

/// Joins segment texts using CJK rules (`ja`/`zh` or auto-detected CJK join without spaces).
pub fn join_segments<'a>(texts: impl IntoIterator<Item = &'a str>, language: Option<&str>) -> String {
    let parts: Vec<&str> = texts.into_iter().map(str::trim).filter(|t| !t.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    let no_space = matches!(language, Some("ja") | Some("zh"))
        || (matches!(language, None | Some("auto")) && mostly_cjk(&parts.concat()));
    parts.join(if no_space { "" } else { " " })
}

fn mostly_cjk(text: &str) -> bool {
    let cjk = |c: char| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F
                | 0x2B740..=0x2B81F | 0x2B820..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F
                | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F
        )
    };
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    !letters.is_empty() && 2 * letters.iter().filter(|&&c| cjk(c)).count() > letters.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32) -> Vec<f32> {
        let n = (secs * SR as f32) as usize;
        (0..n).map(|i| 0.3 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / SR as f32).sin()).collect()
    }

    fn quiet(secs: f32) -> Vec<f32> {
        let n = (secs * SR as f32) as usize;
        (0..n).map(|i| if i % 2 == 0 { 0.002 } else { -0.002 }).collect()
    }

    #[test]
    fn cuts_in_the_middle_of_a_pause() {
        let mut audio = tone(7.0);
        audio.extend(quiet(1.0));
        audio.extend(tone(3.0));
        let cuts = split_points(&audio);
        assert_eq!(cuts.len(), 1);
        let cut = cuts[0];
        assert!(cut >= 7 * SR && cut <= 8 * SR && cut % FRAME == 0, "unexpected cut {cut}");
    }

    #[test]
    fn no_cut_before_six_seconds_or_in_short_pauses() {
        let mut short_first = tone(4.0);
        short_first.extend(quiet(1.0));
        short_first.extend(tone(3.0));
        assert!(split_points(&short_first).is_empty());

        let mut short_pause = tone(7.0);
        short_pause.extend(quiet(0.3));
        short_pause.extend(tone(3.0));
        assert!(split_points(&short_pause).is_empty());
    }

    #[test]
    fn streaming_in_odd_chunks_finds_the_same_cuts() {
        let mut audio = tone(7.0);
        audio.extend(quiet(1.0));
        audio.extend(tone(7.0));
        audio.extend(quiet(1.0));
        audio.extend(tone(2.0));
        let mut s = Segmenter::new();
        let mut cuts = Vec::new();
        for chunk in audio.chunks(333) {
            cuts.extend(s.push(chunk));
        }
        assert_eq!(cuts, split_points(&audio));
        assert_eq!(cuts.len(), 2);
    }

    #[test]
    fn join_segments_handles_english_and_cjk() {
        assert_eq!(join_segments(["hello", " ", "world"], Some("en")), "hello world");
        assert_eq!(join_segments(["こんにちは", "世界"], Some("ja")), "こんにちは世界");
        assert_eq!(join_segments(["你好", "世界"], None), "你好世界");
        assert_eq!(join_segments(["", "   "], Some("en")), "");
    }
}
