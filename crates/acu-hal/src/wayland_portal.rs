//! Generic Linux Wayland (GNOME/KDE) xdg-desktop-portal + libei fallback stub.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use acu_proto::{
    ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo, OverrideHook, PlatformBackend,
};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

const ESCAPE_WINDOW: Duration = Duration::from_millis(400);

/// Explicit stub for non-Hyprland Linux desktops (GNOME/KDE ScreenCast + libei).
#[derive(Default)]
pub struct WaylandPortalBackend {
    monitoring_active: AtomicBool,
    last_escape: Mutex<Option<Instant>>,
}

impl WaylandPortalBackend {
    pub fn new() -> Self {
        Self::default()
    }

    fn not_implemented(&self) -> anyhow::Error {
        anyhow!(
            "Non-Hyprland Linux desktop detected (HYPRLAND_INSTANCE_SIGNATURE is not set). \
             acu currently supports Hyprland/Omarchy on Linux, macOS 14+, and Windows 10/11; \
             the generic xdg-desktop-portal ScreenCast + RemoteDesktop/libei backend is a planned stub."
        )
    }
}

#[async_trait]
impl PlatformBackend for WaylandPortalBackend {
    fn platform_name(&self) -> &'static str {
        "Wayland Portal"
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>> {
        Err(self.not_implemented())
    }

    async fn get_cursor_pos(&self) -> Result<(f64, f64)> {
        Err(self.not_implemented())
    }

    async fn get_active_window(&self) -> Result<ActiveWindowInfo> {
        Err(self.not_implemented())
    }

    async fn capture_frame(
        &self,
        _display_id: &str,
        _max_long_edge: u32,
        _output_format: &str,
        _jpeg_quality: u8,
        _clean: bool,
    ) -> Result<CapturedFrame> {
        Err(self.not_implemented())
    }

    async fn actuate(
        &self,
        _action: &str,
        _args: &Value,
        _display: &DisplayInfo,
    ) -> Result<ActionReceipt> {
        Err(self.not_implemented())
    }

    async fn release_all_inputs(&self) -> Result<()> {
        Ok(())
    }

    fn set_monitoring_active(&self, active: bool, _virtual_display: bool) {
        self.monitoring_active.store(active, Ordering::SeqCst);
    }

    fn notify_escape_pressed(&self) -> bool {
        let now = Instant::now();
        let mut last = self.last_escape.lock().unwrap_or_else(|e| e.into_inner());
        let prev = *last;
        *last = Some(now);
        matches!(prev, Some(t) if now.duration_since(t) <= ESCAPE_WINDOW)
    }

    async fn start_interrupt_watchdog(&self, _on_override: OverrideHook) -> Result<()> {
        Err(self.not_implemented())
    }

    async fn stop_interrupt_watchdog(&self) -> Result<()> {
        self.monitoring_active.store(false, Ordering::SeqCst);
        Ok(())
    }

    async fn create_virtual_display(&self, _name: &str, _mode: &str) -> Result<DisplayInfo> {
        Err(self.not_implemented())
    }

    async fn remove_virtual_display(&self, _name: &str) -> Result<()> {
        Err(self.not_implemented())
    }
}
