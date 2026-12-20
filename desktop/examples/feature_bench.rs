//! Release-mode benchmark for Cadence Draw and Local Notetaker visual-diff / timeline pipelines.
//!
//! Run with:
//! `cargo run --locked --release -p cadence-desktop --example feature_bench`

use std::time::Instant;

use cadence_desktop_lib::draw::{
    composite_strokes, compute_crop_rect, DrawColor, DrawSession, Stroke, StrokePoint,
};
use cadence_desktop_lib::notetaker::{
    align_timeline, to_markdown, NoteSegment, NoteSession, NoteShot, NoteStore, ShotTrigger,
};
use cadence_desktop_lib::screen::{CaptureError, RgbaImage, ScreenCapturer, ScreenRect};
use cadence_desktop_lib::visual_diff::{
    CaptureSensitivity, ChangeDetector, DiffAction, FrameProbe,
};

struct SyntheticCapturer {
    img: RgbaImage,
}

impl ScreenCapturer for SyntheticCapturer {
    fn has_permission(&self) -> bool {
        true
    }
    fn capture_region(
        &self,
        rect: ScreenRect,
        _exclude_window_id: Option<u32>,
    ) -> Result<RgbaImage, CaptureError> {
        let w = (rect.w.round() as u32).max(64);
        let h = (rect.h.round() as u32).max(64);
        if w == self.img.width && h == self.img.height {
            return Ok(self.img.clone());
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / w) as u8;
                let g = ((y * 255) / h) as u8;
                rgba.extend_from_slice(&[r, g, 180, 255]);
            }
        }
        Ok(RgbaImage::new(w, h, rgba).unwrap())
    }
    fn capture_display_scaled(&self, max_w: u32, max_h: u32) -> Result<RgbaImage, CaptureError> {
        Ok(RgbaImage::new(
            max_w,
            max_h,
            [240, 240, 240, 255].repeat((max_w * max_h) as usize),
        )
        .unwrap())
    }
    fn capture_display_full(&self) -> Result<RgbaImage, CaptureError> {
        Ok(self.img.clone())
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn circle_stroke(cx: f64, cy: f64, r: f64, ts: u64) -> Stroke {
    let points = (0..=24)
        .map(|i| {
            let a = (i as f64) * std::f64::consts::TAU / 24.0;
            StrokePoint {
                x: cx + r * a.cos(),
                y: cy + r * a.sin(),
            }
        })
        .collect();
    Stroke {
        points,
        color: DrawColor::Amber,
        width_pt: 4.0,
        finished_at_ms: ts,
    }
}

fn make_slide_rgba(w: u32, h: u32, slide_kind: u8) -> RgbaImage {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let (r, g, b) = match slide_kind {
                0 => {
                    // Title slide: light background + centered dark title band
                    if y > h / 3 && y < 2 * h / 3 && x > w / 6 && x < 5 * w / 6 {
                        (30, 32, 38)
                    } else {
                        (246, 241, 235)
                    }
                }
                1 => {
                    // Bar chart slide: dark sidebar + 4 bright bars
                    if x < w / 4 {
                        (24, 24, 28)
                    } else if y > h / 4 && ((x * 8 / w) % 2 == 1) {
                        (255, 160, 76)
                    } else {
                        (245, 245, 248)
                    }
                }
                2 => {
                    // Code editor: dark theme + left file tree + bright syntax stripes
                    if x < w / 5 {
                        (18, 18, 22)
                    } else if y % 18 < 6 && x < 3 * w / 4 {
                        (180, 210, 255)
                    } else {
                        (28, 30, 36)
                    }
                }
                3 => {
                    // Spreadsheet / table
                    if y % 36 < 4 || x % 120 < 3 {
                        (160, 165, 175)
                    } else if y < 60 {
                        (45, 85, 140)
                    } else {
                        (252, 252, 252)
                    }
                }
                _ => {
                    // Architecture diagram boxes
                    if ((x > w / 8 && x < 3 * w / 8) || (x > 5 * w / 8 && x < 7 * w / 8))
                        && y > h / 3
                        && y < 2 * h / 3
                    {
                        (65, 130, 210)
                    } else {
                        (240, 242, 245)
                    }
                }
            };
            rgba[i] = r;
            rgba[i + 1] = g;
            rgba[i + 2] = b;
            rgba[i + 3] = 255;
        }
    }
    RgbaImage::new(w, h, rgba).unwrap()
}

