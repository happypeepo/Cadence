//! Local screen capture, PNG encoding, fast luma downscaling, and private `0600` image storage.
//!
//! Never triggers macOS Screen Recording prompts automatically; callers must use
//! [`request_screen_permission`] only in response to an explicit user button click.

use std::fmt;
use std::io::Write;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use cpui::{Bitmap, ClipboardImage};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self> {
        ensure!(width > 0 && height > 0, "image dimensions must be non-zero");
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .context("image dimensions overflow")?;
        ensure!(
            rgba.len() == expected,
            "expected {} RGBA bytes, got {}",
            expected,
            rgba.len()
        );
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        let bmp = Bitmap::from_rgba(self.width, self.height, self.rgba.clone())
            .context("invalid RGBA buffer for PNG encoding")?;
        let clip = ClipboardImage::from_bitmap(&bmp).context("failed to encode RGBA as PNG")?;
        Ok(clip.into_png())
    }

    /// Fast box-averaged downscale into Rec.709 8-bit luma (`(54*R + 183*G + 19*B) >> 8`).
    pub fn downsample_luma(&self, dst_w: u32, dst_h: u32) -> Vec<u8> {
        let dw = dst_w.max(1) as usize;
        let dh = dst_h.max(1) as usize;
        let sw = self.width as usize;
        let sh = self.height as usize;
        let mut out = vec![0u8; dw * dh];
        for dy in 0..dh {
            let y0 = dy * sh / dh;
            let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
            for dx in 0..dw {
                let x0 = dx * sw / dw;
                let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
                let mut sum: u64 = 0;
                let mut count: u64 = 0;
                for sy in y0..y1 {
                    let row = sy * sw * 4;
                    for sx in x0..x1 {
                        let i = row + sx * 4;
                        let r = self.rgba[i] as u64;
                        let g = self.rgba[i + 1] as u64;
                        let b = self.rgba[i + 2] as u64;
                        sum += (54 * r + 183 * g + 19 * b) >> 8;
                        count += 1;
                    }
                }
                out[dy * dw + dx] = (sum / count.max(1)) as u8;
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl ScreenRect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        }
    }

    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn clamp_to(&self, bounds: ScreenRect) -> ScreenRect {
        let x0 = self.x.max(bounds.x).min(bounds.right());
        let y0 = self.y.max(bounds.y).min(bounds.bottom());
        let x1 = self.right().max(bounds.x).min(bounds.right());
        let y1 = self.bottom().max(bounds.y).min(bounds.bottom());
        ScreenRect::new(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
    }

    pub fn expanded(&self, margin: f64) -> ScreenRect {
        ScreenRect::new(
            self.x - margin,
            self.y - margin,
            self.w + 2.0 * margin,
            self.h + 2.0 * margin,
        )
    }

    pub fn intersects(&self, other: &ScreenRect) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureError {
    PermissionDenied,
    Unavailable(String),
    Failed(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionDenied => {
                write!(f, "Turn on Cadence in System Settings › Privacy & Security › Screen & System Audio Recording, then quit and reopen Cadence.")
            }
            Self::Unavailable(msg) | Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CaptureError {}

pub trait ScreenCapturer: Send + Sync {
    fn has_permission(&self) -> bool;
    fn capture_region(
        &self,
        rect: ScreenRect,
        exclude_window_id: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError>;
    fn capture_display_scaled(
        &self,
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError>;
    fn capture_display_full(&self) -> std::result::Result<RgbaImage, CaptureError>;
}

pub fn has_screen_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::has_permission()
    }
    #[cfg(target_os = "windows")]
    {
        win::has_permission()
    }
    #[cfg(target_os = "linux")]
    {
        linux::has_permission()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Only invoke from an explicit user action button.
pub fn request_screen_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::request_permission()
    }
    #[cfg(target_os = "windows")]
    {
        win::request_permission()
    }
    #[cfg(target_os = "linux")]
    {
        linux::request_permission()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

pub fn main_display_bounds() -> ScreenRect {
    #[cfg(target_os = "macos")]
    {
        mac::main_display_bounds()
    }
    #[cfg(target_os = "windows")]
    {
        win::main_display_bounds()
    }
    #[cfg(target_os = "linux")]
    {
        linux::main_display_bounds()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        ScreenRect::new(0.0, 0.0, 1920.0, 1080.0)
    }
}

#[derive(Default, Clone, Copy)]
pub struct SystemCapturer;

impl ScreenCapturer for SystemCapturer {
    fn has_permission(&self) -> bool {
        has_screen_permission()
    }

    fn capture_region(
        &self,
        rect: ScreenRect,
        exclude_window_id: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        #[cfg(target_os = "macos")]
        {
            mac::capture_region(rect, exclude_window_id)
        }
        #[cfg(target_os = "windows")]
        {
            let _ = exclude_window_id;
            win::capture_region(rect)
        }
        #[cfg(target_os = "linux")]
        {
            linux::capture_region(rect, exclude_window_id)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (rect, exclude_window_id);
            Err(CaptureError::Unavailable(
                "Screen capture overlay is unavailable on this platform.".into(),
            ))
        }
    }

    fn capture_display_scaled(
        &self,
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        #[cfg(target_os = "macos")]
        {
            mac::capture_display_scaled(max_w, max_h)
        }
        #[cfg(target_os = "windows")]
        {
            win::capture_display_scaled(max_w, max_h)
        }
        #[cfg(target_os = "linux")]
        {
            linux::capture_display_scaled(max_w, max_h)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (max_w, max_h);
            Err(CaptureError::Unavailable(
                "Auto-screenshot screen capture is unavailable on this platform.".into(),
            ))
        }
    }

    fn capture_display_full(&self) -> std::result::Result<RgbaImage, CaptureError> {
        #[cfg(target_os = "macos")]
        {
            mac::capture_display_full()
        }
        #[cfg(target_os = "windows")]
        {
            win::capture_display_scaled(1920, 1200)
        }
        #[cfg(target_os = "linux")]
        {
            linux::capture_display_scaled(1920, 1200)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Err(CaptureError::Unavailable(
                "Auto-screenshot screen capture is unavailable on this platform.".into(),
            ))
        }
    }
}

/// Converts BGRA8 scanlines (with arbitrary stride `row_pitch`) into tightly packed RGBA8,
/// downscaling proportionally when `max_w`/`max_h` are set.
pub fn bgra_to_rgba_scaled(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    row_pitch: usize,
    max_w: Option<u32>,
    max_h: Option<u32>,
) -> std::result::Result<RgbaImage, CaptureError> {
    if src_w == 0 || src_h == 0 || row_pitch < (src_w as usize) * 4 {
        return Err(CaptureError::Failed("Invalid BGRA frame dimensions.".into()));
    }
    let needed = (src_h as usize - 1)
        .checked_mul(row_pitch)
        .and_then(|n| n.checked_add((src_w as usize) * 4))
        .ok_or_else(|| CaptureError::Failed("Frame buffer size overflow.".into()))?;
    if bgra.len() < needed {
        return Err(CaptureError::Failed("Truncated BGRA capture buffer.".into()));
    }
    let (dst_w, dst_h) = match (max_w, max_h) {
        (Some(mw), Some(mh)) if src_w > mw || src_h > mh => {
            let scale = (mw.max(1) as f64 / src_w as f64).min(mh.max(1) as f64 / src_h as f64);
            (
                ((src_w as f64 * scale).round() as u32).max(1),
                ((src_h as f64 * scale).round() as u32).max(1),
            )
        }
        _ => (src_w, src_h),
    };
    let mut rgba = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 4);
    for dy in 0..dst_h {
        let sy = (dy as usize * src_h as usize / dst_h as usize).min(src_h as usize - 1);
        let row = &bgra[sy * row_pitch..];
        for dx in 0..dst_w {
            let sx = (dx as usize * src_w as usize / dst_w as usize).min(src_w as usize - 1);
            let off = sx * 4;
            rgba.push(row[off + 2]);
            rgba.push(row[off + 1]);
            rgba.push(row[off]);
            rgba.push(255);
        }
    }
    RgbaImage::new(dst_w, dst_h, rgba).map_err(|e| CaptureError::Failed(e.to_string()))
}

/// Scales an `RgbaImage` proportionally to fit within `max_w x max_h`.
pub fn scale_rgba(img: &RgbaImage, max_w: u32, max_h: u32) -> std::result::Result<RgbaImage, CaptureError> {
    if img.width <= max_w && img.height <= max_h {
        return Ok(img.clone());
    }
    let scale = (max_w.max(1) as f64 / img.width as f64).min(max_h.max(1) as f64 / img.height as f64);
    let dst_w = ((img.width as f64 * scale).round() as u32).max(1);
    let dst_h = ((img.height as f64 * scale).round() as u32).max(1);
    let mut rgba = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 4);
    for dy in 0..dst_h {
        let sy = (dy as usize * img.height as usize / dst_h as usize).min(img.height as usize - 1);
        let row = &img.rgba[sy * img.width as usize * 4..];
        for dx in 0..dst_w {
            let sx = (dx as usize * img.width as usize / dst_w as usize).min(img.width as usize - 1);
            rgba.extend_from_slice(&row[sx * 4..sx * 4 + 4]);
        }
    }
    RgbaImage::new(dst_w, dst_h, rgba).map_err(|e| CaptureError::Failed(e.to_string()))
}

/// Crops an `RgbaImage` to `rect`, clamping bounds safely to the source dimensions.
pub fn crop_rgba(img: &RgbaImage, rect: ScreenRect) -> std::result::Result<RgbaImage, CaptureError> {
    let bounds = ScreenRect::new(0.0, 0.0, img.width as f64, img.height as f64);
    let c = rect.clamp_to(bounds);
    let x0 = (c.x.floor() as u32).min(img.width.saturating_sub(1));
    let y0 = (c.y.floor() as u32).min(img.height.saturating_sub(1));
    let w = (c.w.round() as u32).max(1).min(img.width - x0);
    let h = (c.h.round() as u32).max(1).min(img.height - y0);
    let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for y in y0..(y0 + h) {
        let row_start = (y as usize * img.width as usize + x0 as usize) * 4;
        out.extend_from_slice(&img.rgba[row_start..row_start + (w as usize) * 4]);
    }
    RgbaImage::new(w, h, out).map_err(|e| CaptureError::Failed(e.to_string()))
}

/// Decodes PNG bytes using the pure-Rust `png` crate into opaque RGBA8, optionally downscaled.
pub fn decode_png_bytes(
    bytes: &[u8],
    max_w: Option<u32>,
    max_h: Option<u32>,
) -> std::result::Result<RgbaImage, CaptureError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| CaptureError::Failed(format!("PNG decode failed: {e}")))?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| CaptureError::Failed("PNG buffer overflow".into()))?;
    let mut buf = vec![0u8; buf_len];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| CaptureError::Failed(format!("PNG frame decode failed: {e}")))?;
    let slice = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            let mut v = slice.to_vec();
            for px in v.chunks_exact_mut(4) {
                px[3] = 255;
            }
            v
        }
        png::ColorType::Rgb => slice
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => slice
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], 255])
            .collect(),
        png::ColorType::Grayscale => slice
            .iter()
            .flat_map(|&g| [g, g, g, 255])
            .collect(),
        other => {
            return Err(CaptureError::Failed(format!("Unsupported PNG color type {other:?}")));
        }
    };
    let full = RgbaImage::new(info.width, info.height, rgba)
        .map_err(|e| CaptureError::Failed(e.to_string()))?;
    match (max_w, max_h) {
        (Some(mw), Some(mh)) => scale_rgba(&full, mw, mh),
        _ => Ok(full),
    }
}

