use std::io::Cursor;

use acu_hal::hyprland::HyprlandBackend;
use acu_hal::{denormalize_point, detect_audio_tools, pcm16_rms, transcode_captured_image};
use acu_proto::{DisplayInfo, PlatformBackend};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{ImageEncoder, ImageFormat, ImageReader, Rgb, RgbImage};

fn sample_display() -> DisplayInfo {
    DisplayInfo {
        id: "0".to_string(),
        name: "eDP-1".to_string(),
        x: 0,
        y: 0,
        logical_width: 1920,
        logical_height: 1080,
        physical_width: 3840,
        physical_height: 2160,
        scale: 2.0,
        is_focused: true,
        is_virtual: false,
    }
}

fn make_rgb_image(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
    })
}

fn encode_png(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode png");
    out
}

fn encode_jpeg(img: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode jpeg");
    out
}

fn encode_ppm_p6(img: &RgbImage) -> Vec<u8> {
    let mut out = format!("P6\n{} {}\n255\n", img.width(), img.height()).into_bytes();
    out.extend_from_slice(img.as_raw());
    out
}

#[test]
fn test_denormalize_point() {
    let disp = sample_display();
    assert_eq!(denormalize_point(0.0, 0.0, &disp), (0, 0));
    assert_eq!(denormalize_point(500.0, 500.0, &disp), (960, 540));
    assert_eq!(denormalize_point(999.0, 999.0, &disp), (1918, 1079));
    // Clamping outside 0..999 and NaN safety
    assert_eq!(denormalize_point(-50.0, 5000.0, &disp), (0, 1079));
    assert_eq!(denormalize_point(f64::NAN, 250.0, &disp), (0, 270));
}

#[test]
fn test_transcode_png_passthrough_and_downscale() {
    let img = make_rgb_image(400, 200);
    let png = encode_png(&img);

    // Zero-reencode passthrough when already PNG and <= max_long_edge
    let (out, mime, w, h) = transcode_captured_image(&png, 800, "png", 82).expect("passthrough");
    assert_eq!(mime, "image/png");
    assert_eq!((w, h), (400, 200));
    assert_eq!(out, png, "PNG passthrough must return exact input bytes");

    // Downscale when > max_long_edge
    let (out2, mime2, w2, h2) = transcode_captured_image(&png, 200, "png", 82).expect("downscale");
    assert_eq!(mime2, "image/png");
    assert_eq!((w2, h2), (200, 100));
    assert_eq!(
        image::guess_format(&out2).expect("guess"),
        ImageFormat::Png
    );
}

#[test]
fn test_transcode_jpeg_passthrough_and_downscale() {
    let img = make_rgb_image(640, 360);
    let jpeg = encode_jpeg(&img, 85);

    // Zero-reencode passthrough when already JPEG and <= max_long_edge
    let (out, mime, w, h) = transcode_captured_image(&jpeg, 1280, "jpeg", 80).expect("passthrough");
    assert_eq!(mime, "image/jpeg");
    assert_eq!((w, h), (640, 360));
    assert_eq!(out, jpeg, "JPEG passthrough must return exact input bytes");

    // Downscale + re-encode
    let (out2, mime2, w2, h2) =
        transcode_captured_image(&jpeg, 320, "jpeg", 75).expect("downscale");
    assert_eq!(mime2, "image/jpeg");
    assert_eq!((w2, h2), (320, 180));
    let decoded = ImageReader::new(Cursor::new(&out2))
        .with_guessed_format()
        .expect("guess")
        .decode()
        .expect("decode");
    assert_eq!((decoded.width(), decoded.height()), (320, 180));
}

