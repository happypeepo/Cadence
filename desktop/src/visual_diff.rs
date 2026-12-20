//! Deterministic, zero-ML visual change detector for Notetaker auto-screenshots.
//!
//! Operates on tiny `64x36` grayscale frame probes (2.3 KB) using 8x6 spatial tile MAD and
//! 64-bit perceptual difference hashing (`dHash`), gated by a scroll/animation stability check
//! and a sliding-window duplicate filter.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::screen::RgbaImage;

pub const PROBE_W: u32 = 64;
pub const PROBE_H: u32 = 36;
pub const TILE_COLS: usize = 8;
pub const TILE_ROWS: usize = 6;
pub const TILE_W: usize = PROBE_W as usize / TILE_COLS; // 8
pub const TILE_H: usize = PROBE_H as usize / TILE_ROWS; // 6
pub const TOTAL_TILES: usize = TILE_COLS * TILE_ROWS; // 48
pub const RECENT_WINDOW: usize = 5;
pub const MAX_SETTLE_WAIT_MS: u64 = 1500;
pub const SETTLE_POLL_MS: u64 = 500;
pub const NORMAL_POLL_MS: u64 = 2000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSensitivity {
    Low,
    #[default]
    Balanced,
    High,
}

impl CaptureSensitivity {
    pub const ALL: [Self; 3] = [Self::Low, Self::Balanced, Self::High];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low (major slide changes)",
            Self::Balanced => "Balanced",
            Self::High => "High (small code/doc edits)",
        }
    }

    pub fn thresholds(self) -> Thresholds {
        match self {
            Self::Low => Thresholds {
                min_changed_tiles: 8,
                min_dhash_hamming: 12,
                cooldown_ms: 8_000,
                tile_mad_floor: 16,
            },
            Self::Balanced => Thresholds {
                min_changed_tiles: 4,
                min_dhash_hamming: 8,
                cooldown_ms: 4_000,
                tile_mad_floor: 12,
            },
            Self::High => Thresholds {
                min_changed_tiles: 2,
                min_dhash_hamming: 5,
                cooldown_ms: 2_000,
                tile_mad_floor: 9,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thresholds {
    pub min_changed_tiles: usize,
    pub min_dhash_hamming: u32,
    pub cooldown_ms: u64,
    pub tile_mad_floor: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameProbe {
    pub luma: [u8; (PROBE_W * PROBE_H) as usize],
    pub dhash: u64,
}

impl FrameProbe {
    pub fn from_rgba(img: &RgbaImage) -> Self {
        let down = img.downsample_luma(PROBE_W, PROBE_H);
        let n = (PROBE_W * PROBE_H) as usize;
        let mut luma = [0u8; (PROBE_W * PROBE_H) as usize];
        luma.copy_from_slice(&down[..n]);
        Self::from_luma(luma)
    }

    pub fn from_luma(luma: [u8; (PROBE_W * PROBE_H) as usize]) -> Self {
        let dhash = compute_dhash(&luma);
        Self { luma, dhash }
    }
}

fn compute_dhash(luma: &[u8; (PROBE_W * PROBE_H) as usize]) -> u64 {
    let w = PROBE_W as usize;
    let h = PROBE_H as usize;
    let mut grid = [0u16; 9 * 8];
    for gy in 0..8 {
        let y0 = gy * h / 8;
        let y1 = (((gy + 1) * h) / 8).max(y0 + 1).min(h);
        for gx in 0..9 {
            let x0 = gx * w / 9;
            let x1 = (((gx + 1) * w) / 9).max(x0 + 1).min(w);
            let mut sum = 0u32;
            let mut cnt = 0u32;
            for sy in y0..y1 {
                let row = sy * w;
                for sx in x0..x1 {
                    sum += luma[row + sx] as u32;
                    cnt += 1;
                }
            }
            grid[gy * 9 + gx] = (sum / cnt.max(1)) as u16;
        }
    }
    let mut hash = 0u64;
    for gy in 0..8 {
        for gx in 0..8 {
            let bit = gy * 8 + gx;
            if grid[gy * 9 + gx] > grid[gy * 9 + gx + 1] {
                hash |= 1u64 << bit;
            }
        }
    }
    hash
}

#[inline]
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Counts 8x6 spatial tiles whose mean absolute luma difference meets `mad_floor`, plus normalized overall MAD.
pub fn changed_tiles(a: &FrameProbe, b: &FrameProbe, mad_floor: u8) -> (usize, f32) {
    let w = PROBE_W as usize;
    let floor = mad_floor as u32;
    let mut changed = 0usize;
    let mut total_abs: u64 = 0;

    for tr in 0..TILE_ROWS {
        let y0 = tr * TILE_H;
        for tc in 0..TILE_COLS {
            let x0 = tc * TILE_W;
            let mut tile_abs = 0u32;
            for dy in 0..TILE_H {
                let row = (y0 + dy) * w + x0;
                for dx in 0..TILE_W {
                    let idx = row + dx;
                    tile_abs += a.luma[idx].abs_diff(b.luma[idx]) as u32;
                }
            }
            total_abs += tile_abs as u64;
            let mad = tile_abs / (TILE_W * TILE_H) as u32;
            if mad >= floor {
                changed += 1;
            }
        }
    }

    let score = (total_abs as f32) / ((PROBE_W * PROBE_H) as f32 * 255.0);
    (changed, score)
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiffAction {
    Ignore,
    WaitForSettle,
    Capture {
        score: f32,
        hamming: u32,
        changed_tiles: usize,
    },
    CapReached,
}

pub struct ChangeDetector {
    sensitivity: CaptureSensitivity,
    last_captured: Option<FrameProbe>,
    last_capture_ms: Option<u64>,
    recent_hashes: VecDeque<FrameProbe>,
    pending_change: Option<(u64, FrameProbe)>,
    max_captures: Option<usize>,
    cap_reported: bool,
    capture_count: usize,
}

impl ChangeDetector {
    pub fn new(sensitivity: CaptureSensitivity, max_captures: Option<usize>) -> Self {
        Self {
            sensitivity,
            last_captured: None,
            last_capture_ms: None,
            recent_hashes: VecDeque::with_capacity(RECENT_WINDOW),
            pending_change: None,
            max_captures,
            cap_reported: false,
            capture_count: 0,
        }
    }

    pub fn set_sensitivity(&mut self, sensitivity: CaptureSensitivity) {
        self.sensitivity = sensitivity;
    }

    pub fn capture_count(&self) -> usize {
        self.capture_count
    }

    pub fn is_waiting_to_settle(&self) -> bool {
        self.pending_change.is_some()
    }

    pub fn evaluate(&mut self, probe: FrameProbe, now_ms: u64) -> DiffAction {
        if self.max_captures.is_some_and(|cap| self.capture_count >= cap) {
            self.pending_change = None;
            if !self.cap_reported {
                self.cap_reported = true;
                return DiffAction::CapReached;
            }
            return DiffAction::Ignore;
        }

        let Some(prev) = &self.last_captured else {
            self.record_capture(probe, now_ms);
            return DiffAction::Capture {
                score: 1.0,
                hamming: 64,
                changed_tiles: TOTAL_TILES,
            };
        };

        let th = self.sensitivity.thresholds();
        if self
            .last_capture_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < th.cooldown_ms)
        {
            self.pending_change = None;
            return DiffAction::Ignore;
        }

        let h_dist = hamming(prev.dhash, probe.dhash);
        let (tiles, score) = changed_tiles(prev, &probe, th.tile_mad_floor);
        let significant = tiles >= th.min_changed_tiles || h_dist >= th.min_dhash_hamming;
        if !significant {
            self.pending_change = None;
            return DiffAction::Ignore;
        }

        // Stability gate: wait once so active scrolling/transitions settle before capturing.
        match &mut self.pending_change {
            None => {
                self.pending_change = Some((now_ms, probe));
                return DiffAction::WaitForSettle;
            }
            Some((since_ms, prev_pending)) => {
                let settle_h = hamming(prev_pending.dhash, probe.dhash);
                let (settle_tiles, _) = changed_tiles(prev_pending, &probe, th.tile_mad_floor);
                let settled = settle_tiles <= 1 && settle_h <= 2;
                let timed_out = now_ms.saturating_sub(*since_ms) >= MAX_SETTLE_WAIT_MS;
                if !settled && !timed_out {
                    *prev_pending = probe;
                    return DiffAction::WaitForSettle;
                }
            }
        }
        self.pending_change = None;

        // Perceptual deduplication across the last RECENT_WINDOW screenshots.
        if self.recent_hashes.iter().any(|old| {
            hamming(old.dhash, probe.dhash) <= 4
                && changed_tiles(old, &probe, th.tile_mad_floor).0 <= 1
        }) {
            self.last_captured = Some(probe);
            return DiffAction::Ignore;
        }

        self.record_capture(probe, now_ms);
        DiffAction::Capture {
            score,
            hamming: h_dist,
            changed_tiles: tiles,
        }
    }

    pub fn record_manual(&mut self, probe: FrameProbe, now_ms: u64) {
        self.pending_change = None;
        self.record_capture(probe, now_ms);
    }

    fn record_capture(&mut self, probe: FrameProbe, now_ms: u64) {
        self.last_captured = Some(probe.clone());
        self.last_capture_ms = Some(now_ms);
        if self.recent_hashes.len() == RECENT_WINDOW {
            self.recent_hashes.pop_front();
        }
        self.recent_hashes.push_back(probe);
        self.capture_count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slide_probe(seed: u8, layout: u8) -> FrameProbe {
        let mut luma = [seed; (PROBE_W * PROBE_H) as usize];
        let w = PROBE_W as usize;
        let h = PROBE_H as usize;
        for y in 0..h {
            for x in 0..w {
                let v = match layout {
                    0 => {
                        // Left-to-right gradient + header bar
                        if y < 6 { 230 } else { ((x * 3) as u8).saturating_add(seed) }
                    }
                    1 => {
                        // Split bar chart on right, dark sidebar on left
                        if x < 20 { 30 } else if (x + y) % 7 < 3 { 240 } else { 90 }
                    }
                    2 => {
                        // Center bright modal / full dark code editor
                        if (12..52).contains(&x) && (6..30).contains(&y) { 245 } else { 25 }
                    }
                    3 => {
                        // Horizontal stripes / spreadsheet
                        if y % 4 < 2 { 220 } else { 40 }
                    }
                    _ => {
                        if x < 32 { 235 } else { 35 }
                    }
                };
                luma[y * w + x] = v;
            }
        }
        FrameProbe::from_luma(luma)
    }

    #[test]
    fn ignores_cursor_blink_clock_tick_and_small_webcam_motion() {
        let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, Some(100));
        let base = slide_probe(20, 0);
        assert!(matches!(det.evaluate(base.clone(), 0), DiffAction::Capture { .. }));

        // Mutate 1 tile (8x6 in top-right corner for clock tick / cursor blink)
        let mut clock_tick = base.clone();
        for y in 0..4 {
            for x in 58..64 {
                clock_tick.luma[y * PROBE_W as usize + x] = 20;
            }
        }
        let clock_tick = FrameProbe::from_luma(clock_tick.luma);
        assert_eq!(det.evaluate(clock_tick, 5_000), DiffAction::Ignore);

        // Mutate 2 tiles (tiny webcam PiP corner) -> below Balanced threshold (4 tiles)
        let mut pip = base.clone();
        for y in 0..10 {
            for x in 0..10 {
                pip.luma[y * PROBE_W as usize + x] = 250;
            }
        }
        let pip = FrameProbe::from_luma(pip.luma);
        assert_eq!(det.evaluate(pip, 10_000), DiffAction::Ignore);
    }

    #[test]
    fn captures_slide_change_after_stability_settle() {
        let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, Some(100));
        let s0 = slide_probe(10, 0);
        let s1 = slide_probe(10, 1);

        assert!(matches!(det.evaluate(s0, 0), DiffAction::Capture { .. }));
        assert_eq!(det.evaluate(s1.clone(), 5_000), DiffAction::WaitForSettle);
        assert!(matches!(det.evaluate(s1, 5_500), DiffAction::Capture { .. }));
        assert_eq!(det.capture_count(), 2);
    }

    #[test]
    fn delays_capture_during_continuous_scroll_until_settled_or_timeout() {
        let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, Some(100));
        assert!(matches!(det.evaluate(slide_probe(10, 0), 0), DiffAction::Capture { .. }));

        // Rapidly changing frames at t=5000, 5500, 6000 -> wait until timeout at 6500
        assert_eq!(det.evaluate(slide_probe(10, 1), 5_000), DiffAction::WaitForSettle);
        assert_eq!(det.evaluate(slide_probe(10, 2), 5_500), DiffAction::WaitForSettle);
        assert_eq!(det.evaluate(slide_probe(10, 3), 6_000), DiffAction::WaitForSettle);
        assert!(matches!(det.evaluate(slide_probe(10, 4), 6_500), DiffAction::Capture { .. }));
    }

    #[test]
    fn deduplicates_returning_to_recent_slide() {
        let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, Some(100));
        let s0 = slide_probe(10, 0);
        let s1 = slide_probe(10, 1);

        assert!(matches!(det.evaluate(s0.clone(), 0), DiffAction::Capture { .. }));
        assert_eq!(det.evaluate(s1.clone(), 5_000), DiffAction::WaitForSettle);
        assert!(matches!(det.evaluate(s1, 5_500), DiffAction::Capture { .. }));

        // Return to s0 at t=11_000 -> settles then ignored as recent duplicate!
        assert_eq!(det.evaluate(s0.clone(), 11_000), DiffAction::WaitForSettle);
        assert_eq!(det.evaluate(s0, 11_500), DiffAction::Ignore);
        assert_eq!(det.capture_count(), 2);
    }

    #[test]
    fn respects_cooldown_and_max_captures_and_manual_snap() {
        let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, Some(2));
        let s0 = slide_probe(10, 0);
        let s1 = slide_probe(10, 1);
        let s2 = slide_probe(10, 2);

        assert!(matches!(det.evaluate(s0, 0), DiffAction::Capture { .. }));
        // Inside 4_000 ms cooldown -> ignored
        assert_eq!(det.evaluate(s1.clone(), 2_000), DiffAction::Ignore);
        det.record_manual(s1, 3_000);
        assert_eq!(det.capture_count(), 2);
        // Max captures (2) reached -> CapReached once, then Ignore
        assert_eq!(det.evaluate(s2.clone(), 20_000), DiffAction::CapReached);
        assert_eq!(det.evaluate(s2, 30_000), DiffAction::Ignore);
    }

    #[test]
    fn sensitivity_presets_order_cleanly() {
        let lo = CaptureSensitivity::Low.thresholds();
        let bal = CaptureSensitivity::Balanced.thresholds();
        let hi = CaptureSensitivity::High.thresholds();
        assert!(lo.min_changed_tiles > bal.min_changed_tiles && bal.min_changed_tiles > hi.min_changed_tiles);
        assert!(lo.cooldown_ms > bal.cooldown_ms && bal.cooldown_ms > hi.cooldown_ms);
    }

    #[test]
    fn auto_shots_do_not_silently_stop_at_120() {
        let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, None);
        let mut t = 0u64;
        for i in 0..125u8 {
            // Encode `i` across distinct high-contrast 8x6 tiles so every frame differs strongly.
            let mut luma = [0u8; (PROBE_W * PROBE_H) as usize];
            for r in 0..TILE_ROWS {
                for c in 0..TILE_COLS {
                    let tile_idx = r * TILE_COLS + c;
                    let on = if tile_idx < 8 {
                        ((i >> tile_idx) & 1) != 0
                    } else {
                        ((i as usize).wrapping_mul(31) + tile_idx * 17) % 5 < 2
                    };
                    let val = if on { 245 } else { 15 };
                    for dy in 0..TILE_H {
                        for dx in 0..TILE_W {
                            luma[(r * TILE_H + dy) * PROBE_W as usize + c * TILE_W + dx] = val;
                        }
                    }
                }
            }
            let frame = FrameProbe::from_luma(luma);
            let act = det.evaluate(frame.clone(), t);
            if i == 0 {
                assert!(matches!(act, DiffAction::Capture { .. }), "initial shot");
            } else {
                assert_eq!(act, DiffAction::WaitForSettle, "shot {i} should wait to settle");
                t += 600;
                assert!(
                    matches!(det.evaluate(frame, t), DiffAction::Capture { .. }),
                    "shot {i} must not be stopped by a 120 cap"
                );
            }
            t += 10_000;
        }
        assert_eq!(det.capture_count(), 125);

        // When an explicit cap IS set, emit CapReached once, then Ignore.
        let mut capped = ChangeDetector::new(CaptureSensitivity::Balanced, Some(1));
        assert!(matches!(capped.evaluate(slide_probe(10, 0), 0), DiffAction::Capture { .. }));
        assert_eq!(capped.evaluate(slide_probe(10, 1), 10_000), DiffAction::CapReached);
        assert_eq!(capped.evaluate(slide_probe(10, 2), 20_000), DiffAction::Ignore);
    }
}
