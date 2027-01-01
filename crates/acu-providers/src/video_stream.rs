//! Delta-gated desktop JPEG encoding and sensitive-window privacy blackout frames.

use std::collections::HashMap;
use std::time::Instant;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageFormat, Rgb, RgbImage};

pub const DEFAULT_MAX_LONG_EDGE: u32 = 1024;
pub const DEFAULT_JPEG_QUALITY: u8 = 72;
/// Mean absolute grayscale luma delta threshold on the 0..255 scale (`>= 4.0`).
pub const DEFAULT_DELTA_THRESHOLD: f64 = 4.0;
/// 0.5 FPS heartbeat when the desktop is static.
pub const DEFAULT_IDLE_HEARTBEAT_S: f64 = 2.0;
/// 4.0 FPS minimum interval when active or changing.
pub const DEFAULT_ACTIVE_INTERVAL_S: f64 = 0.25;

/// Compute a `64x36` grayscale luma thumbnail for cheap screen-change detection.
pub fn luma_thumb_64x36(image_bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(image_bytes).ok()?;
    let gray = img.to_luma8();
    Some(image::imageops::resize(&gray, 64, 36, FilterType::Triangle).into_raw())
}

/// Mean absolute difference between two equally sized grayscale byte buffers.
pub fn mean_abs_delta(a: &[u8], b: &[u8]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    sum as f64 / a.len() as f64
}

/// Delta-gated JPEG encoder for low-bandwidth Gemini Live video streaming.
///
/// Downsamples each frame to a `64x36` grayscale luma thumbnail to measure screen
/// change cheaply, emitting JPEG frames up to ~3 FPS during activity/motion and
/// throttling down to a 0.5 FPS heartbeat when static.
pub struct AdaptiveFrameEncoder {
    pub max_long_edge: u32,
    pub jpeg_quality: u8,
    pub delta_threshold: f64,
    pub idle_heartbeat_s: f64,
    pub active_min_interval_s: f64,
    prev_thumb: Option<Vec<u8>>,
    last_sent_s: Option<f64>,
    epoch: Instant,
    cached_blackout: HashMap<String, Vec<u8>>,
}

impl Default for AdaptiveFrameEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveFrameEncoder {
    pub fn new() -> Self {
        Self {
            max_long_edge: DEFAULT_MAX_LONG_EDGE,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            delta_threshold: DEFAULT_DELTA_THRESHOLD,
            idle_heartbeat_s: DEFAULT_IDLE_HEARTBEAT_S,
            active_min_interval_s: DEFAULT_ACTIVE_INTERVAL_S,
            prev_thumb: None,
            last_sent_s: None,
            epoch: Instant::now(),
            cached_blackout: HashMap::new(),
        }
    }

    pub fn with_params(
        max_long_edge: u32,
        jpeg_quality: u8,
        delta_threshold: f64,
        idle_heartbeat_s: f64,
        active_min_interval_s: f64,
    ) -> Self {
        Self {
            max_long_edge,
            jpeg_quality,
            delta_threshold,
            idle_heartbeat_s,
            active_min_interval_s,
            prev_thumb: None,
            last_sent_s: None,
            epoch: Instant::now(),
            cached_blackout: HashMap::new(),
        }
    }

    /// Clear previous frame baseline so the next desktop frame is always emitted.
    pub fn reset(&mut self) {
        self.prev_thumb = None;
        self.last_sent_s = None;
    }

    fn now_s(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Encode an incoming PNG or JPEG screenshot if it passes the rate and luma-delta gates.
    /// Returns `(Some(jpeg_bytes), mean_abs_delta)` when emitted, or `(None, mean_abs_delta)` when skipped.
    pub fn encode_frame(
        &mut self,
        image_bytes: &[u8],
        active: bool,
        now_s: Option<f64>,
    ) -> anyhow::Result<(Option<Vec<u8>>, f64)> {
        let ts = now_s.unwrap_or_else(|| self.now_s());
        let src_fmt = image::guess_format(image_bytes).ok();
        let img = image::load_from_memory(image_bytes)?;
        let (w, h) = (img.width(), img.height());
        let long_edge = w.max(h);

        let rgb = img.to_rgb8();
        let gray = image::DynamicImage::ImageRgb8(rgb.clone()).to_luma8();
        let thumb = image::imageops::resize(&gray, 64, 36, FilterType::Triangle).into_raw();

        let delta = match &self.prev_thumb {
            None => 255.0,
            Some(prev) => {
                let sum: u64 = thumb
                    .iter()
                    .zip(prev.iter())
                    .map(|(&a, &b)| a.abs_diff(b) as u64)
                    .sum();
                sum as f64 / thumb.len() as f64
            }
        };

        let elapsed = self.last_sent_s.map(|prev| ts - prev).unwrap_or(9999.0);
        let min_interval = if active {
            self.active_min_interval_s
        } else {
            0.5
        };

        if self.prev_thumb.is_some() && elapsed < min_interval {
            return Ok((None, delta));
        }

        let should_send = self.prev_thumb.is_none()
            || delta >= self.delta_threshold
            || elapsed >= self.idle_heartbeat_s;
        if !should_send {
            return Ok((None, delta));
        }

        // Reuse incoming JPEG directly if already within max_long_edge.
        if src_fmt == Some(ImageFormat::Jpeg) && long_edge <= self.max_long_edge {
            self.prev_thumb = Some(thumb);
            self.last_sent_s = Some(ts);
            return Ok((Some(image_bytes.to_vec()), delta));
        }

        let resized = if long_edge > self.max_long_edge && self.max_long_edge > 0 {
            let scale = self.max_long_edge as f64 / long_edge as f64;
            let nw = ((w as f64 * scale).round() as u32).max(1);
            let nh = ((h as f64 * scale).round() as u32).max(1);
            image::imageops::resize(&rgb, nw, nh, FilterType::Triangle)
        } else {
            rgb
        };

        let mut out = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut out, self.jpeg_quality);
        enc.encode_image(&resized)?;

        self.prev_thumb = Some(thumb);
        self.last_sent_s = Some(ts);
        Ok((Some(out), delta))
    }

    /// Return a cached solid-black JPEG placeholder frame and reset the desktop diff baseline.
    pub fn build_privacy_blackout_jpeg(&mut self, reason: &str) -> Vec<u8> {
        self.reset();
        if let Some(cached) = self.cached_blackout.get(reason) {
            return cached.clone();
        }
        let img = RgbImage::from_pixel(640, 360, Rgb([0, 0, 0]));
        let mut out = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut out, 70);
        let _ = enc.encode_image(&img);
        self.cached_blackout.insert(reason.to_string(), out.clone());
        out
    }
}
