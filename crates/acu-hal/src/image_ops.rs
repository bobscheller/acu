//! Coordinate denormalization and low-latency screenshot transcoding helpers.

use std::io::Cursor;

use acu_proto::DisplayInfo;
use anyhow::{Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::{ImageEncoder, ImageFormat, ImageReader};

/// Map Gemini normalized `0..999` coordinates to display-local logical pixels.
pub fn denormalize_point(norm_x: f64, norm_y: f64, display: &DisplayInfo) -> (i32, i32) {
    let nx = if norm_x.is_nan() {
        0.0
    } else {
        norm_x.clamp(0.0, 999.0)
    };
    let ny = if norm_y.is_nan() {
        0.0
    } else {
        norm_y.clamp(0.0, 999.0)
    };
    let w = display.logical_width.max(1) as f64;
    let h = display.logical_height.max(1) as f64;
    let max_x = display.logical_width.max(1) as i32 - 1;
    let max_y = display.logical_height.max(1) as i32 - 1;

    let px = ((nx / 1000.0) * w).round() as i32;
    let py = ((ny / 1000.0) * h).round() as i32;
    (px.clamp(0, max_x), py.clamp(0, max_y))
}

/// Resize and encode raw capture bytes (PNG, JPEG, or PPM from `grim -t ppm -`).
///
/// When `raw_bytes` is already in the requested PNG/JPEG format and fits within
/// `max_long_edge`, returns the original bytes untouched (zero-reencode passthrough).
///
/// Returns `(encoded_bytes, mime_type, width, height)`.
pub fn transcode_captured_image(
    raw_bytes: &[u8],
    max_long_edge: u32,
    output_format: &str,
    jpeg_quality: u8,
) -> Result<(Vec<u8>, String, u32, u32)> {
    let want_jpeg = output_format.eq_ignore_ascii_case("jpeg")
        || output_format.eq_ignore_ascii_case("jpg");
    let target_mime = if want_jpeg { "image/jpeg" } else { "image/png" };

    let guessed = image::guess_format(raw_bytes).context("Failed to detect captured image format")?;
    let reader = ImageReader::with_format(Cursor::new(raw_bytes), guessed);
    let (src_w, src_h) = reader
        .into_dimensions()
        .context("Failed to read captured image dimensions")?;

    let long_edge = src_w.max(src_h);
    let needs_resize = max_long_edge > 0 && long_edge > max_long_edge;

    if !needs_resize
        && ((want_jpeg && guessed == ImageFormat::Jpeg)
            || (!want_jpeg && guessed == ImageFormat::Png))
    {
        return Ok((raw_bytes.to_vec(), target_mime.to_string(), src_w, src_h));
    }

    let img = ImageReader::with_format(Cursor::new(raw_bytes), guessed)
        .decode()
        .context("Failed to decode captured image")?;

    let resized = if needs_resize {
        let ratio = max_long_edge as f64 / long_edge as f64;
        let new_w = ((src_w as f64 * ratio).round() as u32).max(1);
        let new_h = ((src_h as f64 * ratio).round() as u32).max(1);
        if img.width() == new_w && img.height() == new_h {
            img
        } else {
            img.resize_exact(new_w, new_h, FilterType::Triangle)
        }
    } else {
        img
    };

    let rgb = match resized {
        image::DynamicImage::ImageRgb8(buf) => buf,
        other => other.into_rgb8(),
    };
    let out_w = rgb.width();
    let out_h = rgb.height();
    let mut out = Vec::with_capacity((out_w * out_h) as usize);

    if want_jpeg {
        let q = jpeg_quality.clamp(1, 100);
        let mut encoder = JpegEncoder::new_with_quality(&mut out, q);
        encoder
            .encode(rgb.as_raw(), out_w, out_h, image::ExtendedColorType::Rgb8)
            .context("Failed to encode JPEG image")?;
    } else {
        let encoder =
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::NoFilter);
        encoder
            .write_image(rgb.as_raw(), out_w, out_h, image::ExtendedColorType::Rgb8)
            .context("Failed to encode PNG image")?;
    }

    Ok((out, target_mime.to_string(), out_w, out_h))
}