#[test]
fn test_transcode_ppm_to_png_and_jpeg() {
    let img = make_rgb_image(300, 150);
    let ppm = encode_ppm_p6(&img);

    let (png_out, png_mime, pw, ph) =
        transcode_captured_image(&ppm, 1600, "png", 82).expect("ppm->png");
    assert_eq!(png_mime, "image/png");
    assert_eq!((pw, ph), (300, 150));
    assert_eq!(image::guess_format(&png_out).expect("fmt"), ImageFormat::Png);

    let (jpg_out, jpg_mime, jw, jh) =
        transcode_captured_image(&ppm, 150, "jpeg", 80).expect("ppm->jpeg");
    assert_eq!(jpg_mime, "image/jpeg");
    assert_eq!((jw, jh), (150, 75));
    assert_eq!(
        image::guess_format(&jpg_out).expect("fmt"),
        ImageFormat::Jpeg
    );
}

#[cfg(target_os = "linux")]
#[test]
fn test_resolve_evdev_key() {
    use acu_hal::wayland_ffi::resolve_evdev_key;

    assert_eq!(resolve_evdev_key("escape"), Some(1));
    assert_eq!(resolve_evdev_key("ESC"), Some(1));
    assert_eq!(resolve_evdev_key("return"), Some(28));
    assert_eq!(resolve_evdev_key("Enter"), Some(28));
    assert_eq!(resolve_evdev_key("tab"), Some(15));
    assert_eq!(resolve_evdev_key("space"), Some(57));
    assert_eq!(resolve_evdev_key(" "), Some(57));
    assert_eq!(resolve_evdev_key("backspace"), Some(14));
    assert_eq!(resolve_evdev_key("delete"), Some(111));
    assert_eq!(resolve_evdev_key("super"), Some(125));
    assert_eq!(resolve_evdev_key("meta"), Some(125));
    assert_eq!(resolve_evdev_key("win"), Some(125));
    assert_eq!(resolve_evdev_key("ctrl"), Some(29));
    assert_eq!(resolve_evdev_key("Control_L"), Some(29));
    assert_eq!(resolve_evdev_key("alt"), Some(56));
    assert_eq!(resolve_evdev_key("shift"), Some(42));
    assert_eq!(resolve_evdev_key("Shift-R"), Some(54));
    assert_eq!(resolve_evdev_key("up"), Some(103));
    assert_eq!(resolve_evdev_key("ArrowUp"), Some(103));
    assert_eq!(resolve_evdev_key("down"), Some(108));
    assert_eq!(resolve_evdev_key("left"), Some(105));
    assert_eq!(resolve_evdev_key("right"), Some(106));
    assert_eq!(resolve_evdev_key("PageUp"), Some(104));
    assert_eq!(resolve_evdev_key("page_down"), Some(109));
    assert_eq!(resolve_evdev_key("f1"), Some(59));
    assert_eq!(resolve_evdev_key("f10"), Some(68));
    assert_eq!(resolve_evdev_key("f11"), Some(87));
    assert_eq!(resolve_evdev_key("f12"), Some(88));
    assert_eq!(resolve_evdev_key("a"), Some(30));
    assert_eq!(resolve_evdev_key("Z"), Some(44));
    assert_eq!(resolve_evdev_key("1"), Some(2));
    assert_eq!(resolve_evdev_key("0"), Some(11));
    assert_eq!(resolve_evdev_key(";"), Some(39));
    assert_eq!(resolve_evdev_key("/"), Some(53));
    assert_eq!(resolve_evdev_key("-"), Some(12));
    assert_eq!(resolve_evdev_key("="), Some(13));
    assert_eq!(resolve_evdev_key("nonexistent_key_xyz"), None);
}

#[tokio::test]
async fn test_hyprland_ipc_injection_rejected() {
    let backend = HyprlandBackend::new();

    assert!(backend
        .create_virtual_display("ACU-1; exec id", "1920x1080@60")
        .await
        .is_err());
    assert!(backend
        .create_virtual_display("ACU-1", "1920x1080@60; exec id")
        .await
        .is_err());
    assert!(backend
        .create_virtual_display("ACU 1", "1920x1080@60")
        .await
        .is_err());
    assert!(backend
        .remove_virtual_display("ACU-1; output remove eDP-1")
        .await
        .is_err());
    assert!(backend.remove_virtual_display("../bad").await.is_err());
}

