//! Canonical in-memory test doubles (`FakeDesktopBackend`, `MemoryAudioBackend`, `make_test_png`).

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use image::{ImageBuffer, ImageFormat, Rgb};
use serde_json::Value;

use crate::models::{ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo};
use crate::traits::{AudioBackend, BackendHooks, OverrideHook, PlatformBackend};

pub fn make_test_png(width: u32, height: u32, fill: [u8; 3]) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |_, _| Rgb(fill));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

pub fn make_test_jpeg(width: u32, height: u32, fill: [u8; 3], quality: u8) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |_, _| Rgb(fill));
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode_image(&img).unwrap();
    out
}

#[derive(Clone)]
pub struct FakeDesktopBackend {
    inner: Arc<Mutex<FakeState>>,
}

struct FakeState {
    display: DisplayInfo,
    active_window: ActiveWindowInfo,
    frame_bytes: Vec<u8>,
    frame_mime: String,
    actions: Vec<(String, Value)>,
    released_count: usize,
    hooks: BackendHooks,
    monitoring_active: bool,
    monitoring_virtual: bool,
    last_escape: Option<Instant>,
    on_override: Option<OverrideHook>,
}

impl Default for FakeDesktopBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDesktopBackend {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeState {
                display: DisplayInfo {
                    id: "eDP-1".to_string(),
                    name: "eDP-1".to_string(),
                    x: 0,
                    y: 0,
                    logical_width: 1600,
                    logical_height: 1000,
                    physical_width: 2560,
                    physical_height: 1600,
                    scale: 1.6,
                    is_focused: true,
                    is_virtual: false,
                },
                active_window: ActiveWindowInfo {
                    title: "Workspace".to_string(),
                    app_class: "antigravity".to_string(),
                    ..Default::default()
                },
                frame_bytes: make_test_png(800, 500, [24, 24, 30]),
                frame_mime: "image/png".to_string(),
                actions: Vec::new(),
                released_count: 0,
                hooks: BackendHooks::default(),
                monitoring_active: false,
                monitoring_virtual: false,
                last_escape: None,
                on_override: None,
            })),
        }
    }

    pub fn set_active_window(&self, win: ActiveWindowInfo) {
        self.inner.lock().unwrap().active_window = win;
    }

    pub fn set_frame_png(&self, bytes: Vec<u8>) {
        let mut s = self.inner.lock().unwrap();
        s.frame_bytes = bytes;
        s.frame_mime = "image/png".to_string();
    }

    pub fn recorded_actions(&self) -> Vec<(String, Value)> {
        self.inner.lock().unwrap().actions.clone()
    }

    pub fn released_count(&self) -> usize {
        self.inner.lock().unwrap().released_count
    }

    pub async fn trigger_override(&self, reason: &str) {
        let cb = self.inner.lock().unwrap().on_override.clone();
        if let Some(cb) = cb {
            cb(reason.to_string()).await;
        }
    }
}

#[async_trait]
impl PlatformBackend for FakeDesktopBackend {
    fn platform_name(&self) -> &'static str {
        "FakeDesktop"
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>> {
        Ok(vec![self.inner.lock().unwrap().display.clone()])
    }

    async fn get_cursor_pos(&self) -> Result<(f64, f64)> {
        Ok((400.0, 300.0))
    }

    async fn get_active_window(&self) -> Result<ActiveWindowInfo> {
        Ok(self.inner.lock().unwrap().active_window.clone())
    }