/// Atomically writes `png` with `0600` permissions on Unix and refuses symlink targets/parents.
pub fn save_png_private(path: &Path, png: &[u8]) -> Result<()> {
    ensure!(!png.is_empty(), "cannot save empty PNG");
    let parent = path.parent().context("missing parent directory")?;
    std::fs::create_dir_all(parent)?;
    ensure!(!parent.is_symlink(), "capture directory cannot be a symlink");
    if path.exists() {
        ensure!(!path.is_symlink(), "capture target cannot be a symlink");
    }
    let tmp = path.with_extension("png.tmp");
    if tmp.exists() {
        let _ = std::fs::remove_file(&tmp);
    }
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.create_new(true).write(true).open(&tmp)?;
    file.write_all(png)?;
    file.sync_all()?;
    drop(file);
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

/// Sanitize a file stem component to safe ASCII characters.
pub fn sanitize_stem(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        bail_fallback()
    } else {
        out
    }
}

fn bail_fallback() -> String {
    "item".into()
}

pub fn format_offset(offset_s: f64) -> String {
    let total = offset_s.max(0.0).round() as u64;
    let mins = total / 60;
    let secs = total % 60;
    format!("{mins:02}:{secs:02}")
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{CaptureError, RgbaImage, ScreenRect};
    use std::ffi::c_void;
    use std::ptr;

    type CGImageRef = *const c_void;
    type CGContextRef = *const c_void;
    type CGColorSpaceRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    const CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
    const CG_WINDOW_LIST_OPTION_ON_SCREEN_BELOW_WINDOW: u32 = 1 << 2;
    const CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING: u32 = 1 << 0;
    const CG_WINDOW_IMAGE_BEST_RESOLUTION: u32 = 1 << 3;
    const CG_NULL_WINDOW_ID: u32 = 0;

    // kCGImageAlphaPremultipliedLast (1) | kCGBitmapByteOrder32Big (4 << 12 = 16384)
    const BITMAP_INFO_RGBA: u32 = 1 | (4 << 12);
    const CG_INTERPOLATION_MEDIUM: i32 = 4;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
        fn CGMainDisplayID() -> u32;
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CFRelease(cf: *const c_void);
        fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
        fn CGGetDisplaysWithPoint(point: CGPoint, max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> CGRect;
        fn CGWindowListCreateImage(
            screen_bounds: CGRect,
            list_option: u32,
            window_id: u32,
            image_option: u32,
        ) -> CGImageRef;
        fn CGDisplayCreateImage(display: u32) -> CGImageRef;
        fn CGDisplayCreateImageForRect(display: u32, rect: CGRect) -> CGImageRef;
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageRelease(image: CGImageRef);
        fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
        fn CGColorSpaceRelease(space: CGColorSpaceRef);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CGColorSpaceRef,
            bitmap_info: u32,
        ) -> CGContextRef;
        fn CGContextSetInterpolationQuality(ctx: CGContextRef, quality: i32);
        fn CGContextDrawImage(ctx: CGContextRef, rect: CGRect, image: CGImageRef);
        fn CGContextRelease(ctx: CGContextRef);
    }

    pub fn has_permission() -> bool {
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn request_permission() -> bool {
        // macOS shows its prompt only once per app; after that this returns false without asking,
        // so open the Screen Recording settings pane where the user can turn Cadence on.
        let granted = unsafe { CGRequestScreenCaptureAccess() };
        if !granted {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                .spawn();
        }
        granted
    }

    pub fn main_display_bounds() -> ScreenRect {
        let r = unsafe { CGDisplayBounds(CGMainDisplayID()) };
        ScreenRect::new(r.origin.x, r.origin.y, r.size.width.max(1.0), r.size.height.max(1.0))
    }

    /// The display under the centre of `rect` (global coordinates), else the main display.
    fn display_at(rect: ScreenRect) -> u32 {
        let centre = CGPoint { x: rect.x + rect.w / 2.0, y: rect.y + rect.h / 2.0 };
        let (mut id, mut count) = (0u32, 0u32);
        let found = unsafe { CGGetDisplaysWithPoint(centre, 1, &mut id, &mut count) } == 0 && count > 0;
        if found { id } else { unsafe { CGMainDisplayID() } }
    }

    /// The display under the mouse pointer: the screen being worked on, which may not be the main one.
    fn display_under_pointer() -> u32 {
        let ev = unsafe { CGEventCreate(std::ptr::null()) };
        if ev.is_null() {
            return unsafe { CGMainDisplayID() };
        }
        let p = unsafe { CGEventGetLocation(ev) };
        unsafe { CFRelease(ev as *const c_void) };
        display_at(ScreenRect::new(p.x, p.y, 0.0, 0.0))
    }

    struct OwnedImage(CGImageRef);
    impl Drop for OwnedImage {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGImageRelease(self.0) };
            }
        }
    }

    struct OwnedSpace(CGColorSpaceRef);
    impl Drop for OwnedSpace {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGColorSpaceRelease(self.0) };
            }
        }
    }

    struct OwnedContext(CGContextRef);
    impl Drop for OwnedContext {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGContextRelease(self.0) };
            }
        }
    }

    fn cg_image_to_rgba(
        image: CGImageRef,
        max_w: Option<u32>,
        max_h: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        let src_w = unsafe { CGImageGetWidth(image) };
        let src_h = unsafe { CGImageGetHeight(image) };
        if src_w == 0 || src_h == 0 {
            return Err(CaptureError::Failed("Captured image was empty.".into()));
        }
        let (dst_w, dst_h) = match (max_w, max_h) {
            (Some(mw), Some(mh)) if src_w > mw as usize || src_h > mh as usize => {
                let scale = (mw as f64 / src_w as f64).min(mh as f64 / src_h as f64);
                (
                    ((src_w as f64 * scale).round() as usize).max(1),
                    ((src_h as f64 * scale).round() as usize).max(1),
                )
            }
            _ => (src_w, src_h),
        };
        let bytes_per_row = dst_w * 4;
        let mut rgba = vec![0u8; bytes_per_row * dst_h];
        let space = OwnedSpace(unsafe { CGColorSpaceCreateDeviceRGB() });
        if space.0.is_null() {
            return Err(CaptureError::Failed("Failed to allocate RGB color space.".into()));
        }
        let ctx = OwnedContext(unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                dst_w,
                dst_h,
                8,
                bytes_per_row,
                space.0,
                BITMAP_INFO_RGBA,
            )
        });
        if ctx.0.is_null() {
            return Err(CaptureError::Failed("Failed to create bitmap context.".into()));
        }
        unsafe {
            CGContextSetInterpolationQuality(ctx.0, CG_INTERPOLATION_MEDIUM);
            CGContextDrawImage(
                ctx.0,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: dst_w as f64,
                        height: dst_h as f64,
                    },
                },
                image,
            );
        }
        // Desktop captures are opaque surfaces; normalize alpha to 255 for crisp non-premultiplied RGBA.
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        RgbaImage::new(dst_w as u32, dst_h as u32, rgba)
            .map_err(|e| CaptureError::Failed(e.to_string()))
    }

    pub fn capture_region(
        rect: ScreenRect,
        exclude_window_id: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        if !has_permission() {
            return Err(CaptureError::PermissionDenied);
        }
        // Draw can run on any display; clamping to the main one cropped the wrong screen.
        let display = display_at(rect);
        let b = unsafe { CGDisplayBounds(display) };
        let bounds = ScreenRect::new(b.origin.x, b.origin.y, b.size.width.max(1.0), b.size.height.max(1.0));
        let clamped = rect.clamp_to(bounds);
        let cg_rect = CGRect {
            origin: CGPoint {
                x: clamped.x,
                y: clamped.y,
            },
            size: CGSize {
                width: clamped.w.max(1.0),
                height: clamped.h.max(1.0),
            },
        };
        let (opts, wid) = match exclude_window_id {
            Some(w) if w != 0 => (CG_WINDOW_LIST_OPTION_ON_SCREEN_BELOW_WINDOW, w),
            _ => (CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY, CG_NULL_WINDOW_ID),
        };
        let mut img = OwnedImage(unsafe {
            CGWindowListCreateImage(
                cg_rect,
                opts,
                wid,
                CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING | CG_WINDOW_IMAGE_BEST_RESOLUTION,
            )
        });
        if img.0.is_null() {
            // Fallback to display rect capture relative to main display origin.
            let local_rect = CGRect {
                origin: CGPoint {
                    x: (clamped.x - bounds.x).max(0.0),
                    y: (clamped.y - bounds.y).max(0.0),
                },
                size: cg_rect.size,
            };
            img = OwnedImage(unsafe { CGDisplayCreateImageForRect(display, local_rect) });
        }
        if img.0.is_null() {
            return screencapture_fallback(Some(clamped));
        }
        cg_image_to_rgba(img.0, None, None)
    }

    pub fn capture_display_scaled(
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        if !has_permission() {
            return Err(CaptureError::PermissionDenied);
        }
        let display = display_under_pointer();
        let cg_rect = unsafe { CGDisplayBounds(display) };
        let mut img = OwnedImage(unsafe {
            CGWindowListCreateImage(
                cg_rect,
                CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY,
                CG_NULL_WINDOW_ID,
                CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING,
            )
        });
        if img.0.is_null() {
            img = OwnedImage(unsafe { CGDisplayCreateImage(display) });
        }
        if img.0.is_null() {
            let full = screencapture_fallback(None)?;
            let sw = full.width;
            let sh = full.height;
            let scale = (max_w as f64 / sw as f64).min(max_h as f64 / sh as f64).min(1.0);
            let dw = ((sw as f64 * scale).round() as u32).max(1);
            let dh = ((sh as f64 * scale).round() as u32).max(1);
            let mut rgba = Vec::with_capacity((dw * dh * 4) as usize);
            for dy in 0..dh {
                let sy = (dy as usize * sh as usize / dh as usize).min(sh as usize - 1);
                for dx in 0..dw {
                    let sx = (dx as usize * sw as usize / dw as usize).min(sw as usize - 1);
                    let i = (sy * sw as usize + sx) * 4;
                    rgba.extend_from_slice(&full.rgba[i..i + 4]);
                }
            }
            return RgbaImage::new(dw, dh, rgba).map_err(|e| CaptureError::Failed(e.to_string()));
        }
        cg_image_to_rgba(img.0, Some(max_w), Some(max_h))
    }

    pub fn capture_display_full() -> std::result::Result<RgbaImage, CaptureError> {
        // Cap saved full-screen Notetaker shots at 1920x1200 max to stay fast & compact on 5K/Retina displays.
        capture_display_scaled(1920, 1200)
    }

    fn screencapture_fallback(rect: Option<ScreenRect>) -> std::result::Result<RgbaImage, CaptureError> {
        let tmp = std::env::temp_dir().join(format!(
            "cadence-cap-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _guard = Cleanup(tmp.clone());

        let mut cmd = std::process::Command::new("/usr/sbin/screencapture");
        cmd.arg("-x").arg("-o");
        if let Some(r) = rect {
            cmd.arg("-R").arg(format!(
                "{},{},{},{}",
                r.x.round() as i64,
                r.y.round() as i64,
                r.w.round().max(1.0) as i64,
                r.h.round().max(1.0) as i64
            ));
        }
        cmd.arg("-t").arg("png").arg(&tmp);
        let out = cmd
            .output()
            .map_err(|e| CaptureError::Failed(format!("screencapture failed: {e}")))?;
        if !out.status.success() {
            return Err(CaptureError::PermissionDenied);
        }
        let bytes = std::fs::read(&tmp)
            .map_err(|e| CaptureError::Failed(format!("could not read screen capture: {e}")))?;
        let bmp = cpui::Bitmap::from_png(&bytes)
            .map_err(|e| CaptureError::Failed(format!("invalid capture PNG: {e}")))?;
        let (w, h) = bmp.size();
        // Extract RGBA pixels by rendering via ClipboardImage/scale? No: we can decode PNG via png crate?
        // Actually cpui::Bitmap::from_png keeps rgba private, so use CGImage from PNG via CGDataProvider or ImageIO?
        // Or decode via `png`? Let's keep `screencapture_fallback` rare and decode PNG using ImageIO/CoreGraphics?
        // Simpler: `RgbaImage::from_png_via_cg` using CGDataProviderCreateWithData + CGImageCreateWithPNGDataProvider!
        let _ = (w, h);
        decode_png_via_cg(&bytes)
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDataProviderCreateWithData(
            info: *const c_void,
            data: *const c_void,
            size: usize,
            release_data: Option<unsafe extern "C" fn(*mut c_void, *const c_void, usize)>,
        ) -> *const c_void;
        fn CGDataProviderRelease(provider: *const c_void);
        fn CGImageCreateWithPNGDataProvider(
            source: *const c_void,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> CGImageRef;
    }

    fn decode_png_via_cg(bytes: &[u8]) -> std::result::Result<RgbaImage, CaptureError> {
        let provider = unsafe {
            CGDataProviderCreateWithData(ptr::null(), bytes.as_ptr().cast(), bytes.len(), None)
        };
        if provider.is_null() {
            return Err(CaptureError::Failed("CGDataProvider failed".into()));
        }
        let img = OwnedImage(unsafe {
            CGImageCreateWithPNGDataProvider(provider, ptr::null(), false, 0)
        });
        unsafe { CGDataProviderRelease(provider) };
        if img.0.is_null() {
            return Err(CaptureError::Failed("PNG decode failed".into()));
        }
        cg_image_to_rgba(img.0, None, None)
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::{
        IDXGIDevice, IDXGIOutput1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
        DIB_RGB_COLORS, SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    pub fn has_permission() -> bool {
        true
    }

    pub fn request_permission() -> bool {
        true
    }

    pub fn main_display_bounds() -> ScreenRect {
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1) as f64;
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1) as f64;
        ScreenRect::new(0.0, 0.0, w, h)
    }

    pub fn capture_region(rect: ScreenRect) -> std::result::Result<RgbaImage, CaptureError> {
        let clamped = rect.clamp_to(main_display_bounds());
        match capture_dxgi(None, None) {
            Ok(full) => crop_rgba(&full, clamped),
            Err(_) => capture_gdi(Some(clamped), None, None),
        }
    }

    pub fn capture_display_scaled(
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        capture_dxgi(Some(max_w), Some(max_h))
            .or_else(|_| capture_gdi(None, Some(max_w), Some(max_h)))
    }

    fn capture_dxgi(
        max_w: Option<u32>,
        max_h: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| CaptureError::Failed(format!("D3D11CreateDevice: {e}")))?;

            let device = device.ok_or_else(|| CaptureError::Failed("No D3D11 device".into()))?;
            let context = context.ok_or_else(|| CaptureError::Failed("No D3D11 context".into()))?;

            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| CaptureError::Failed(format!("IDXGIDevice: {e}")))?;
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| CaptureError::Failed(format!("GetAdapter: {e}")))?;
            let output = adapter
                .EnumOutputs(0)
                .map_err(|e| CaptureError::Failed(format!("EnumOutputs(0): {e}")))?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| CaptureError::Failed(format!("IDXGIOutput1: {e}")))?;
            let dupl = output1
                .DuplicateOutput(&device)
                .map_err(|e| CaptureError::Failed(format!("DuplicateOutput: {e}")))?;

            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let mut acquired = false;
            for _ in 0..6 {
                match dupl.AcquireNextFrame(80, &mut frame_info, &mut resource) {
                    Ok(()) => {
                        if frame_info.LastPresentTime != 0 {
                            acquired = true;
                            break;
                        }
                        resource = None;
                        let _ = dupl.ReleaseFrame();
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                    Err(e) => return Err(CaptureError::Failed(format!("AcquireNextFrame: {e}"))),
                }
            }
            if !acquired {
                return Err(CaptureError::Failed("DXGI duplication idle timeout".into()));
            }

            let tex: ID3D11Texture2D = resource
                .ok_or_else(|| CaptureError::Failed("Missing DXGI frame resource".into()))?
                .cast()
                .map_err(|e| CaptureError::Failed(format!("DXGI frame texture: {e}")))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;

            let mut staging: Option<ID3D11Texture2D> = None;
            let create_res = device.CreateTexture2D(&desc, None, Some(&mut staging));
            if let Err(e) = create_res {
                let _ = dupl.ReleaseFrame();
                return Err(CaptureError::Failed(format!("CreateTexture2D: {e}")));
            }
            let staging = staging.ok_or_else(|| {
                let _ = dupl.ReleaseFrame();
                CaptureError::Failed("Missing staging texture".into())
            })?;

            context.CopyResource(&staging, &tex);
            let _ = dupl.ReleaseFrame();

            let mut mapped: D3D11_MAPPED_SUBRESOURCE = std::mem::zeroed();
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| CaptureError::Failed(format!("D3D11 Map: {e}")))?;
            let row_pitch = mapped.RowPitch as usize;
            let bytes = (desc.Height as usize).saturating_mul(row_pitch);
            let slice = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), bytes);
            let out = bgra_to_rgba_scaled(slice, desc.Width, desc.Height, row_pitch, max_w, max_h);
            context.Unmap(&staging, 0);
            out
        }
    }

    fn capture_gdi(
        rect: Option<ScreenRect>,
        max_w: Option<u32>,
        max_h: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        let bounds = main_display_bounds();
        let target = rect.unwrap_or(bounds).clamp_to(bounds);
        let x = target.x.round() as i32;
        let y = target.y.round() as i32;
        let w = (target.w.round() as i32).max(1);
        let h = (target.h.round() as i32).max(1);

        unsafe {
            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                return Err(CaptureError::Failed("GetDC failed".into()));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            if mem_dc.is_null() || bmp.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                if !mem_dc.is_null() {
                    DeleteDC(mem_dc);
                }
                ReleaseDC(null_mut(), screen_dc);
                return Err(CaptureError::Failed("GDI bitmap allocation failed".into()));
            }
            let old = SelectObject(mem_dc, bmp);
            let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, x, y, SRCCOPY | CAPTUREBLT) != 0
                || BitBlt(mem_dc, 0, 0, w, h, screen_dc, x, y, SRCCOPY) != 0;

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            };
            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            let rows = if ok {
                GetDIBits(
                    mem_dc,
                    bmp,
                    0,
                    h as u32,
                    bgra.as_mut_ptr().cast(),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(null_mut(), screen_dc);
            let _ = null::<u8>();

            if rows == 0 {
                return Err(CaptureError::Failed("GDI screen BitBlt/GetDIBits failed".into()));
            }
            bgra_to_rgba_scaled(&bgra, w as u32, h as u32, (w as usize) * 4, max_w, max_h)
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::collections::HashMap;
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};

    const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    static PORTAL_SEQ: AtomicU64 = AtomicU64::new(1);
    static SCREENCAST_STATE: Mutex<Option<PortalStream>> = Mutex::new(None);

    struct PortalStream {
        node_id: u32,
        fd: OwnedFd,
    }

    fn is_wayland() -> bool {
        std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"))
    }

    fn has_bin(name: &str) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
    }

    fn portal_available() -> bool {
        Connection::session().ok().is_some_and(|conn| {
            Proxy::new(
                &conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .ok()
            .and_then(|p| p.call::<_, _, bool>("NameHasOwner", &(PORTAL_BUS,)).ok())
            .unwrap_or(false)
        })
    }

    pub fn has_permission() -> bool {
        if !is_wayland() && x11rb::connect(None).is_ok() {
            return true;
        }
        if is_wayland() && (portal_available() || has_bin("grim")) {
            return true;
        }
        x11rb::connect(None).is_ok()
    }

    pub fn request_permission() -> bool {
        if is_wayland() && portal_available() {
            let _ = ensure_portal_screencast();
        }
        has_permission()
    }

    pub fn main_display_bounds() -> ScreenRect {
        if let Ok((conn, screen_num)) = x11rb::connect(None) {
            if let Some(root) = x11rb::connection::Connection::setup(&conn)
                .roots
                .get(screen_num)
            {
                return ScreenRect::new(
                    0.0,
                    0.0,
                    root.width_in_pixels.max(1) as f64,
                    root.height_in_pixels.max(1) as f64,
                );
            }
        }
        ScreenRect::new(0.0, 0.0, 1920.0, 1080.0)
    }

    pub fn capture_region(
        rect: ScreenRect,
        exclude_window_id: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        let bounds = main_display_bounds();
        let clamped = rect.clamp_to(bounds);
        if !is_wayland() {
            if let Ok(img) = capture_x11_rect(clamped, exclude_window_id, None, None) {
                return Ok(img);
            }
        }
        let full = capture_display_scaled(4096, 4096)?;
        crop_rgba(&full, clamped)
    }

    pub fn capture_display_scaled(
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        if !is_wayland() {
            let b = main_display_bounds();
            return capture_x11_rect(b, None, Some(max_w), Some(max_h));
        }

        if let Ok(img) = capture_pipewire_portal(max_w, max_h) {
            return Ok(img);
        }
        if let Ok(img) = capture_portal_screenshot(max_w, max_h) {
            return Ok(img);
        }
        if has_bin("grim") {
            let out = Command::new("grim")
                .args(["-t", "png", "-"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
                .map_err(|e| CaptureError::Failed(format!("grim failed: {e}")))?;
            if out.status.success() && !out.stdout.is_empty() {
                return decode_png_bytes(&out.stdout, Some(max_w), Some(max_h));
            }
        }
        if let Ok((conn, screen_num)) = x11rb::connect(None) {
            let b = x11rb::connection::Connection::setup(&conn)
                .roots
                .get(screen_num)
                .map(|r| {
                    ScreenRect::new(
                        0.0,
                        0.0,
                        r.width_in_pixels.max(1) as f64,
                        r.height_in_pixels.max(1) as f64,
                    )
                })
                .unwrap_or_else(|| ScreenRect::new(0.0, 0.0, 1920.0, 1080.0));
            return capture_x11_rect(b, None, Some(max_w), Some(max_h));
        }

        Err(CaptureError::PermissionDenied)
    }

    fn capture_x11_rect(
        rect: ScreenRect,
        exclude_window_id: Option<u32>,
        max_w: Option<u32>,
        max_h: Option<u32>,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{self, ImageFormat};

        let (conn, screen_num) = x11rb::connect(None)
            .map_err(|e| CaptureError::Unavailable(format!("X11 display unavailable: {e}")))?;
        let root_win = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| CaptureError::Failed("No X11 root screen".into()))?
            .root;
        let x = rect.x.round().max(0.0) as i16;
        let y = rect.y.round().max(0.0) as i16;
        let w = (rect.w.round() as u16).max(1);
        let h = (rect.h.round() as u16).max(1);

        let excluded = exclude_window_id.filter(|&id| id != 0);
        if let Some(wid) = excluded {
            let _ = xproto::unmap_window(&conn, wid);
            let _ = conn.flush();
            let _ = xproto::get_input_focus(&conn).ok().and_then(|c| c.reply().ok());
        }

        let reply_res = xproto::get_image(&conn, ImageFormat::Z_PIXMAP, root_win, x, y, w, h, u32::MAX)
            .map_err(|e| CaptureError::Failed(format!("X11 GetImage: {e}")))
            .and_then(|c| c.reply().map_err(|e| CaptureError::Failed(format!("X11 GetImage reply: {e}"))));

        if let Some(wid) = excluded {
            let _ = xproto::map_window(&conn, wid);
            let _ = conn.flush();
        }

        let reply = reply_res?;
        bgra_to_rgba_scaled(&reply.data, w as u32, h as u32, (w as usize) * 4, max_w, max_h)
    }

    fn wait_portal_response(
        conn: &Connection,
        request_path: &OwnedObjectPath,
    ) -> std::result::Result<HashMap<String, OwnedValue>, CaptureError> {
        let req_proxy = Proxy::new(
            conn,
            PORTAL_BUS,
            request_path.as_str(),
            "org.freedesktop.portal.Request",
        )
        .map_err(|e| CaptureError::Failed(format!("portal request proxy: {e}")))?;
        let mut signals = req_proxy
            .receive_signal("Response")
            .map_err(|e| CaptureError::Failed(format!("portal signal: {e}")))?;
        let msg = signals
            .next()
            .ok_or_else(|| CaptureError::Failed("portal closed without response".into()))?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg
            .body()
            .deserialize()
            .map_err(|e| CaptureError::Failed(format!("portal body decode: {e}")))?;
        if code != 0 {
            return Err(CaptureError::PermissionDenied);
        }
        Ok(results)
    }

    fn capture_portal_screenshot(
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        let conn = Connection::session()
            .map_err(|e| CaptureError::Unavailable(format!("session bus unavailable: {e}")))?;
        let proxy = Proxy::new(
            &conn,
            PORTAL_BUS,
            PORTAL_PATH,
            "org.freedesktop.portal.Screenshot",
        )
        .map_err(|e| CaptureError::Unavailable(format!("Screenshot portal unavailable: {e}")))?;

        let token = format!("cadence_shot_{}", PORTAL_SEQ.fetch_add(1, Ordering::Relaxed));
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(token.as_str()));
        opts.insert("modal", Value::from(false));
        opts.insert("interactive", Value::from(false));

        let req: OwnedObjectPath = proxy
            .call("Screenshot", &("", opts))
            .map_err(|e| CaptureError::Failed(format!("Screenshot portal call: {e}")))?;
        let results = wait_portal_response(&conn, &req)?;
        let uri_val = results
            .get("uri")
            .ok_or_else(|| CaptureError::Failed("Screenshot portal omitted URI".into()))?;
        let uri: &str = uri_val
            .downcast_ref::<&str>()
            .map_err(|_| CaptureError::Failed("Invalid screenshot URI".into()))?;
        let path_str = uri.strip_prefix("file://").unwrap_or(uri);
        let bytes = std::fs::read(path_str)
            .map_err(|e| CaptureError::Failed(format!("reading portal screenshot: {e}")))?;
        let _ = std::fs::remove_file(path_str);
        decode_png_bytes(&bytes, Some(max_w), Some(max_h))
    }

    fn ensure_portal_screencast() -> std::result::Result<(u32, i32), CaptureError> {
        let mut guard = SCREENCAST_STATE.lock().unwrap();
        if let Some(stream) = &*guard {
            return Ok((stream.node_id, stream.fd.as_raw_fd()));
        }
        let conn = Connection::session()
            .map_err(|e| CaptureError::Unavailable(format!("session bus unavailable: {e}")))?;
        let proxy = Proxy::new(
            &conn,
            PORTAL_BUS,
            PORTAL_PATH,
            "org.freedesktop.portal.ScreenCast",
        )
        .map_err(|e| CaptureError::Unavailable(format!("ScreenCast portal unavailable: {e}")))?;

        let sess_tok = format!("cad_sess_{}", PORTAL_SEQ.fetch_add(1, Ordering::Relaxed));
        let req1_tok = format!("cad_req1_{}", PORTAL_SEQ.fetch_add(1, Ordering::Relaxed));
        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
        create_opts.insert("handle_token", Value::from(req1_tok.as_str()));
        let req1: OwnedObjectPath = proxy
            .call("CreateSession", &(create_opts,))
            .map_err(|e| CaptureError::Failed(format!("CreateSession: {e}")))?;
        let res1 = wait_portal_response(&conn, &req1)?;
        let session_path_str: &str = res1
            .get("session_handle")
            .and_then(|v| v.downcast_ref::<&str>().ok())
            .ok_or_else(|| CaptureError::Failed("Missing portal session_handle".into()))?;
        let session_path = OwnedObjectPath::try_from(session_path_str)
            .map_err(|e| CaptureError::Failed(format!("Invalid session path: {e}")))?;

        let req2_tok = format!("cad_req2_{}", PORTAL_SEQ.fetch_add(1, Ordering::Relaxed));
        let mut sel_opts: HashMap<&str, Value<'_>> = HashMap::new();
        sel_opts.insert("handle_token", Value::from(req2_tok.as_str()));
        sel_opts.insert("types", Value::from(1u32)); // MONITOR
        sel_opts.insert("multiple", Value::from(false));
        let req2: OwnedObjectPath = proxy
            .call("SelectSources", &(&session_path, sel_opts))
            .map_err(|e| CaptureError::Failed(format!("SelectSources: {e}")))?;
        let _ = wait_portal_response(&conn, &req2)?;

        let req3_tok = format!("cad_req3_{}", PORTAL_SEQ.fetch_add(1, Ordering::Relaxed));
        let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
        start_opts.insert("handle_token", Value::from(req3_tok.as_str()));
        let req3: OwnedObjectPath = proxy
            .call("Start", &(&session_path, "", start_opts))
            .map_err(|e| CaptureError::Failed(format!("ScreenCast Start: {e}")))?;
        let res3 = wait_portal_response(&conn, &req3)?;

        let streams_val = res3
            .get("streams")
            .ok_or_else(|| CaptureError::Failed("Portal Start returned no streams".into()))?;
        let streams: Vec<(u32, HashMap<String, OwnedValue>)> = streams_val
            .clone()
            .try_into()
            .map_err(|_| CaptureError::Failed("Failed to decode portal PipeWire streams".into()))?;
        let node_id = streams
            .first()
            .map(|(id, _)| *id)
            .ok_or_else(|| CaptureError::Failed("Empty portal PipeWire stream list".into()))?;

        let empty: HashMap<&str, Value<'_>> = HashMap::new();
        let fd: OwnedFd = proxy
            .call("OpenPipeWireRemote", &(&session_path, empty))
            .map_err(|e| CaptureError::Failed(format!("OpenPipeWireRemote: {e}")))?;
        let raw_fd = fd.as_raw_fd();
        *guard = Some(PortalStream { node_id, fd });
        Ok((node_id, raw_fd))
    }

    fn capture_pipewire_portal(
        max_w: u32,
        max_h: u32,
    ) -> std::result::Result<RgbaImage, CaptureError> {
        if !has_bin("gst-launch-1.0") {
            return Err(CaptureError::Unavailable(
                "gst-launch-1.0 required for PipeWire frame capture".into(),
            ));
        }
        use std::os::unix::process::CommandExt;
        let (node_id, raw_fd) = ensure_portal_screencast()?;
        let mut cmd = Command::new("gst-launch-1.0");
        cmd.args([
            "-q",
            "pipewiresrc",
            &format!("fd={raw_fd}"),
            &format!("path={node_id}"),
            "num-buffers=1",
            "!",
            "videoconvert",
            "!",
            "pngenc",
            "!",
            "fdsink",
            "fd=1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(move || {
                unsafe extern "C" {
                    fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int;
                }
                const F_SETFD: std::ffi::c_int = 2;
                fcntl(raw_fd, F_SETFD, 0);
                Ok(())
            });
        }
        let out = cmd
            .output()
            .map_err(|e| CaptureError::Failed(format!("PipeWire gst-launch-1.0: {e}")))?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err(CaptureError::Failed("PipeWire single-frame capture failed".into()));
        }
        decode_png_bytes(&out.stdout, Some(max_w), Some(max_h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_png_roundtrips_dimensions_and_decodes_in_cpui() {
        let mut rgba = Vec::with_capacity(16 * 8 * 4);
        for y in 0..8 {
            for x in 0..16 {
                rgba.extend_from_slice(&[(x * 16) as u8, (y * 32) as u8, 128, 255]);
            }
        }
        let img = RgbaImage::new(16, 8, rgba).unwrap();
        let png = img.to_png().unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let clip = ClipboardImage::from_png(png.clone()).unwrap();
        assert_eq!(clip.size(), (16, 8));
        let bmp = Bitmap::from_png(&png).unwrap();
        assert_eq!(bmp.size(), (16, 8));
    }

    #[test]
    fn downsample_luma_handles_uniform_and_gradient_images() {
        let white = RgbaImage::new(128, 72, [255, 255, 255, 255].repeat(128 * 72)).unwrap();
        let luma = white.downsample_luma(64, 36);
        assert_eq!(luma.len(), 64 * 36);
        assert!(luma.iter().all(|&v| v == 255));

        let mut grad = vec![0u8; 64 * 36 * 4];
        for y in 0..36 {
            for x in 0..64 {
                let i = (y * 64 + x) * 4;
                let v = if x < 32 { 20 } else { 220 };
                grad[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let grad_img = RgbaImage::new(64, 36, grad).unwrap();
        let down = grad_img.downsample_luma(8, 4);
        assert!(down[0] < 30 && down[7] > 200);
    }

    #[test]
    fn save_png_private_sets_0600_and_is_atomic() {
        let dir = std::env::temp_dir().join(format!("cad-screen-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("shot.png");
        let img = RgbaImage::new(2, 2, vec![255, 207, 153, 255].repeat(4)).unwrap();
        let png = img.to_png().unwrap();
        save_png_private(&path, &png).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), png);
        assert!(!path.with_extension("png.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn screen_rect_clamp_and_format_offset() {
        let bounds = ScreenRect::new(0.0, 0.0, 1440.0, 900.0);
        let c = ScreenRect::new(-20.0, 850.0, 100.0, 100.0).clamp_to(bounds);
        assert_eq!(c, ScreenRect::new(0.0, 850.0, 80.0, 50.0));
        assert_eq!(format_offset(0.0), "00:00");
        assert_eq!(format_offset(65.2), "01:05");
    }

    #[test]
    fn bgra_stride_and_png_decode_scale_and_crop_cleanly() {
        // 4x2 BGRA with 24-byte row pitch (8 padding bytes per row).
        let mut bgra = vec![0u8; 24 * 2];
        for y in 0..2 {
            for x in 0..4 {
                let off = y * 24 + x * 4;
                bgra[off] = 10;      // B
                bgra[off + 1] = 20;  // G
                bgra[off + 2] = 200; // R
                bgra[off + 3] = 128; // A (normalized to 255)
            }
        }
        let img = bgra_to_rgba_scaled(&bgra, 4, 2, 24, Some(2), Some(1)).unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(&img.rgba[..4], &[200, 20, 10, 255]);

        let cropped = crop_rgba(
            &RgbaImage::new(4, 4, vec![50, 100, 150, 255].repeat(16)).unwrap(),
            ScreenRect::new(1.0, 1.0, 2.0, 2.0),
        )
        .unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));

        let png = cropped.to_png().unwrap();
        let decoded = decode_png_bytes(&png, None, None).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(&decoded.rgba[..4], &[50, 100, 150, 255]);
    }
}