#[test]
fn test_hyprland_double_escape_override() {
    let backend = HyprlandBackend::new();
    backend.set_monitoring_active(true, false);
    assert!(!backend.notify_escape_pressed());
    assert!(backend.notify_escape_pressed());
}

#[test]
fn test_pcm16_rms() {
    assert_eq!(pcm16_rms(&[]), 0.0);
    assert_eq!(pcm16_rms(&[0x42]), 0.0);

    let silence = vec![0u8; 640];
    assert_eq!(pcm16_rms(&silence), 0.0);

    // Constant amplitude 4000 -> RMS = 4000 / 8000 = 0.5
    let mut half = Vec::with_capacity(200);
    for _ in 0..100 {
        half.extend_from_slice(&4000i16.to_le_bytes());
    }
    assert!((pcm16_rms(&half) - 0.5).abs() < 1e-6);

    // Full scale clamps to 1.0
    let mut loud = Vec::with_capacity(200);
    for _ in 0..100 {
        loud.extend_from_slice(&i16::MAX.to_le_bytes());
    }
    assert_eq!(pcm16_rms(&loud), 1.0);
}

#[test]
fn test_detect_audio_tools() {
    let info = detect_audio_tools();
    assert!(info.get("ok").and_then(|v| v.as_bool()).is_some());
    assert_eq!(
        info.get("mode").is_none(),
        true
    );
    let driver = info.get("driver").and_then(|v| v.as_str()).unwrap_or("");
    assert!(
        matches!(
            driver,
            "pipewire" | "pulseaudio" | "wasapi" | "coreaudio" | "unavailable"
        ),
        "unexpected driver: {driver}"
    );
    #[cfg(target_os = "linux")]
    {
        assert!(info.get("record_bin").is_some());
        assert!(info.get("play_bin").is_some());
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert!(info.get("input_device").is_some());
        assert!(info.get("output_device").is_some());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn test_live_wayland_protocol_probe() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("Skipping live Wayland probe: WAYLAND_DISPLAY not set");
        return;
    }
    let res = acu_hal::wayland_ffi::probe_wayland_input();
    println!("probe_wayland_input() = {res}");
    assert_eq!(res.get("mode").and_then(|v| v.as_str()), Some("static_ffi"));
    let protocols = res.get("protocols").expect("protocols object");
    assert!(protocols.get("virtual_pointer").and_then(|v| v.as_bool()).is_some());
    assert!(protocols.get("virtual_keyboard").and_then(|v| v.as_bool()).is_some());
    assert!(protocols.get("seat").and_then(|v| v.as_bool()).is_some());
    assert_eq!(
        res.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "Expected live Wayland compositor to expose virtual pointer/keyboard/seat: {res}"
    );
}


#[test]
fn windows_sandbox_manifest_is_hardened_and_escaped() {
    use acu_hal::windows_sandbox::{build_wsb_manifest, WindowsSandboxConfig};
    use std::path::PathBuf;

    let cfg = WindowsSandboxConfig {
        bin_dir: PathBuf::from(r"C:\Program Files\A&B<acu>\bin"),
        token_dir: PathBuf::from(r"C:\Users\dev\acu-auth"),
        port: 8787,
        memory_mb: 1024, // should clamp up to 2048
        vgpu: false,
    };
    let xml = build_wsb_manifest(&cfg);
    assert!(xml.contains("<MemoryInMB>2048</MemoryInMB>"));
    assert!(xml.contains("<ReadOnly>true</ReadOnly>"));
    assert!(xml.contains("<VGpu>Disable</VGpu>"));
    assert!(xml.contains("<ClipboardRedirection>Disable</ClipboardRedirection>"));
    assert!(xml.contains("A&amp;B&lt;acu&gt;"));
    assert!(xml.contains("--token-file"));
    assert!(xml.contains("C:\\acu\\auth\\token.txt"));
    assert!(!xml.contains("Bearer "));
}