    async fn capture_frame(
        &self,
        display_id: &str,
        max_long_edge: u32,
        output_format: &str,
        jpeg_quality: u8,
        clean: bool,
    ) -> Result<CapturedFrame> {
        let disp = self.resolve_display(display_id).await?;
        let (before, after, raw_bytes) = {
            let s = self.inner.lock().unwrap();
            (
                if clean && !disp.is_virtual {
                    s.hooks.before_clean_capture.clone()
                } else {
                    None
                },
                if clean && !disp.is_virtual {
                    s.hooks.after_clean_capture.clone()
                } else {
                    None
                },
                s.frame_bytes.clone(),
            )
        };
        if let Some(b) = before {
            let _ = b().await;
        }
        let img = image::load_from_memory(&raw_bytes)?;
        let (w, h) = (img.width(), img.height());
        let img = if max_long_edge > 0 && w.max(h) > max_long_edge {
            let ratio = max_long_edge as f64 / w.max(h) as f64;
            let nw = ((w as f64 * ratio).round() as u32).max(1);
            let nh = ((h as f64 * ratio).round() as u32).max(1);
            img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let (fw, fh) = (img.width(), img.height());
        let (data, mime_type) = if output_format == "jpeg" {
            let rgb = img.to_rgb8();
            let mut out = Vec::new();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, jpeg_quality);
            enc.encode_image(&rgb)?;
            (out, "image/jpeg".to_string())
        } else {
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, ImageFormat::Png)?;
            (out.into_inner(), "image/png".to_string())
        };
        if let Some(a) = after {
            let _ = a().await;
        }
        Ok(CapturedFrame {
            display: disp,
            data,
            mime_type,
            width: fw,
            height: fh,
            timestamp_s: 0.0,
        })
    }

    async fn actuate(&self, action: &str, args: &Value, _display: &DisplayInfo) -> Result<ActionReceipt> {
        let on_cursor = {
            let mut s = self.inner.lock().unwrap();
            s.actions.push((action.to_string(), args.clone()));
            s.hooks.on_cursor_event.clone()
        };
        if let Some(cb) = on_cursor {
            let x = args.get("x").and_then(Value::as_i64).unwrap_or(500) as i32;
            let y = args.get("y").and_then(Value::as_i64).unwrap_or(500) as i32;
            let intent = args.get("intent").and_then(Value::as_str).unwrap_or("").to_string();
            cb(action.to_string(), x, y, intent).await;
        }
        Ok(ActionReceipt::ok(action))
    }

    async fn release_all_inputs(&self) -> Result<()> {
        self.inner.lock().unwrap().released_count += 1;
        Ok(())
    }

    fn set_monitoring_active(&self, active: bool, virtual_display: bool) {
        let mut s = self.inner.lock().unwrap();
        s.monitoring_active = active;
        s.monitoring_virtual = virtual_display;
    }

    fn notify_escape_pressed(&self) -> bool {
        let mut s = self.inner.lock().unwrap();
        let now = Instant::now();
        if let Some(prev) = s.last_escape {
            if now.duration_since(prev) <= Duration::from_millis(400) {
                s.last_escape = None;
                return true;
            }
        }
        s.last_escape = Some(now);
        false
    }

    fn set_hooks(&self, hooks: BackendHooks) {
        self.inner.lock().unwrap().hooks = hooks;
    }

    async fn start_interrupt_watchdog(&self, on_override: OverrideHook) -> Result<()> {
        self.inner.lock().unwrap().on_override = Some(on_override);
        Ok(())
    }

    async fn stop_interrupt_watchdog(&self) -> Result<()> {
        self.inner.lock().unwrap().on_override = None;
        Ok(())
    }

    async fn create_virtual_display(&self, name: &str, _mode: &str) -> Result<DisplayInfo> {
        Ok(DisplayInfo {
            id: name.to_string(),
            name: name.to_string(),
            x: 2000,
            y: 0,
            logical_width: 1920,
            logical_height: 1080,
            physical_width: 1920,
            physical_height: 1080,
            scale: 1.0,
            is_focused: false,
            is_virtual: true,
        })
    }

    async fn remove_virtual_display(&self, _name: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct MemoryAudioBackend {
    inner: Arc<Mutex<MemAudioState>>,
}

#[derive(Default)]
struct MemAudioState {
    muted: bool,
    mic_queue: VecDeque<Vec<u8>>,
    output_chunks: Vec<Vec<u8>>,
    flush_count: usize,
    playing_until: Option<Instant>,
}

impl MemoryAudioBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_mic_chunk(&self, pcm16k: Vec<u8>) {
        self.inner.lock().unwrap().mic_queue.push_back(pcm16k);
    }

    pub fn output_chunks(&self) -> Vec<Vec<u8>> {
        self.inner.lock().unwrap().output_chunks.clone()
    }

    pub fn flush_count(&self) -> usize {
        self.inner.lock().unwrap().flush_count
    }
}

#[async_trait]
impl AudioBackend for MemoryAudioBackend {
    fn driver_name(&self) -> &'static str {
        "memory"
    }

    fn muted(&self) -> bool {
        self.inner.lock().unwrap().muted
    }

    fn is_playing_output(&self) -> bool {
        let s = self.inner.lock().unwrap();
        s.playing_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    async fn start(&self) -> Result<()> {
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        self.flush_output().await
    }

    async fn set_muted(&self, muted: bool) -> Result<()> {
        self.inner.lock().unwrap().muted = muted;
        Ok(())
    }

    async fn read_mic_chunk(&self) -> Result<Option<Vec<u8>>> {
        let mut s = self.inner.lock().unwrap();
        if s.muted {
            return Ok(None);
        }
        Ok(s.mic_queue.pop_front())
    }

    async fn write_speaker_pcm(&self, pcm24k: &[u8]) -> Result<()> {
        let mut s = self.inner.lock().unwrap();
        s.output_chunks.push(pcm24k.to_vec());
        let dur_s = pcm24k.len() as f64 / (24000.0 * 2.0) + 0.45;
        s.playing_until = Some(Instant::now() + Duration::from_secs_f64(dur_s));
        Ok(())
    }

    async fn flush_output(&self) -> Result<()> {
        let mut s = self.inner.lock().unwrap();
        s.flush_count += 1;
        s.playing_until = None;
        Ok(())
    }
}
