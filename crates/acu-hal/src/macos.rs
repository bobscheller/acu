//! macOS 14+ Hardware Abstraction Layer backend (`screencapture` / `osascript`).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use acu_proto::traits::BackendHooks;
use acu_proto::{
    ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo, OverrideHook, PlatformBackend,
};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use once_cell::sync::OnceCell;
use serde_json::{json, Value};
use tokio::process::Command;

use crate::image_ops::{denormalize_point, transcode_captured_image};

/// Tag stamped on synthetic CGEvents (`kCGEventSourceUserData = "ACU1"`).
pub const ACU_EVENT_SOURCE_TAG: u32 = 0x41435531;

const ESCAPE_WINDOW: Duration = Duration::from_millis(400);
static MONOTONIC_EPOCH: OnceCell<Instant> = OnceCell::new();

fn monotonic_secs() -> f64 {
    MONOTONIC_EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Resolve a canonical key name to a macOS Carbon virtual key code.
pub fn resolve_macos_keycode(key_name: &str) -> Option<u32> {
    if key_name == " " {
        return Some(49);
    }
    let trimmed = key_name.trim().to_ascii_lowercase();
    let normalized = trimmed.replace('-', "_");
    let lookup = |k: &str| -> Option<u32> {
        Some(match k {
            "a" => 0, "s" => 1, "d" => 2, "f" => 3, "h" => 4, "g" => 5, "z" => 6, "x" => 7,
            "c" => 8, "v" => 9, "b" => 11, "q" => 12, "w" => 13, "e" => 14, "r" => 15, "y" => 16,
            "t" => 17, "1" => 18, "2" => 19, "3" => 20, "4" => 21, "6" => 22, "5" => 23,
            "=" | "equal" => 24, "9" => 25, "7" => 26, "-" | "minus" => 27, "8" => 28, "0" => 29,
            "]" | "bracketright" => 30, "o" => 31, "u" => 32, "[" | "bracketleft" => 33, "i" => 34,
            "p" => 35, "return" | "enter" => 36, "l" => 37, "j" => 38, "'" | "apostrophe" => 39,
            "k" => 40, ";" | "semicolon" => 41, "\\" | "backslash" => 42, "," | "comma" => 43,
            "/" | "slash" => 44, "n" => 45, "m" => 46, "." | "period" => 47, "tab" => 48,
            "space" | " " => 49, "`" | "grave" => 50, "backspace" | "delete" => 51,
            "escape" | "esc" => 53,
            "command" | "cmd" | "super" | "super_l" | "meta" | "meta_l" | "win" => 55,
            "shift" | "shift_l" | "leftshift" => 56,
            "capslock" | "caps_lock" => 57,
            "option" | "alt" | "alt_l" | "leftalt" => 58,
            "control" | "ctrl" | "control_l" | "ctrl_l" | "leftctrl" => 59,
            "shift_r" | "rightshift" => 60,
            "alt_r" | "rightalt" => 61,
            "control_r" | "ctrl_r" | "rightctrl" => 62,
            "f5" => 96, "f6" => 97, "f7" => 98, "f3" => 99, "f8" => 100, "f9" => 101, "f11" => 103,
            "f10" => 109, "f12" => 111, "home" => 115,
            "pageup" | "page_up" | "prior" => 116,
            "forwarddelete" | "del" => 117,
            "f4" => 118, "end" => 119, "f2" => 120,
            "pagedown" | "page_down" | "next" => 121,
            "f1" => 122,
            "left" | "arrowleft" => 123,
            "right" | "arrowright" => 124,
            "down" | "arrowdown" => 125,
            "up" | "arrowup" => 126,
            _ => return None,
        })
    };
    lookup(&trimmed)
        .or_else(|| lookup(&normalized))
        .or_else(|| lookup(&normalized.replace('_', "")))
}

#[derive(Default)]
pub struct MacOSBackend {
    monitoring_active: AtomicBool,
    override_triggered: AtomicBool,
    last_escape: Mutex<Option<Instant>>,
    hooks: Mutex<BackendHooks>,
}

impl MacOSBackend {
    pub fn new() -> Self {
        Self::default()
    }

    async fn run_osascript(script: &str) -> Result<String> {
        let out = Command::new("osascript")
            .args(["-e", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .context("Failed to execute osascript")?;
        if !out.status.success() {
            bail!("osascript failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

#[async_trait]
impl PlatformBackend for MacOSBackend {
    fn platform_name(&self) -> &'static str {
        "macOS"
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>> {
        let script = r#"tell application "Finder" to get bounds of window of desktop"#;
        let bounds = Self::run_osascript(script).await.unwrap_or_else(|_| "0, 0, 1440, 900".to_string());
        let nums: Vec<i32> = bounds
            .split(',')
            .filter_map(|p| p.trim().parse::<i32>().ok())
            .collect();
        let (x, y, w, h) = if nums.len() == 4 {
            (nums[0], nums[1], (nums[2] - nums[0]).max(1) as u32, (nums[3] - nums[1]).max(1) as u32)
        } else {
            (0, 0, 1440, 900)
        };
        Ok(vec![DisplayInfo {
            id: "0".to_string(),
            name: "Display-1".to_string(),
            x,
            y,
            logical_width: w,
            logical_height: h,
            physical_width: w,
            physical_height: h,
            scale: 1.0,
            is_focused: true,
            is_virtual: false,
        }])
    }

    async fn get_cursor_pos(&self) -> Result<(f64, f64)> {
        bail!("Direct cursor position polling requires CoreGraphics bindings on macOS.")
    }

    async fn get_active_window(&self) -> Result<ActiveWindowInfo> {
        let app = Self::run_osascript(
            r#"tell application "System Events" to get name of first application process whose frontmost is true"#,
        )
        .await
        .unwrap_or_default();
        Ok(ActiveWindowInfo {
            title: app.clone(),
            app_class: app,
            pid: None,
            address: String::new(),
            display_name: String::new(),
            floating: false,
        })
    }

    async fn capture_frame(
        &self,
        display_id: &str,
        max_long_edge: u32,
        output_format: &str,
        jpeg_quality: u8,
        clean: bool,
    ) -> Result<CapturedFrame> {
        let display = self.resolve_display(display_id).await?;
        let (before, after) = {
            let h = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            (h.before_clean_capture.clone(), h.after_clean_capture.clone())
        };
        let need_hook = clean && !display.is_virtual && before.is_some();
        if need_hook {
            if let Some(cb) = before {
                let _ = cb().await;
            }
        }

        let tmp = tempfile::Builder::new().suffix(".png").tempfile()?;
        let rect = format!(
            "{},{},{},{}",
            display.x, display.y, display.logical_width, display.logical_height
        );
        let status = Command::new("screencapture")
            .args(["-x", "-t", "png", "-R", &rect])
            .arg(tmp.path())
            .status()
            .await;

        if need_hook {
            if let Some(cb) = after {
                let _ = cb().await;
            }
        }

        let status = status.context("Failed to spawn screencapture")?;
        if !status.success() {
            bail!("screencapture failed with status {status}");
        }
        let raw_bytes = tokio::fs::read(tmp.path()).await?;
        let (data, mime_type, width, height) =
            transcode_captured_image(&raw_bytes, max_long_edge, output_format, jpeg_quality)?;

        Ok(CapturedFrame {
            display,
            data,
            mime_type,
            width,
            height,
            timestamp_s: monotonic_secs(),
        })
    }

    async fn actuate(&self, action: &str, args: &Value, display: &DisplayInfo) -> Result<ActionReceipt> {
        match action {
            "take_screenshot" => Ok(ActionReceipt::ok(action)),
            "wait" => {
                let secs = args
                    .get("seconds")
                    .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
                    .unwrap_or(1.0)
                    .clamp(0.0, 30.0);
                tokio::time::sleep(Duration::from_secs_f64(secs)).await;
                let mut details = HashMap::new();
                details.insert("seconds".to_string(), json!(secs));
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: None,
                    actual_y: None,
                    details,
                })
            }
            "type" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
                Self::run_osascript(&format!(
                    r#"tell application "System Events" to keystroke "{escaped}""#
                ))
                .await?;
                if args.get("press_enter").and_then(Value::as_bool).unwrap_or(false) {
                    Self::run_osascript(r#"tell application "System Events" to key code 36"#).await?;
                }
                let mut details = HashMap::new();
                details.insert("chars".to_string(), json!(text.chars().count()));
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: None,
                    actual_y: None,
                    details,
                })
            }
            "press_key" => {
                let key = args.get("key").and_then(Value::as_str).context("Missing key")?;
                let kc = resolve_macos_keycode(key)
                    .with_context(|| format!("Unsupported key name for macOS mapping: {key:?}"))?;
                Self::run_osascript(&format!(
                    r#"tell application "System Events" to key code {kc}"#
                ))
                .await?;
                Ok(ActionReceipt::ok(action))
            }
            "click" | "double_click" | "triple_click" | "right_click" | "middle_click"
            | "move" | "mouse_down" | "mouse_up" => {
                let nx = args.get("x").and_then(Value::as_f64).context("Missing x")?;
                let ny = args.get("y").and_then(Value::as_f64).context("Missing y")?;
                let (px, py) = denormalize_point(nx, ny, display);
                bail!(
                    "macOS pointer action {action:?} at ({px}, {py}) requires CoreGraphics CGEvent bindings."
                )
            }
            other => bail!("Unsupported desktop action on macOS stub: {other:?}"),
        }
    }

    async fn release_all_inputs(&self) -> Result<()> {
        Ok(())
    }

    fn set_monitoring_active(&self, active: bool, _virtual_display: bool) {
        self.monitoring_active.store(active, Ordering::SeqCst);
        if active {
            self.override_triggered.store(false, Ordering::SeqCst);
        }
    }

    fn notify_escape_pressed(&self) -> bool {
        let now = Instant::now();
        let mut last = self.last_escape.lock().unwrap_or_else(|e| e.into_inner());
        let prev = *last;
        *last = Some(now);
        matches!(prev, Some(t) if now.duration_since(t) <= ESCAPE_WINDOW)
    }

    fn set_hooks(&self, hooks: BackendHooks) {
        *self.hooks.lock().unwrap_or_else(|e| e.into_inner()) = hooks;
    }

    async fn start_interrupt_watchdog(&self, _on_override: OverrideHook) -> Result<()> {
        Ok(())
    }

    async fn stop_interrupt_watchdog(&self) -> Result<()> {
        self.monitoring_active.store(false, Ordering::SeqCst);
        Ok(())
    }

    async fn create_virtual_display(&self, _name: &str, _mode: &str) -> Result<DisplayInfo> {
        bail!(
            "Headless virtual displays on macOS require a virtual display driver \
             (e.g. BetterDisplay or CGVirtualDisplay private entitlement)."
        )
    }

    async fn remove_virtual_display(&self, _name: &str) -> Result<()> {
        Ok(())
    }
}
