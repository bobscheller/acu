//! Cross-platform trait interfaces for desktop HAL and audio backends.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use futures_like::BoxFuture;
use serde_json::Value;

use crate::models::{ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo};

mod futures_like {
    use std::future::Future;
    use std::pin::Pin;
    pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
}

pub type BeforeCaptureHook = Arc<dyn Fn() -> BoxFuture<'static, Result<()>> + Send + Sync>;
pub type AfterCaptureHook = Arc<dyn Fn() -> BoxFuture<'static, Result<()>> + Send + Sync>;
pub type CursorEventHook =
    Arc<dyn Fn(String, i32, i32, String) -> BoxFuture<'static, ()> + Send + Sync>;
pub type OverrideHook = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default, Clone)]
pub struct BackendHooks {
    pub before_clean_capture: Option<BeforeCaptureHook>,
    pub after_clean_capture: Option<AfterCaptureHook>,
    pub on_cursor_event: Option<CursorEventHook>,
    pub on_override: Option<OverrideHook>,
}

/// OS-agnostic interface for desktop display capture, input actuation, and hardware override detection.
#[async_trait]
pub trait PlatformBackend: Send + Sync {
    fn platform_name(&self) -> &'static str;

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>>;

    async fn resolve_display(&self, display_id: &str) -> Result<DisplayInfo> {
        let displays = self.list_displays().await?;
        if displays.is_empty() {
            anyhow::bail!("No displays detected on {}", self.platform_name());
        }
        let target = display_id.trim();
        if target.is_empty() || target.eq_ignore_ascii_case("focused") {
            if let Some(d) = displays.iter().find(|d| d.is_focused) {
                return Ok(d.clone());
            }
            return Ok(displays[0].clone());
        }
        if let Some(d) = displays.iter().find(|d| d.name == target || d.id == target) {
            return Ok(d.clone());
        }
        anyhow::bail!("Display not found: {:?}", display_id)
    }

    async fn get_cursor_pos(&self) -> Result<(f64, f64)>;

    async fn get_active_window(&self) -> Result<ActiveWindowInfo>;

    async fn capture_frame(
        &self,
        display_id: &str,
        max_long_edge: u32,
        output_format: &str,
        jpeg_quality: u8,
        clean: bool,
    ) -> Result<CapturedFrame>;

    async fn actuate(&self, action: &str, args: &Value, display: &DisplayInfo)
        -> Result<ActionReceipt>;

    async fn release_all_inputs(&self) -> Result<()>;

    fn set_monitoring_active(&self, active: bool, virtual_display: bool);

    fn notify_escape_pressed(&self) -> bool;

    fn set_hooks(&self, _hooks: BackendHooks) {}

    async fn start_interrupt_watchdog(&self, on_override: OverrideHook) -> Result<()>;

    async fn stop_interrupt_watchdog(&self) -> Result<()>;

    async fn create_virtual_display(&self, name: &str, mode: &str) -> Result<DisplayInfo>;

    async fn remove_virtual_display(&self, name: &str) -> Result<()>;
}

/// OS-agnostic bidirectional audio stream (16 kHz mono s16le mic, 24 kHz mono s16le speaker).
#[async_trait]
pub trait AudioBackend: Send + Sync {
    fn driver_name(&self) -> &'static str;
    fn muted(&self) -> bool;
    fn is_playing_output(&self) -> bool;
    async fn start(&self) -> Result<()>;
    async fn stop(&self) -> Result<()>;
    async fn set_muted(&self, muted: bool) -> Result<()>;
    async fn read_mic_chunk(&self) -> Result<Option<Vec<u8>>>;
    async fn write_speaker_pcm(&self, pcm24k: &[u8]) -> Result<()>;
    async fn flush_output(&self) -> Result<()>;
}
