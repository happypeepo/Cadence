//! Cadence Draw: local freehand annotation + smart crop + stroke compositing while speaking.
//!
//! Captures the clean underlying screen region (excluding the overlay window), composites crisp
//! anti-aliased strokes with a dark contrast halo, encodes PNG in pure Rust, and manages ephemeral
//! `0600` temp files for instant drag-and-drop or paste into any app.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::screen::{save_png_private, CaptureError, RgbaImage, ScreenCapturer, ScreenRect};

pub const MAX_DRAW_CAPTURES: usize = 8;
pub const MERGE_WINDOW_MS: u64 = 600;
pub const MERGE_PROXIMITY_PT: f64 = 40.0;
pub const MIN_STROKE_EXTENT_PT: f64 = 12.0;
pub const MIN_STROKE_ARC_PT: f64 = 24.0;
pub const MIN_CROP_W_PT: f64 = 140.0;
pub const MIN_CROP_H_PT: f64 = 96.0;
pub const DEFAULT_STROKE_WIDTH_PT: f32 = 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawColor {
    #[default]
    Amber,
    Coral,
    Mint,
    Sky,
}

impl DrawColor {
    pub const ALL: [Self; 4] = [Self::Amber, Self::Coral, Self::Mint, Self::Sky];

    pub fn rgba(self) -> [u8; 4] {
        match self {
            Self::Amber => [255, 207, 153, 255],
            Self::Coral => [255, 155, 128, 255],
            Self::Mint => [140, 230, 184, 255],
            Self::Sky => [140, 200, 255, 255],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Amber => "Amber",
            Self::Coral => "Coral",
            Self::Mint => "Mint",
            Self::Sky => "Sky",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokePoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub points: Vec<StrokePoint>,
    pub color: DrawColor,
    pub width_pt: f32,
    pub finished_at_ms: u64,
}

impl Stroke {
    pub fn bbox(&self) -> Option<ScreenRect> {
        let first = self.points.first()?;
        let (mut min_x, mut max_x) = (first.x, first.x);
        let (mut min_y, mut max_y) = (first.y, first.y);
        for p in &self.points[1..] {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        Some(ScreenRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Rejects accidental clicks or tiny jitters that are not an intentional circle/highlight.
pub fn stroke_is_meaningful(points: &[StrokePoint]) -> bool {
    if points.len() < 2 {
        return false;
    }
    let (mut min_x, mut max_x) = (points[0].x, points[0].x);
    let (mut min_y, mut max_y) = (points[0].y, points[0].y);
    let mut arc = 0.0f64;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        min_x = min_x.min(b.x);
        max_x = max_x.max(b.x);
        min_y = min_y.min(b.y);
        max_y = max_y.max(b.y);
        arc += ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
    }
    let extent_ok = (max_x - min_x) >= MIN_STROKE_EXTENT_PT || (max_y - min_y) >= MIN_STROKE_EXTENT_PT;
    extent_ok && arc >= MIN_STROKE_ARC_PT
}

/// Computes a context-padded crop rect around all strokes in a cluster, clamped to `screen_bounds`.
pub fn compute_crop_rect(strokes: &[Stroke], screen_bounds: ScreenRect) -> ScreenRect {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for s in strokes {
        for p in &s.points {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    if !min_x.is_finite() {
        return ScreenRect::new(screen_bounds.x, screen_bounds.y, MIN_CROP_W_PT, MIN_CROP_H_PT)
            .clamp_to(screen_bounds);
    }

    let raw_w = (max_x - min_x).max(1.0);
    let raw_h = (max_y - min_y).max(1.0);
    let pad_x = (raw_w * 0.20).clamp(36.0, 120.0);
    let pad_y = (raw_h * 0.20).clamp(36.0, 120.0);

    let mut x = min_x - pad_x;
    let mut y = min_y - pad_y;
    let mut w = raw_w + 2.0 * pad_x;
    let mut h = raw_h + 2.0 * pad_y;

    if w < MIN_CROP_W_PT {
        let extra = (MIN_CROP_W_PT - w) * 0.5;
        x -= extra;
        w = MIN_CROP_W_PT;
    }
    if h < MIN_CROP_H_PT {
        let extra = (MIN_CROP_H_PT - h) * 0.5;
        y -= extra;
        h = MIN_CROP_H_PT;
    }
    // Slide inward at screen edges so corner annotations keep full minimum context.
    w = w.min(screen_bounds.w);
    h = h.min(screen_bounds.h);
    if x < screen_bounds.x {
        x = screen_bounds.x;
    } else if x + w > screen_bounds.right() {
        x = screen_bounds.right() - w;
    }
    if y < screen_bounds.y {
        y = screen_bounds.y;
    } else if y + h > screen_bounds.bottom() {
        y = screen_bounds.bottom() - h;
    }
    ScreenRect::new(x, y, w, h).clamp_to(screen_bounds)
}

/// True when a new stroke is drawn shortly after and near the previous capture (e.g., circle + arrow).
pub fn should_merge_with_last(last_crop: ScreenRect, last_finished_ms: u64, new_stroke: &Stroke) -> bool {
    if new_stroke.finished_at_ms.saturating_sub(last_finished_ms) > MERGE_WINDOW_MS {
        return false;
    }
    let Some(bbox) = new_stroke.bbox() else {
        return false;
    };
    let padded_last = last_crop.expanded(MERGE_PROXIMITY_PT);
    let padded_new = ScreenRect::new(bbox.x, bbox.y, bbox.w.max(1.0), bbox.h.max(1.0));
    padded_last.intersects(&padded_new)
}

/// Composites smooth anti-aliased capsules (dark halo + colored core) onto `img` in-place.
pub fn composite_strokes(img: &mut RgbaImage, crop: ScreenRect, strokes: &[Stroke]) {
    if img.width == 0 || img.height == 0 || crop.w <= 0.0 || crop.h <= 0.0 {
        return;
    }
    let scale_x = img.width as f64 / crop.w;
    let scale_y = img.height as f64 / crop.h;
    let scale = ((scale_x + scale_y) * 0.5) as f32;
    let w = img.width as i32;
    let h = img.height as i32;

    for stroke in strokes {
        if stroke.points.is_empty() {
            continue;
        }
        let core_r = (stroke.width_pt.max(1.5) * 0.5 * scale).max(1.5);
        let halo_r = core_r + (1.8 * scale).max(1.5);
        let color = stroke.color.rgba();

        let mapped: Vec<(f32, f32)> = stroke
            .points
            .iter()
            .map(|p| (((p.x - crop.x) * scale_x) as f32, ((p.y - crop.y) * scale_y) as f32))
            .collect();

        // Pass 1: dark contrast halo; Pass 2: vibrant stroke core.
        for &(pass_r, rgba, max_alpha) in &[
            (halo_r, [20u8, 16u8, 12u8, 255], 0.80f32),
            (core_r, color, 1.0f32),
        ] {
            let pad = pass_r.ceil() as i32 + 2;
            let (mut min_px, mut max_px) = (w, -1);
            let (mut min_py, mut max_py) = (h, -1);
            for &(px, py) in &mapped {
                min_px = min_px.min(px.floor() as i32 - pad);
                max_px = max_px.max(px.ceil() as i32 + pad);
                min_py = min_py.min(py.floor() as i32 - pad);
                max_py = max_py.max(py.ceil() as i32 + pad);
            }
            min_px = min_px.clamp(0, w - 1);
            max_px = max_px.clamp(0, w - 1);
            min_py = min_py.clamp(0, h - 1);
            max_py = max_py.clamp(0, h - 1);
            if min_px > max_px || min_py > max_py {
                continue;
            }

            // Compute exact min capsule distance per pixel in the stroke's tight bounding box.
            let bw = (max_px - min_px + 1) as usize;
            let bh = (max_py - min_py + 1) as usize;
            let mut min_dist = vec![f32::INFINITY; bw * bh];

            let mut stamp_segment = |ax: f32, ay: f32, bx: f32, by: f32| {
                let s_min_x = (ax.min(bx).floor() as i32 - pad).max(min_px);
                let s_max_x = (ax.max(bx).ceil() as i32 + pad).min(max_px);
                let s_min_y = (ay.min(by).floor() as i32 - pad).max(min_py);
                let s_max_y = (ay.max(by).ceil() as i32 + pad).min(max_py);
                let abx = bx - ax;
                let aby = by - ay;
                let ab_len2 = abx * abx + aby * aby;
                let cutoff2 = (pass_r + 1.5) * (pass_r + 1.5);
                for py in s_min_y..=s_max_y {
                    let row = (py - min_py) as usize * bw;
                    let cy = py as f32 + 0.5;
                    for px in s_min_x..=s_max_x {
                        let cx = px as f32 + 0.5;
                        let t = if ab_len2 > 1e-6 {
                            (((cx - ax) * abx + (cy - ay) * aby) / ab_len2).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let dx = cx - (ax + t * abx);
                        let dy = cy - (ay + t * aby);
                        let d2 = dx * dx + dy * dy;
                        if d2 <= cutoff2 {
                            let idx = row + (px - min_px) as usize;
                            let d = d2.sqrt();
                            if d < min_dist[idx] {
                                min_dist[idx] = d;
                            }
                        }
                    }
                }
            };

            if mapped.len() == 1 {
                stamp_segment(mapped[0].0, mapped[0].1, mapped[0].0, mapped[0].1);
            } else {
                for seg in mapped.windows(2) {
                    stamp_segment(seg[0].0, seg[0].1, seg[1].0, seg[1].1);
                }
            }

            for py in min_py..=max_py {
                let d_row = (py - min_py) as usize * bw;
                let img_row = py as usize * img.width as usize * 4;
                for px in min_px..=max_px {
                    let d = min_dist[d_row + (px - min_px) as usize];
                    if d >= pass_r + 1.0 {
                        continue;
                    }
                    let cov = ((pass_r + 0.5 - d).clamp(0.0, 1.0)) * max_alpha;
                    if cov <= 0.0 {
                        continue;
                    }
                    let i = img_row + px as usize * 4;
                    let inv = 1.0 - cov;
                    img.rgba[i] = (rgba[0] as f32 * cov + img.rgba[i] as f32 * inv).round() as u8;
                    img.rgba[i + 1] =
                        (rgba[1] as f32 * cov + img.rgba[i + 1] as f32 * inv).round() as u8;
                    img.rgba[i + 2] =
                        (rgba[2] as f32 * cov + img.rgba[i + 2] as f32 * inv).round() as u8;
                    img.rgba[i + 3] = 255;
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct DrawCapture {
    pub id: String,
    pub index: usize,
    pub crop: ScreenRect,
    pub strokes: Vec<Stroke>,
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
    pub temp_path: Option<PathBuf>,
    pub created_at_ms: u64,
    pub last_stroke_ms: u64,
}

pub struct DrawSession {
    captures: Vec<DrawCapture>,
    temp_dir: Option<PathBuf>,
    next_seq: usize,
}

impl Default for DrawSession {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawSession {
    pub fn new() -> Self {
        Self {
            captures: Vec::new(),
            temp_dir: None,
            next_seq: 1,
        }
    }

    pub fn captures(&self) -> &[DrawCapture] {
        &self.captures
    }

    pub fn is_empty(&self) -> bool {
        self.captures.is_empty()
    }

    pub fn len(&self) -> usize {
        self.captures.len()
    }

    fn ensure_temp_dir(&mut self) -> Result<&Path> {
        if self.temp_dir.is_none() {
            let dir = std::env::temp_dir().join(format!(
                "cadence-draw-{}-{}",
                std::process::id(),
                now_ms()
            ));
            std::fs::create_dir_all(&dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
            }
            self.temp_dir = Some(dir);
        }
        Ok(self.temp_dir.as_deref().unwrap())
    }

    pub fn commit_stroke(
        &mut self,
        stroke: Stroke,
        screen_bounds: ScreenRect,
        exclude_wid: Option<u32>,
        capturer: &dyn ScreenCapturer,
    ) -> std::result::Result<Option<usize>, CaptureError> {
        if !stroke_is_meaningful(&stroke.points) {
            return Ok(None);
        }

        let merge_last = self.captures.last().is_some_and(|last| {
            should_merge_with_last(last.crop, last.last_stroke_ms, &stroke)
        });

        if merge_last {
            let last_idx = self.captures.len() - 1;
            let mut strokes = self.captures[last_idx].strokes.clone();
            let last_stroke_ms = stroke.finished_at_ms;
            strokes.push(stroke);
            let crop = compute_crop_rect(&strokes, screen_bounds);
            let mut img = capturer.capture_region(crop, exclude_wid)?;
            composite_strokes(&mut img, crop, &strokes);
            let png = img
                .to_png()
                .map_err(|e| CaptureError::Failed(format!("PNG encode failed: {e}")))?;
            let width = img.width;
            let height = img.height;
            let temp_path = self.captures[last_idx].temp_path.clone();
            if let Some(p) = &temp_path {
                let _ = save_png_private(p, &png);
            }
            let cap = &mut self.captures[last_idx];
            cap.crop = crop;
            cap.strokes = strokes;
            cap.width = width;
            cap.height = height;
            cap.png = png;
            cap.last_stroke_ms = last_stroke_ms;
            return Ok(Some(last_idx));
        }

        if self.captures.len() >= MAX_DRAW_CAPTURES {
            return Err(CaptureError::Failed(format!(
                "Capture limit reached ({MAX_DRAW_CAPTURES} screenshots per dictation)."
            )));
        }

        let strokes = vec![stroke];
        let crop = compute_crop_rect(&strokes, screen_bounds);
        let mut img = capturer.capture_region(crop, exclude_wid)?;
        composite_strokes(&mut img, crop, &strokes);
        let png = img
            .to_png()
            .map_err(|e| CaptureError::Failed(format!("PNG encode failed: {e}")))?;
        let idx = self.next_seq;
        self.next_seq += 1;
        let id = format!("draw-{idx}");
        let temp_path = self
            .ensure_temp_dir()
            .ok()
            .map(|dir| dir.join(format!("cadence-draw-{idx}.png")));
        if let Some(p) = &temp_path {
            let _ = save_png_private(p, &png);
        }
        let finished_at = strokes[0].finished_at_ms;
        self.captures.push(DrawCapture {
            id,
            index: idx,
            crop,
            strokes,
            width: img.width,
            height: img.height,
            png,
            temp_path,
            created_at_ms: finished_at,
            last_stroke_ms: finished_at,
        });
        Ok(Some(self.captures.len() - 1))
    }

    pub fn undo_last(&mut self) -> bool {
        let Some(removed) = self.captures.pop() else {
            return false;
        };
        if let Some(p) = removed.temp_path {
            let _ = std::fs::remove_file(p);
        }
        true
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let Some(pos) = self.captures.iter().position(|c| c.id == id) else {
            return false;
        };
        let removed = self.captures.remove(pos);
        if let Some(p) = removed.temp_path {
            let _ = std::fs::remove_file(p);
        }
        true
    }

    pub fn take_captures(&mut self) -> Vec<DrawCapture> {
        std::mem::take(&mut self.captures)
    }

    pub fn clear(&mut self) {
        self.captures.clear();
        self.next_seq = 1;
        if let Some(dir) = self.temp_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl Drop for DrawSession {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Cleans up temp files held by finished captures (e.g., on Dismiss or Quit).
pub fn discard_captures(captures: &mut Vec<DrawCapture>) {
    let mut parents = Vec::new();
    for cap in captures.drain(..) {
        if let Some(p) = cap.temp_path {
            if let Some(parent) = p.parent().map(Path::to_path_buf) {
                parents.push(parent);
            }
            let _ = std::fs::remove_file(&p);
        }
    }
    for dir in parents {
        let _ = std::fs::remove_dir(&dir);
    }
}

/// Copies a capture PNG (plus file URL on macOS so drag/paste works in Finder, Slack, IDEs, etc.).
pub fn copy_capture_to_clipboard(capture: &DrawCapture) -> Result<()> {
    copy_png_bytes_to_clipboard(&capture.png, capture.temp_path.as_deref())
}

/// Copies raw PNG bytes (or a file path) to the system clipboard.
pub fn copy_png_bytes_to_clipboard(png: &[u8], file_path: Option<&Path>) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        return mac_clipboard_write(png, file_path);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (png, file_path);
        anyhow::bail!("Use Copy image in the Cadence window on this platform")
    }
}

/// Copies multiple PNG captures onto the macOS pasteboard (each as its own pasteboard item).
pub fn copy_all_captures_to_clipboard(captures: &[DrawCapture]) -> Result<()> {
    if captures.is_empty() {
        return Ok(());
    }
    if captures.len() == 1 {
        return copy_capture_to_clipboard(&captures[0]);
    }
    #[cfg(target_os = "macos")]
    {
        return mac_clipboard_write_many(captures);
    }
    #[cfg(not(target_os = "macos"))]
    {
        copy_capture_to_clipboard(&captures[0])
    }
}

#[cfg(target_os = "macos")]
fn mac_clipboard_write(png: &[u8], file_path: Option<&Path>) -> Result<()> {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
    use objc2_foundation::{NSArray, NSData, NSString, NSURL};

    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let item = NSPasteboardItem::new();
        let data = NSData::with_bytes(png);
        let png_type = NSString::from_str("public.png");
        let ok = item.setData_forType(&data, &png_type);
        if !ok {
            anyhow::bail!("NSPasteboardItem failed to set PNG data");
        }
        if let Some(path) = file_path {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let url_str = url.absoluteString();
            if let Some(s) = url_str {
                let url_type = NSString::from_str("public.file-url");
                let _ = item.setString_forType(&s, &url_type);
            }
        }
        let writing = ProtocolObject::from_ref(&*item);
        let objs = NSArray::from_slice(&[writing]);
        if !pb.writeObjects(&objs) {
            anyhow::bail!("NSPasteboard writeObjects failed");
        }
        Ok(())
    })
}

#[cfg(target_os = "macos")]
fn mac_clipboard_write_many(captures: &[DrawCapture]) -> Result<()> {
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSData, NSString, NSURL};

    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let png_type = NSString::from_str("public.png");
        let url_type = NSString::from_str("public.file-url");
        let mut items: Vec<Retained<NSPasteboardItem>> = Vec::with_capacity(captures.len());
        for cap in captures {
            let item = NSPasteboardItem::new();
            let data = NSData::with_bytes(&cap.png);
            let _ = item.setData_forType(&data, &png_type);
            if let Some(path) = &cap.temp_path {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                if let Some(s) = url.absoluteString() {
                    let _ = item.setString_forType(&s, &url_type);
                }
            }
            items.push(item);
        }
        let refs: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
            .iter()
            .map(|i| ProtocolObject::from_ref(&**i))
            .collect();
        let objs = NSArray::from_slice(&refs);
        if !pb.writeObjects(&objs) {
            anyhow::bail!("NSPasteboard writeObjects failed");
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockCapturer {
        calls: AtomicUsize,
    }

    impl ScreenCapturer for MockCapturer {
        fn has_permission(&self) -> bool {
            true
        }
        fn capture_region(
            &self,
            rect: ScreenRect,
            _exclude_window_id: Option<u32>,
        ) -> std::result::Result<RgbaImage, CaptureError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let w = (rect.w.round() as u32).max(16);
            let h = (rect.h.round() as u32).max(16);
            Ok(RgbaImage::new(w, h, [255, 255, 255, 255].repeat((w * h) as usize)).unwrap())
        }
        fn capture_display_scaled(
            &self,
            max_w: u32,
            max_h: u32,
        ) -> std::result::Result<RgbaImage, CaptureError> {
            Ok(RgbaImage::new(max_w, max_h, [255, 255, 255, 255].repeat((max_w * max_h) as usize)).unwrap())
        }
        fn capture_display_full(&self) -> std::result::Result<RgbaImage, CaptureError> {
            Ok(RgbaImage::new(320, 180, [255, 255, 255, 255].repeat(320 * 180)).unwrap())
        }
    }

    fn circle_stroke(cx: f64, cy: f64, r: f64, finished_at_ms: u64) -> Stroke {
        let points = (0..=16)
            .map(|i| {
                let a = (i as f64) * std::f64::consts::TAU / 16.0;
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
            finished_at_ms,
        }
    }

    #[test]
    fn rejects_micro_clicks_and_accepts_circles() {
        assert!(!stroke_is_meaningful(&[StrokePoint { x: 10.0, y: 10.0 }]));
        assert!(!stroke_is_meaningful(&[
            StrokePoint { x: 10.0, y: 10.0 },
            StrokePoint { x: 13.0, y: 12.0 },
        ]));
        let c = circle_stroke(200.0, 200.0, 40.0, 1000);
        assert!(stroke_is_meaningful(&c.points));
    }

    #[test]
    fn crop_rect_pads_enforces_minimum_and_clamps_to_screen() {
        let bounds = ScreenRect::new(0.0, 0.0, 1440.0, 900.0);
        let tiny = Stroke {
            points: vec![
                StrokePoint { x: 10.0, y: 10.0 },
                StrokePoint { x: 35.0, y: 20.0 },
            ],
            color: DrawColor::Amber,
            width_pt: 4.0,
            finished_at_ms: 100,
        };
        let crop = compute_crop_rect(&[tiny], bounds);
        assert!(crop.x >= 0.0 && crop.y >= 0.0);
        assert!(crop.w >= 100.0 && crop.h >= 60.0);
        assert!(crop.right() <= bounds.right() && crop.bottom() <= bounds.bottom());
    }

    #[test]
    fn merges_nearby_quick_strokes_and_splits_distant_or_delayed_strokes() {
        let s1 = circle_stroke(200.0, 200.0, 40.0, 1000);
        let crop1 = compute_crop_rect(&[s1], ScreenRect::new(0.0, 0.0, 1440.0, 900.0));
        let nearby_fast = circle_stroke(230.0, 210.0, 20.0, 1400);
        assert!(should_merge_with_last(crop1, 1000, &nearby_fast));

        let nearby_slow = circle_stroke(230.0, 210.0, 20.0, 2000);
        assert!(!should_merge_with_last(crop1, 1000, &nearby_slow));

        let far_fast = circle_stroke(1100.0, 700.0, 30.0, 1300);
        assert!(!should_merge_with_last(crop1, 1000, &far_fast));
    }

    #[test]
    fn composite_strokes_draws_visible_amber_pixels_with_dark_halo() {
        let crop = ScreenRect::new(0.0, 0.0, 200.0, 200.0);
        let mut img = RgbaImage::new(200, 200, [255, 255, 255, 255].repeat(200 * 200)).unwrap();
        let stroke = Stroke {
            points: vec![
                StrokePoint { x: 40.0, y: 100.0 },
                StrokePoint { x: 160.0, y: 100.0 },
            ],
            color: DrawColor::Amber,
            width_pt: 5.0,
            finished_at_ms: 1000,
        };
        composite_strokes(&mut img, crop, &[stroke]);

        let center_idx = (100 * 200 + 100) * 4;
        assert_eq!(&img.rgba[center_idx..center_idx + 4], &[255, 207, 153, 255]);
        // 4 px away from centerline should show darkened halo on white background.
        let halo_idx = (96 * 200 + 100) * 4;
        assert!(img.rgba[halo_idx] < 200 && img.rgba[halo_idx + 1] < 200);
    }

    #[test]
    fn draw_session_enforces_max_captures_undo_remove_and_cleans_temp_files() {
        let capturer = MockCapturer {
            calls: AtomicUsize::new(0),
        };
        let bounds = ScreenRect::new(0.0, 0.0, 1440.0, 900.0);
        let mut session = DrawSession::new();

        for i in 0..MAX_DRAW_CAPTURES {
            let stroke = circle_stroke(200.0 + i as f64 * 120.0, 300.0, 35.0, (i as u64 + 1) * 2000);
            let idx = session
                .commit_stroke(stroke, bounds, None, &capturer)
                .unwrap()
                .unwrap();
            assert_eq!(idx, i);
        }
        assert_eq!(session.len(), MAX_DRAW_CAPTURES);
        let extra = circle_stroke(500.0, 500.0, 40.0, 30_000);
        assert!(session.commit_stroke(extra, bounds, None, &capturer).is_err());

        let first_path = session.captures()[0].temp_path.clone().unwrap();
        assert!(first_path.exists());
        let first_id = session.captures()[0].id.clone();
        assert!(session.remove(&first_id));
        assert!(!first_path.exists());

        assert!(session.undo_last());
        assert_eq!(session.len(), MAX_DRAW_CAPTURES - 2);

        let dir = session.temp_dir.clone().unwrap();
        session.clear();
        assert!(!dir.exists());
    }
}
