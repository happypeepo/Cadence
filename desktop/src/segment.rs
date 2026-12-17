//! Pause detection for transcribing while the user talks: cut 16 kHz audio at pauses so at release only
//! the tail remains to transcribe. Prefer a 500 ms pause after 6 s, but bound continuous speech too.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub const SR: usize = 16_000;
pub const FRAME: usize = SR / 50; // 20 ms (320 samples)
pub const MIN_PAUSE_FRAMES: usize = 25; // 500 ms of quiet
pub const MIN_SEGMENT: usize = 6 * SR;
pub const MAX_SEGMENT: usize = 30 * SR;
const SEARCH_SPAN: usize = 5 * SR;
const QUIET: f32 = 0.15;

#[derive(Copy, Clone, Debug)]
struct OrdF32(f32);

impl PartialEq for OrdF32 {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0).is_eq()
    }
}

impl Eq for OrdF32 {}

impl PartialOrd for OrdF32 {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdF32 {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Incremental `O(log N)` tracker for exact linear-interpolated 90th percentile (`numpy.percentile(..., 90)`).
pub(crate) struct P90Tracker {
    low: BinaryHeap<OrdF32>,
    high: BinaryHeap<Reverse<OrdF32>>,
    recent: std::collections::VecDeque<f32>,
}

impl P90Tracker {
    pub(crate) fn new() -> Self {
        Self { low: BinaryHeap::new(), high: BinaryHeap::new(), recent: Default::default() }
    }

    /// Quiet-tail detection uses the upper order statistic instead of interpolation.
    pub(crate) fn loud(&self) -> f32 {
        let n = self.low.len() + self.high.len();
        if n * 9 / 10 < self.low.len() {
            self.low.peek().map_or(0.0, |v| v.0)
        } else {
            self.high.peek().map_or(0.0, |Reverse(v)| v.0)
        }
    }

    pub(crate) fn push(&mut self, val: f32) -> f32 {
        // Rebase once per minute, preserving 5 s so a pause across the boundary still registers.
        if self.low.len() + self.high.len() >= 60 * SR / FRAME {
            self.low.clear();
            self.high.clear();
            while let Some(rms) = self.recent.pop_front() {
                self.insert(rms);
            }
        }
        if self.recent.len() == SEARCH_SPAN / FRAME {
            self.recent.pop_front();
        }
        self.recent.push_back(val);
        self.insert(val)
    }

    fn insert(&mut self, val: f32) -> f32 {
        let x = OrdF32(val);
        if self.low.peek().is_none_or(|&top| x <= top) {
            self.low.push(x);
        } else {
            self.high.push(Reverse(x));
        }

        let n = self.low.len() + self.high.len();
        let pos = 0.9 * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let target_low = lo + 1;

        while self.low.len() > target_low {
            let v = self.low.pop().expect("low non-empty");
            self.high.push(Reverse(v));
        }
        while self.low.len() < target_low {
            let Reverse(v) = self.high.pop().expect("high non-empty");
            self.low.push(v);
        }

        let v_lo = self.low.peek().expect("low non-empty").0;
        if hi == lo {
            return v_lo;
        }
        let v_hi = self.high.peek().expect("high non-empty").0 .0;
        let frac = (pos - lo as f64) as f32;
        v_lo + (v_hi - v_lo) * frac
    }
}

/// Causal incremental pause detector over 16 kHz mono f32 audio.
pub struct Segmenter {
    p90: P90Tracker,
    frame_count: usize,
    pending: Vec<f32>,
    run: usize,
    last_cut: usize,
    quietest: Option<(f32, usize)>,
}

impl Segmenter {
    pub fn new() -> Self {
        Self { p90: P90Tracker::new(), frame_count: 0, pending: Vec::new(), run: 0, last_cut: 0, quietest: None }
    }

    /// Whether the newest audio is speech rather than a pause.
    pub fn speaking(&self) -> bool {
        self.frame_count > 0 && self.run == 0
    }