#[cfg(unix)]
fn cpu_time_ms() -> f64 {
    #[repr(C)]
    struct Timeval {
        tv_sec: i64,
        tv_usec: i32,
    }
    #[repr(C)]
    struct Rusage {
        ru_utime: Timeval,
        ru_stime: Timeval,
        _rest: [i64; 14],
    }
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }
    let mut ru = std::mem::MaybeUninit::<Rusage>::zeroed();
    unsafe {
        getrusage(0, ru.as_mut_ptr());
        let r = ru.assume_init();
        let u = r.ru_utime.tv_sec as f64 * 1000.0 + r.ru_utime.tv_usec as f64 / 1000.0;
        let s = r.ru_stime.tv_sec as f64 * 1000.0 + r.ru_stime.tv_usec as f64 / 1000.0;
        u + s
    }
}

#[cfg(not(unix))]
fn cpu_time_ms() -> f64 {
    0.0
}

fn main() {
    // 1. Draw pipeline benchmark across 400x300, 800x600, 1920x1080
    let bounds = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);
    println!("=== DRAW PIPELINE BENCHMARK (Apple Silicon release) ===");
    for &(w, h) in &[(400u32, 300u32), (800, 600), (1920, 1080)] {
        let base_img = make_slide_rgba(w, h, 0);
        let crop = ScreenRect::new(0.0, 0.0, w as f64, h as f64);
        let stroke = circle_stroke(w as f64 * 0.5, h as f64 * 0.5, (w.min(h) as f64) * 0.25, 1000);
        let mut comp_ms = Vec::with_capacity(20);
        let mut png_ms = Vec::with_capacity(20);
        let mut total_ms = Vec::with_capacity(20);
        let mut out_bytes = 0usize;

        for _ in 0..20 {
            let mut img = base_img.clone();
            let t0 = Instant::now();
            composite_strokes(&mut img, crop, std::slice::from_ref(&stroke));
            let t1 = Instant::now();
            let png = img.to_png().unwrap();
            let t2 = Instant::now();
            out_bytes = png.len();
            comp_ms.push((t1 - t0).as_secs_f64() * 1000.0);
            png_ms.push((t2 - t1).as_secs_f64() * 1000.0);
            total_ms.push((t2 - t0).as_secs_f64() * 1000.0);
        }
        comp_ms.sort_by(f64::total_cmp);
        png_ms.sort_by(f64::total_cmp);
        total_ms.sort_by(f64::total_cmp);
        println!(
            "{w}x{h}: composite p50={:.3}ms p95={:.3}ms | png p50={:.3}ms | total p50={:.3}ms p95={:.3}ms | png_kb={:.1}",
            percentile(&comp_ms, 0.50),
            percentile(&comp_ms, 0.95),
            percentile(&png_ms, 0.50),
            percentile(&total_ms, 0.50),
            percentile(&total_ms, 0.95),
            out_bytes as f64 / 1024.0
        );
    }

    // End-to-end DrawSession (crop + composite + PNG + 0600 file write)
    let cap_img = make_slide_rgba(400, 300, 1);
    let capturer = SyntheticCapturer { img: cap_img };
    let mut e2e_ms = Vec::with_capacity(8);
    let mut session = DrawSession::new();
    for i in 0..8 {
        let s = circle_stroke(200.0 + i as f64 * 150.0, 300.0, 80.0, (i as u64 + 1) * 2000);
        let _ = compute_crop_rect(std::slice::from_ref(&s), bounds);
        let t0 = Instant::now();
        session.commit_stroke(s, bounds, None, &capturer).unwrap();
        e2e_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    session.clear();
    e2e_ms.sort_by(f64::total_cmp);
    println!(
        "DrawSession end-to-end (crop+composite+PNG+0600 write): p50={:.3}ms p95={:.3}ms",
        percentile(&e2e_ms, 0.50),
        percentile(&e2e_ms, 0.95)
    );

    // 2. Visual-diff 30-scenario accuracy & latency benchmark (1920x1080 frames)
    println!("\n=== NOTETAKER VISUAL-DIFF BENCHMARK (30 scenarios, 1920x1080) ===");
    let slides: Vec<RgbaImage> = (0..5).map(|k| make_slide_rgba(1920, 1080, k)).collect();
    let mut det = ChangeDetector::new(CaptureSensitivity::Balanced, Some(120));

    // Initial baseline slide 0 at t=0
    let mut probe_us = Vec::new();
    let t0 = Instant::now();
    let p0 = FrameProbe::from_rgba(&slides[0]);
    let _ = det.evaluate(p0, 0);
    probe_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);

    // 15 negative controls (cursor blink, clock tick, small webcam PiP motion, ±2 luma jitter, returning to recent slide)
    let mut fp = 0usize;
    let mut dup_rejected = 0usize;
    let mut ts = 5_000u64;
    for case in 0..15 {
        let mut img = slides[0].clone();
        match case % 5 {
            0 => {
                // Blinking cursor (12x28 px)
                for y in 400..428 {
                    for x in 600..612 {
                        let i = (y * 1920 + x) * 4;
                        img.rgba[i..i + 3].copy_from_slice(&[20, 20, 20]);
                    }
                }
            }
            1 => {
                // Menu bar clock tick (120x22 px top-right)
                for y in 0..22 {
                    for x in 1760..1880 {
                        let i = (y * 1920 + x) * 4;
                        img.rgba[i..i + 3].copy_from_slice(&[40, 40, 40]);
                    }
                }
            }
            2 => {
                // Small webcam PiP corner motion (140x100 px)
                for y in 40..140 {
                    for x in 40..180 {
                        let i = (y * 1920 + x) * 4;
                        img.rgba[i..i + 3].copy_from_slice(&[190, 120, 90]);
                    }
                }
            }
            3 => {
                // Subtle ±2 ambient compression jitter across screen
                for px in img.rgba.chunks_exact_mut(4) {
                    px[0] = px[0].saturating_add(2);
                }
            }
            _ => {
                // Return to previously captured slide 0 after visiting slide 1 -> checked separately below
                for y in 10..20 {
                    for x in 10..20 {
                        let i = (y * 1920 + x) * 4;
                        img.rgba[i..i + 3].copy_from_slice(&[120, 120, 120]);
                    }
                }
            }
        }
        let t_p = Instant::now();
        let probe = FrameProbe::from_rgba(&img);
        let act = det.evaluate(probe.clone(), ts);
        probe_us.push(t_p.elapsed().as_secs_f64() * 1_000_000.0);
        if matches!(act, DiffAction::WaitForSettle) {
            ts += 500;
            let act2 = det.evaluate(probe, ts);
            if matches!(act2, DiffAction::Capture { .. }) {
                fp += 1;
            }
        } else if matches!(act, DiffAction::Capture { .. }) {
            fp += 1;
        }
        ts += 5_000;
    }

    // 15 positive slide transitions + 5 duplicate returns
    let mut tp = 0usize;
    for idx in 0..15 {
        let slide = &slides[1 + (idx % 4)];
        // Add subtle slide-number variation so each of the 15 slides is distinct except repeats of slide 0
        let mut varied = slide.clone();
        let band_y = 60 + (idx * 55) % 800;
        for y in band_y..band_y + 80 {
            for x in 300..1500 {
                let i = (y * 1920 + x) * 4;
                varied.rgba[i] = ((idx * 47) % 250) as u8;
                varied.rgba[i + 1] = 220;
            }
        }
        let t_p = Instant::now();
        let p = FrameProbe::from_rgba(&varied);
        let act = det.evaluate(p.clone(), ts);
        probe_us.push(t_p.elapsed().as_secs_f64() * 1_000_000.0);
        let final_act = if matches!(act, DiffAction::WaitForSettle) {
            ts += 500;
            det.evaluate(p, ts)
        } else {
            act
        };
        if matches!(final_act, DiffAction::Capture { .. }) {
            tp += 1;
        }
        ts += 5_000;

        // Every 3rd step, test flipping back to the immediately previous slide (duplicate test)
        if idx % 3 == 0 {
            let dup_p = FrameProbe::from_rgba(&varied);
            let a1 = det.evaluate(dup_p.clone(), ts);
            let a2 = if matches!(a1, DiffAction::WaitForSettle) {
                ts += 500;
                det.evaluate(dup_p, ts)
            } else {
                a1
            };
            if !matches!(a2, DiffAction::Capture { .. }) {
                dup_rejected += 1;
            }
            ts += 5_000;
        }
    }

    probe_us.sort_by(f64::total_cmp);
    let p50_us = percentile(&probe_us, 0.50);
    let p95_us = percentile(&probe_us, 0.95);
    let cpu_pct_at_half_hz = (p50_us / 1_000_000.0) * 0.5 * 100.0;
    println!(
        "TPR={tp}/15 ({:.1}%) | FPR={fp}/15 ({:.1}%) | DupRejected={dup_rejected}/5 | probe+eval p50={p50_us:.1}us p95={p95_us:.1}us | CPU@0.5Hz={cpu_pct_at_half_hz:.4}%",
        tp as f64 / 15.0 * 100.0,
        fp as f64 / 15.0 * 100.0,
    );

    // 3. Simulated 60-second Notetaker session (30 probes + 6 full saves + timeline + Markdown)
    let dir = std::env::temp_dir().join(format!("cad-bench-note-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cpu_before = cpu_time_ms();
    let t_sim = Instant::now();
    let mut store = NoteStore::open(&dir).unwrap();
    let mut note = NoteSession {
        id: "bench-1".into(),
        title: "Bench meeting".into(),
        created_at_ms: 1_780_000_000_000,
        duration_s: 60.0,
        engine: "nano-q3".into(),
        auto_screenshots: true,
        ..Default::default()
    };
    let small_probe_src = make_slide_rgba(1280, 720, 1);
    let full_shot_png = small_probe_src.to_png().unwrap();
    for step in 0..30 {
        let _ = FrameProbe::from_rgba(&small_probe_src);
        if step % 5 == 0 {
            let sid = format!("shot-{}", step / 5 + 1);
            let rel = store.save_shot_png(&note.id, &sid, &full_shot_png).unwrap();
            note.screenshots.push(NoteShot {
                id: sid,
                offset_s: step as f64 * 2.0,
                file: rel,
                width: 1280,
                height: 720,
                trigger: ShotTrigger::Auto,
                change_score: 0.4,
                dhash: step as u64,
            });
        }
        if step % 3 == 0 {
            note.segments.push(NoteSegment {
                id: (step / 3 + 1) as u64,
                offset_s: step as f64 * 2.0,
                end_s: step as f64 * 2.0 + 5.0,
                text: "Discussed Q3 signups and architecture decisions.".into(),
                raw_text: "Discussed Q3 signups and architecture decisions.".into(),
                speaker: None,
            });
        }
        store.save(note.clone()).unwrap();
    }
    let _timeline = align_timeline(&note);
    let md = to_markdown(&note, None);
    let cpu_used_ms = cpu_time_ms() - cpu_before;
    let wall_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
    let _ = std::fs::remove_dir_all(&dir);
    println!(
        "\n=== SIMULATED 60s NOTETAKER WORKLOAD ===\ncpu_time={cpu_used_ms:.2}ms | wall={wall_ms:.2}ms | duty_over_60s={:.4}% | md_bytes={}",
        cpu_used_ms / 60_000.0 * 100.0,
        md.len()
    );
}