    /// Feeds 16 kHz mono audio and returns absolute cut positions.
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
            let loud = self.p90.push(r);
            if r < QUIET * loud {
                self.run += 1;
            } else {
                self.run = 0;
            }
            let frame_idx = self.frame_count;
            self.frame_count += 1;
            if self.run == MIN_PAUSE_FRAMES {
                let cut = frame_idx.saturating_sub(MIN_PAUSE_FRAMES / 2) * FRAME;
                if cut.saturating_sub(self.last_cut) >= MIN_SEGMENT {
                    cuts.push(cut);
                    self.last_cut = cut;
                    self.quietest = None;
                }
            }
            let end = self.frame_count * FRAME;
            let span = end - self.last_cut;
            if span >= MAX_SEGMENT - SEARCH_SPAN && self.quietest.is_none_or(|(min, _)| r <= min) {
                self.quietest = Some((r, end));
            }
            if span >= MAX_SEGMENT {
                // Pick the quietest frame in the last five seconds. Keep every sample exactly once.
                let (_, cut) = self.quietest.take().expect("reached search span");
                cuts.push(cut);
                self.last_cut = cut;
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
        assert!((7 * SR..=8 * SR).contains(&cut) && cut.is_multiple_of(FRAME), "unexpected cut {cut}");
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
    fn continuous_twenty_minute_recording_has_bounded_segments_and_history() {
        let mut s = Segmenter::new();
        let mut second = vec![0.2; SR];
        let mut previous = 0;
        for i in 0..1200 {
            second.fill(0.2);
            if i == 28 {
                second[..FRAME].fill(0.001);
            }
            for cut in s.push(&second) {
                if previous == 0 {
                    assert_eq!(cut, 28 * SR + FRAME);
                }
                assert!((MIN_SEGMENT..=MAX_SEGMENT).contains(&(cut - previous)));
                previous = cut;
            }
            assert!((i + 1) * SR - previous <= MAX_SEGMENT);
            assert!(s.p90.low.len() + s.p90.high.len() <= 60 * SR / FRAME);
        }
    }

    #[test]
    fn join_segments_handles_english_and_cjk() {
        assert_eq!(join_segments(["hello", " ", "world"], Some("en")), "hello world");
        assert_eq!(join_segments(["こんにちは", "世界"], Some("ja")), "こんにちは世界");
        assert_eq!(join_segments(["你好", "世界"], None), "你好世界");
        assert_eq!(join_segments(["", "   "], Some("en")), "");
    }

    fn reference_percentile_90(vals: &[f32]) -> f32 {
        let mut s = vals.to_vec();
        s.sort_by(f32::total_cmp);
        let pos = 0.9 * (s.len() - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let frac = (pos - lo as f64) as f32;
        s[lo] + (s[hi] - s[lo]) * frac
    }

    #[test]
    fn p90_tracker_matches_reference_sort_across_lengths_and_patterns() {
        let mut tracker = P90Tracker::new();
        let mut history = Vec::new();
        // Mix ascending, descending, duplicates, zero, and pseudo-random values from n=1..400.
        let mut rng = 0x9E37_79B9u32;
        for i in 0..400 {
            let val = match i % 5 {
                0 => 0.0,
                1 => (i as f32) * 0.001,
                2 => (400 - i) as f32 * 0.001,
                3 => 0.25,
                _ => {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    (rng % 10_000) as f32 / 10_000.0
                }
            };
            history.push(val);
            let got = tracker.push(val);
            let want = reference_percentile_90(&history);
            assert_eq!(got.to_bits(), want.to_bits(), "mismatch at step {i}: got={got}, want={want}");
        }
    }

    #[test]
    fn p90_tracker_handles_long_recording_quickly() {
        // 10 minutes at 50 fps = 30,000 frames; O(N log N) finishes in a few ms even in debug mode.
        let start = std::time::Instant::now();
        let mut tracker = P90Tracker::new();
        let mut last = 0.0;
        for i in 0..30_000 {
            last = tracker.push(((i * 37) % 1000) as f32 / 1000.0);
        }
        assert!((last - 0.899).abs() < 0.01, "unexpected p90 {last}");
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "p90 took {:?}", start.elapsed());
    }
}
