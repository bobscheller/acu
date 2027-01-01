//! Omarchy Linux (Hyprland / Wayland) Hardware Abstraction Layer backend.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acu_proto::traits::BackendHooks;
use acu_proto::{
    ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo, OverrideHook, PlatformBackend,
};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use once_cell::sync::{Lazy, OnceCell};
use regex::Regex;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::task::JoinHandle;

use crate::image_ops::{denormalize_point, transcode_captured_image};

#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixStream;

#[cfg(target_os = "linux")]
use crate::wayland_ffi::{
    resolve_evdev_key, WaylandVirtualInput, AXIS_HORIZONTAL, AXIS_VERTICAL, BTN_LEFT, BTN_MIDDLE,
    BTN_RIGHT,
};

static MONOTONIC_EPOCH: OnceCell<Instant> = OnceCell::new();

static VIRTUAL_NAME_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,32}$").expect("valid virtual name regex"));
static VIRTUAL_MODE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\d{3,5}x\d{3,5}@\d{2,3}$").expect("valid virtual mode regex"));

const DEFAULT_MOUSE_THRESHOLD_PX: f64 = 24.0;
const ESCAPE_DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(400);
const WATCHDOG_INTERVAL: Duration = Duration::from_millis(20); // 50 Hz
const DEFAULT_GRACE: Duration = Duration::from_millis(80);
const SMOOTH_STEP_GRACE: Duration = Duration::from_millis(60);
const SMOOTH_TOTAL_GRACE: Duration = Duration::from_millis(150);

fn monotonic_secs() -> f64 {
    let epoch = MONOTONIC_EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_secs_f64()
}

/// Validate a Hyprland virtual display name against `^[A-Za-z0-9_-]{1,32}$`.
pub fn validate_virtual_display_name(name: &str) -> Result<()> {
    if !VIRTUAL_NAME_RE.is_match(name) {
        bail!("Invalid virtual display name: {name:?}");
    }
    Ok(())
}

/// Validate a Hyprland virtual display mode against `^\d{3,5}x\d{3,5}@\d{2,3}$`.
pub fn validate_virtual_display_mode(mode: &str) -> Result<()> {
    if !VIRTUAL_MODE_RE.is_match(mode) {
        bail!("Invalid virtual display mode: {mode:?}");
    }
    Ok(())
}

#[cfg(unix)]
fn hypr_socket_path() -> Result<PathBuf> {
    let runtime = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let uid = unsafe { libc::getuid() };
            format!("/run/user/{uid}")
        });
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .filter(|s| !s.is_empty())
        .context("HYPRLAND_INSTANCE_SIGNATURE is not set.")?;
    Ok(PathBuf::from(runtime)
        .join("hypr")
        .join(sig)
        .join(".socket.sock"))
}

const DISPLAYS_CACHE_TTL: Duration = Duration::from_millis(2000);

struct SharedState {
    hooks: BackendHooks,
    override_cb: Option<OverrideHook>,
    expected_global_pos: Option<(f64, f64)>,
    grace_until: Option<Instant>,
    last_escape: Option<Instant>,
    displays_cache: Option<(Instant, Vec<DisplayInfo>)>,
    #[cfg(target_os = "linux")]
    wl_input: Option<Arc<WaylandVirtualInput>>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            hooks: BackendHooks::default(),
            override_cb: None,
            expected_global_pos: None,
            grace_until: None,
            last_escape: None,
            displays_cache: None,
            #[cfg(target_os = "linux")]
            wl_input: None,
        }
    }
}

/// Zero-root Wayland/Hyprland backend using Hyprland IPC, `grim`, and wlroots virtual input.
pub struct HyprlandBackend {
    inner: Arc<Mutex<SharedState>>,
    monitoring_active: Arc<AtomicBool>,
    monitoring_virtual: Arc<AtomicBool>,
    override_triggered: Arc<AtomicBool>,
    mouse_threshold_px: f64,
    watchdog_task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl Default for HyprlandBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl HyprlandBackend {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SharedState::default())),
            monitoring_active: Arc::new(AtomicBool::new(false)),
            monitoring_virtual: Arc::new(AtomicBool::new(false)),
            override_triggered: Arc::new(AtomicBool::new(false)),
            mouse_threshold_px: DEFAULT_MOUSE_THRESHOLD_PX,
            watchdog_task: tokio::sync::Mutex::new(None),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, SharedState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(target_os = "linux")]
    fn get_wl_input(&self) -> Result<Arc<WaylandVirtualInput>> {
        let mut st = self.lock_state();
        if let Some(wl) = st.wl_input.as_ref() {
            return Ok(Arc::clone(wl));
        }
        let wl = Arc::new(WaylandVirtualInput::connect()?);
        st.wl_input = Some(Arc::clone(&wl));
        Ok(wl)
    }

    #[cfg(unix)]
    async fn hypr_ipc(&self, command: &str) -> Result<String> {
        let sock_path = hypr_socket_path()?;
        let mut stream = UnixStream::connect(&sock_path)
            .await
            .with_context(|| format!("Failed to connect to Hyprland socket at {}", sock_path.display()))?;
        stream.write_all(command.as_bytes()).await?;
        stream.flush().await?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    #[cfg(not(unix))]
    async fn hypr_ipc(&self, _command: &str) -> Result<String> {
        bail!("Hyprland IPC is only supported on Unix systems.")
    }

    fn record_synthetic_move(&self, display: &DisplayInfo, local_x: i32, local_y: i32, grace: Duration) {
        let target_deadline = Instant::now() + grace;
        let mut st = self.lock_state();
        st.expected_global_pos = Some(((display.x + local_x) as f64, (display.y + local_y) as f64));
        st.grace_until = match st.grace_until {
            Some(existing) if existing > target_deadline => Some(existing),
            _ => Some(target_deadline),
        };
    }

    async fn emit_cursor(&self, kind: &str, px: i32, py: i32, display: &DisplayInfo) {
        let hook = self.lock_state().hooks.on_cursor_event.clone();
        if let Some(cb) = hook {
            cb(kind.to_string(), px, py, display.name.clone()).await;
        }
    }

    fn release_held_sync(&self) {
        #[cfg(target_os = "linux")]
        {
            let wl = self.lock_state().wl_input.clone();
            if let Some(wl) = wl {
                let _ = wl.release_all();
            }
        }
    }

    fn arg_f64(args: &Value, key: &str) -> Result<f64> {
        args.get(key)
            .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
            .with_context(|| format!("Missing or invalid numeric argument {key:?}"))
    }

    fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
        args.get(key)
            .and_then(Value::as_str)
            .with_context(|| format!("Missing or invalid string argument {key:?}"))
    }

    #[cfg(target_os = "linux")]
    async fn smooth_move(
        &self,
        wl: &WaylandVirtualInput,
        display: &DisplayInfo,
        target_x: i32,
        target_y: i32,
        steps: usize,
    ) -> Result<()> {
        // Fast path: warp directly with zero cursor-position IPC query and zero sleep.
        if steps <= 1 {
            self.record_synthetic_move(display, target_x, target_y, DEFAULT_GRACE);
            wl.pointer_move_abs(
                &display.name,
                target_x,
                target_y,
                display.logical_width,
                display.logical_height,
            )?;
            return Ok(());
        }

        let existing = self.lock_state().expected_global_pos;
        let (start_x, start_y) = if let Some((gx, gy)) = existing {
            ((gx - display.x as f64).round() as i32, (gy - display.y as f64).round() as i32)
        } else {
            let (cur_gx, cur_gy) = self.get_cursor_pos().await.unwrap_or((display.x as f64, display.y as f64));
            let max_x = display.logical_width.max(1) as i32 - 1;
            let max_y = display.logical_height.max(1) as i32 - 1;
            (
                ((cur_gx - display.x as f64).round() as i32).clamp(0, max_x),
                ((cur_gy - display.y as f64).round() as i32).clamp(0, max_y),
            )
        };

        let dist = ((target_x - start_x) as f64).hypot((target_y - start_y) as f64);
        if dist < 4.0 {
            self.record_synthetic_move(display, target_x, target_y, DEFAULT_GRACE);
            wl.pointer_move_abs(
                &display.name,
                target_x,
                target_y,
                display.logical_width,
                display.logical_height,
            )?;
            return Ok(());
        }

        {
            let mut st = self.lock_state();
            st.grace_until = Some(Instant::now() + SMOOTH_TOTAL_GRACE);
        }

        for i in 1..=steps {
            if self.override_triggered.load(Ordering::SeqCst) {
                return Ok(());
            }
            let t = i as f64 / steps as f64;
            let ix = (start_x as f64 + (target_x - start_x) as f64 * t).round() as i32;
            let iy = (start_y as f64 + (target_y - start_y) as f64 * t).round() as i32;
            let grace = if i == steps { DEFAULT_GRACE } else { SMOOTH_STEP_GRACE };
            self.record_synthetic_move(display, ix, iy, grace);
            wl.pointer_move_abs(
                &display.name,
                ix,
                iy,
                display.logical_width,
                display.logical_height,
            )?;
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
        Ok(())
    }

    async fn interruptible_wait(&self, args: &Value) -> ActionReceipt {
        let raw_s = args
            .get("seconds")
            .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
            .unwrap_or(1.0);
        let seconds = raw_s.clamp(0.0, 30.0);
        let deadline = Instant::now() + Duration::from_secs_f64(seconds);
        let mut details = HashMap::new();
        while Instant::now() < deadline {
            if self.override_triggered.load(Ordering::SeqCst) {
                details.insert("aborted".to_string(), Value::Bool(true));
                return ActionReceipt {
                    action: "wait".to_string(),
                    executed: false,
                    actual_x: None,
                    actual_y: None,
                    details,
                };
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(rem.min(Duration::from_millis(30))).await;
        }
        details.insert("seconds".to_string(), json!(seconds));
        ActionReceipt {
            action: "wait".to_string(),
            executed: true,
            actual_x: None,
            actual_y: None,
            details,
        }
    }

    async fn capture_raw_grim(&self, display: &DisplayInfo, want_jpeg: bool) -> Result<Vec<u8>> {
        let mut cmd = Command::new("grim");
        cmd.arg("-o").arg(&display.name);
        if want_jpeg {
            // Never pass `grim -s`: empirically ~4x slower on Hyprland than full capture + Rust resize.
            cmd.args(["-t", "jpeg", "-q", "70", "-"]);
        } else {
            cmd.args(["-t", "ppm", "-"]);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        let output = cmd
            .output()
            .await
            .with_context(|| format!("Failed to spawn grim for {}", display.name))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("grim capture failed for {}: {}", display.name, stderr.trim());
        }
        Ok(output.stdout)
    }
}

#[async_trait]
impl PlatformBackend for HyprlandBackend {
    fn platform_name(&self) -> &'static str {
        "Hyprland"
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>> {
        {
            let st = self.lock_state();
            if let Some((cached_at, ref list)) = st.displays_cache {
                if cached_at.elapsed() < DISPLAYS_CACHE_TTL {
                    return Ok(list.clone());
                }
            }
        }
        let raw = self.hypr_ipc("j/monitors").await?;
        let items: Vec<Value> =
            serde_json::from_str(&raw).context("Failed to parse Hyprland j/monitors JSON")?;
        let mut displays = Vec::with_capacity(items.len());
        for m in items {
            if m.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let mut phys_w = m.get("width").and_then(Value::as_u64).unwrap_or(1) as u32;
            let mut phys_h = m.get("height").and_then(Value::as_u64).unwrap_or(1) as u32;
            let transform = m.get("transform").and_then(Value::as_i64).unwrap_or(0);
            if matches!(transform, 1 | 3 | 5 | 7) {
                std::mem::swap(&mut phys_w, &mut phys_h);
            }
            let scale = m
                .get("scale")
                .and_then(Value::as_f64)
                .filter(|s| *s > 0.0)
                .unwrap_or(1.0);
            let logical_w = ((phys_w as f64 / scale).round() as u32).max(1);
            let logical_h = ((phys_h as f64 / scale).round() as u32).max(1);
            let name = m
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let id = match m.get("id") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => name.clone(),
            };
            displays.push(DisplayInfo {
                id,
                x: m.get("x").and_then(Value::as_i64).unwrap_or(0) as i32,
                y: m.get("y").and_then(Value::as_i64).unwrap_or(0) as i32,
                logical_width: logical_w,
                logical_height: logical_h,
                physical_width: phys_w,
                physical_height: phys_h,
                scale,
                is_focused: m.get("focused").and_then(Value::as_bool).unwrap_or(false),
                is_virtual: name.starts_with("ACU-") || name.starts_with("HEADLESS-"),
                name,
            });
        }
        self.lock_state().displays_cache = Some((Instant::now(), displays.clone()));
        Ok(displays)
    }

    async fn get_cursor_pos(&self) -> Result<(f64, f64)> {
        let raw = self.hypr_ipc("j/cursorpos").await?;
        let data: Value =
            serde_json::from_str(&raw).context("Failed to parse Hyprland j/cursorpos JSON")?;
        let x = Self::arg_f64(&data, "x")?;
        let y = Self::arg_f64(&data, "y")?;
        Ok((x, y))
    }

    async fn get_active_window(&self) -> Result<ActiveWindowInfo> {
        let raw = self.hypr_ipc("j/activewindow").await?;
        let data: Value =
            serde_json::from_str(&raw).context("Failed to parse Hyprland j/activewindow JSON")?;
        let Some(obj) = data.as_object() else {
            return Ok(ActiveWindowInfo::default());
        };
        if obj.is_empty() {
            return Ok(ActiveWindowInfo::default());
        }
        Ok(ActiveWindowInfo {
            title: obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            app_class: obj
                .get("class")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            pid: obj.get("pid").and_then(Value::as_i64),
            address: obj
                .get("address")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            display_name: String::new(),
            floating: obj.get("floating").and_then(Value::as_bool).unwrap_or(false),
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
        let (before_hook, after_hook) = {
            let st = self.lock_state();
            (
                st.hooks.before_clean_capture.clone(),
                st.hooks.after_clean_capture.clone(),
            )
        };
        let need_clean_hook = clean && !display.is_virtual && before_hook.is_some();
        if need_clean_hook {
            if let Some(before) = before_hook {
                let _ = before().await;
            }
        }

        let want_jpeg = output_format.eq_ignore_ascii_case("jpeg")
            || output_format.eq_ignore_ascii_case("jpg");
        let capture_res = self.capture_raw_grim(&display, want_jpeg).await;

        if need_clean_hook {
            if let Some(after) = after_hook {
                let _ = after().await;
            }
        }

        let raw_bytes = capture_res?;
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

    #[cfg(target_os = "linux")]
    async fn actuate(
        &self,
        action: &str,
        args: &Value,
        display: &DisplayInfo,
    ) -> Result<ActionReceipt> {
        if action == "take_screenshot" {
            return Ok(ActionReceipt::ok(action));
        }
        if action == "wait" {
            return Ok(self.interruptible_wait(args).await);
        }

        let wl = self.get_wl_input()?;

        match action {
            "click" | "double_click" | "triple_click" | "middle_click" | "right_click"
            | "mouse_down" | "mouse_up" | "move" => {
                let (px, py) =
                    denormalize_point(Self::arg_f64(args, "x")?, Self::arg_f64(args, "y")?, display);
                self.emit_cursor("move", px, py, display).await;
                self.smooth_move(&wl, display, px, py, 1).await?;
                if self.override_triggered.load(Ordering::SeqCst) {
                    return Ok(ActionReceipt {
                        action: action.to_string(),
                        executed: false,
                        actual_x: Some(px),
                        actual_y: Some(py),
                        details: HashMap::new(),
                    });
                }
                if action == "move" {
                    return Ok(ActionReceipt {
                        action: action.to_string(),
                        executed: true,
                        actual_x: Some(px),
                        actual_y: Some(py),
                        details: HashMap::new(),
                    });
                }

                self.emit_cursor("click", px, py, display).await;
                match action {
                    "mouse_down" => wl.pointer_button(&display.name, BTN_LEFT, true)?,
                    "mouse_up" => wl.pointer_button(&display.name, BTN_LEFT, false)?,
                    "right_click" => {
                        wl.pointer_button(&display.name, BTN_RIGHT, true)?;
                        tokio::time::sleep(Duration::from_millis(4)).await;
                        wl.pointer_button(&display.name, BTN_RIGHT, false)?;
                    }
                    "middle_click" => {
                        wl.pointer_button(&display.name, BTN_MIDDLE, true)?;
                        tokio::time::sleep(Duration::from_millis(4)).await;
                        wl.pointer_button(&display.name, BTN_MIDDLE, false)?;
                    }
                    _ => {
                        let repeats = match action {
                            "click" => 1,
                            "double_click" => 2,
                            "triple_click" => 3,
                            _ => 1,
                        };
                        for idx in 0..repeats {
                            if self.override_triggered.load(Ordering::SeqCst) {
                                return Ok(ActionReceipt {
                                    action: action.to_string(),
                                    executed: false,
                                    actual_x: Some(px),
                                    actual_y: Some(py),
                                    details: HashMap::new(),
                                });
                            }
                            wl.pointer_button(&display.name, BTN_LEFT, true)?;
                            tokio::time::sleep(Duration::from_millis(4)).await;
                            wl.pointer_button(&display.name, BTN_LEFT, false)?;
                            if idx + 1 < repeats {
                                tokio::time::sleep(Duration::from_millis(25)).await;
                            }
                        }
                    }
                }
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(px),
                    actual_y: Some(py),
                    details: HashMap::new(),
                })
            }
            "drag_and_drop" => {
                let (sx, sy) = denormalize_point(
                    Self::arg_f64(args, "start_x")?,
                    Self::arg_f64(args, "start_y")?,
                    display,
                );
                let (ex, ey) = denormalize_point(
                    Self::arg_f64(args, "end_x")?,
                    Self::arg_f64(args, "end_y")?,
                    display,
                );
                self.emit_cursor("move", sx, sy, display).await;
                self.smooth_move(&wl, display, sx, sy, 1).await?;
                if self.override_triggered.load(Ordering::SeqCst) {
                    return Ok(ActionReceipt {
                        action: action.to_string(),
                        executed: false,
                        actual_x: Some(sx),
                        actual_y: Some(sy),
                        details: HashMap::new(),
                    });
                }
                self.emit_cursor("click", sx, sy, display).await;
                wl.pointer_button(&display.name, BTN_LEFT, true)?;
                tokio::time::sleep(Duration::from_millis(20)).await;
                self.emit_cursor("move", ex, ey, display).await;
                self.smooth_move(&wl, display, ex, ey, 6).await?;
                wl.pointer_button(&display.name, BTN_LEFT, false)?;
                let mut details = HashMap::new();
                details.insert("start".to_string(), json!([sx, sy]));
                details.insert("end".to_string(), json!([ex, ey]));
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: !self.override_triggered.load(Ordering::SeqCst),
                    actual_x: Some(ex),
                    actual_y: Some(ey),
                    details,
                })
            }
            "scroll" => {
                let (px, py) =
                    denormalize_point(Self::arg_f64(args, "x")?, Self::arg_f64(args, "y")?, display);
                self.emit_cursor("move", px, py, display).await;
                self.smooth_move(&wl, display, px, py, 1).await?;
                self.emit_cursor("scroll", px, py, display).await;

                let direction = args
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("down")
                    .to_ascii_lowercase();
                let mag = args
                    .get("magnitude_in_pixels")
                    .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
                    .unwrap_or(300.0);
                let steps = ((mag / 100.0).round() as usize).max(1);
                let (axis, sign) = match direction.as_str() {
                    "down" => (AXIS_VERTICAL, 1),
                    "up" => (AXIS_VERTICAL, -1),
                    "right" => (AXIS_HORIZONTAL, 1),
                    "left" => (AXIS_HORIZONTAL, -1),
                    other => bail!("Invalid scroll direction: {other:?}"),
                };
                let per_step_px = sign as f64 * (mag / steps as f64);
                for _ in 0..steps {
                    if self.override_triggered.load(Ordering::SeqCst) {
                        return Ok(ActionReceipt {
                            action: action.to_string(),
                            executed: false,
                            actual_x: Some(px),
                            actual_y: Some(py),
                            details: HashMap::new(),
                        });
                    }
                    wl.pointer_scroll(&display.name, axis, per_step_px, sign)?;
                    tokio::time::sleep(Duration::from_millis(4)).await;
                }
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(px),
                    actual_y: Some(py),
                    details: HashMap::new(),
                })
            }
            "type" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                let press_enter = args
                    .get("press_enter")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                wl.type_utf8(text, 4000)?;
                if press_enter {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let code = resolve_evdev_key("return")
                        .context("Missing evdev code for return")?;
                    wl.key_evdev(code, true)?;
                    tokio::time::sleep(Duration::from_millis(12)).await;
                    wl.key_evdev(code, false)?;
                }
                let mut details = HashMap::new();
                details.insert("chars".to_string(), json!(text.chars().count()));
                details.insert("press_enter".to_string(), json!(press_enter));
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: None,
                    actual_y: None,
                    details,
                })
            }
            "press_key" => {
                let key = Self::arg_str(args, "key")?;
                let code = resolve_evdev_key(key)
                    .with_context(|| format!("Unsupported key name for evdev mapping: {key:?}"))?;
                wl.key_evdev(code, true)?;
                tokio::time::sleep(Duration::from_millis(15)).await;
                wl.key_evdev(code, false)?;
                Ok(ActionReceipt::ok(action))
            }
            "key_down" => {
                let key = Self::arg_str(args, "key")?;
                let code = resolve_evdev_key(key)
                    .with_context(|| format!("Unsupported key name for evdev mapping: {key:?}"))?;
                wl.key_evdev(code, true)?;
                Ok(ActionReceipt::ok(action))
            }
            "key_up" => {
                let key = Self::arg_str(args, "key")?;
                let code = resolve_evdev_key(key)
                    .with_context(|| format!("Unsupported key name for evdev mapping: {key:?}"))?;
                wl.key_evdev(code, false)?;
                Ok(ActionReceipt::ok(action))
            }
            "hotkey" => {
                let keys: Vec<String> = args
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if keys.is_empty() {
                    let mut details = HashMap::new();
                    details.insert("error".to_string(), json!("empty keys"));
                    return Ok(ActionReceipt {
                        action: action.to_string(),
                        executed: false,
                        actual_x: None,
                        actual_y: None,
                        details,
                    });
                }
                let mut codes = Vec::with_capacity(keys.len());
                for k in &keys {
                    let c = resolve_evdev_key(k)
                        .with_context(|| format!("Unsupported key name for evdev mapping: {k:?}"))?;
                    codes.push(c);
                }
                for c in &codes {
                    wl.key_evdev(*c, true)?;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                for c in codes.iter().rev() {
                    wl.key_evdev(*c, false)?;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let mut details = HashMap::new();
                details.insert("keys".to_string(), json!(keys));
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: None,
                    actual_y: None,
                    details,
                })
            }
            other => bail!("Unsupported desktop action: {other:?}"),
        }
    }

    #[cfg(not(target_os = "linux"))]
    async fn actuate(
        &self,
        action: &str,
        args: &Value,
        _display: &DisplayInfo,
    ) -> Result<ActionReceipt> {
        if action == "take_screenshot" {
            return Ok(ActionReceipt::ok(action));
        }
        if action == "wait" {
            return Ok(self.interruptible_wait(args).await);
        }
        bail!("Hyprland Wayland input actuation is only available on Linux.")
    }

    async fn release_all_inputs(&self) -> Result<()> {
        self.release_held_sync();
        Ok(())
    }

    fn set_monitoring_active(&self, active: bool, virtual_display: bool) {
        self.monitoring_active.store(active, Ordering::SeqCst);
        self.monitoring_virtual
            .store(virtual_display, Ordering::SeqCst);
        if active {
            self.override_triggered.store(false, Ordering::SeqCst);
            let mut st = self.lock_state();
            st.expected_global_pos = None;
            st.grace_until = Some(Instant::now() + Duration::from_millis(50));
        }
    }

    fn notify_escape_pressed(&self) -> bool {
        let now = Instant::now();
        let (double_tap, override_cb) = {
            let mut st = self.lock_state();
            let prev = st.last_escape;
            st.last_escape = Some(now);
            let triggered = matches!(prev, Some(t) if now.duration_since(t) <= ESCAPE_DOUBLE_TAP_WINDOW);
            (triggered, st.override_cb.clone())
        };
        if double_tap && !self.override_triggered.swap(true, Ordering::SeqCst) {
            self.monitoring_active.store(false, Ordering::SeqCst);
            self.release_held_sync();
            if let Some(cb) = override_cb {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        cb("USER_ESCAPE_OVERRIDE".to_string()).await;
                    });
                }
            }
            return true;
        }
        double_tap
    }

    fn set_hooks(&self, hooks: BackendHooks) {
        let mut st = self.lock_state();
        if hooks.on_override.is_some() {
            st.override_cb = hooks.on_override.clone();
        }
        st.hooks = hooks;
    }

    async fn start_interrupt_watchdog(&self, on_override: OverrideHook) -> Result<()> {
        {
            let mut st = self.lock_state();
            st.override_cb = Some(on_override);
        }
        let mut task_guard = self.watchdog_task.lock().await;
        if let Some(handle) = task_guard.as_ref() {
            if !handle.is_finished() {
                return Ok(());
            }
        }

        let inner = Arc::clone(&self.inner);
        let monitoring_active = Arc::clone(&self.monitoring_active);
        let monitoring_virtual = Arc::clone(&self.monitoring_virtual);
        let override_triggered = Arc::clone(&self.override_triggered);
        let threshold_px = self.mouse_threshold_px;

        let handle = tokio::spawn(async move {
            let mut last_idle_pos: Option<(f64, f64)> = None;
            loop {
                tokio::time::sleep(WATCHDOG_INTERVAL).await;
                if !monitoring_active.load(Ordering::SeqCst)
                    || monitoring_virtual.load(Ordering::SeqCst)
                    || override_triggered.load(Ordering::SeqCst)
                {
                    last_idle_pos = None;
                    continue;
                }

                let pos = match read_cursor_pos_standalone().await {
                    Ok(p) => p,
                    Err(_) => continue,
                };

                let (expected, grace_until) = {
                    let st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    (st.expected_global_pos, st.grace_until)
                };

                let now = Instant::now();
                let trigger_dist = if let Some((ex, ey)) = expected {
                    if matches!(grace_until, Some(g) if now < g) {
                        continue;
                    }
                    let d = (pos.0 - ex).hypot(pos.1 - ey);
                    if d > threshold_px {
                        Some(d)
                    } else {
                        None
                    }
                } else if let Some((lx, ly)) = last_idle_pos {
                    let d = (pos.0 - lx).hypot(pos.1 - ly);
                    if d > threshold_px {
                        Some(d)
                    } else {
                        None
                    }
                } else {
                    last_idle_pos = Some(pos);
                    None
                };

                if let Some(dist) = trigger_dist {
                    if !override_triggered.swap(true, Ordering::SeqCst) {
                        monitoring_active.store(false, Ordering::SeqCst);
                        let (cb, wl) = {
                            let st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            #[cfg(target_os = "linux")]
                            let wl = st.wl_input.clone();
                            #[cfg(not(target_os = "linux"))]
                            let wl: Option<()> = None;
                            (st.override_cb.clone(), wl)
                        };
                        #[cfg(target_os = "linux")]
                        if let Some(wl) = wl {
                            let _ = wl.release_all();
                        }
                        #[cfg(not(target_os = "linux"))]
                        let _ = wl;
                        if let Some(hook) = cb {
                            hook(format!(
                                "USER_MOUSE_OVERRIDE (delta={dist:.1}px > {threshold_px:.0}px)"
                            ))
                            .await;
                        }
                    }
                }
            }
        });

        *task_guard = Some(handle);
        Ok(())
    }

    async fn stop_interrupt_watchdog(&self) -> Result<()> {
        self.monitoring_active.store(false, Ordering::SeqCst);
        let mut task_guard = self.watchdog_task.lock().await;
        if let Some(handle) = task_guard.take() {
            handle.abort();
            let _ = handle.await;
        }
        Ok(())
    }

    async fn create_virtual_display(&self, name: &str, mode: &str) -> Result<DisplayInfo> {
        validate_virtual_display_name(name)?;
        validate_virtual_display_mode(mode)?;

        self.hypr_ipc(&format!("output create headless {name}")).await?;
        self.hypr_ipc(&format!("keyword monitor {name},{mode},auto,1"))
            .await?;
        self.lock_state().displays_cache = None;
        tokio::time::sleep(Duration::from_millis(250)).await;

        #[cfg(target_os = "linux")]
        {
            let wl = self.lock_state().wl_input.clone();
            if let Some(wl) = wl {
                let _ = wl.refresh_outputs();
            }
        }

        let displays = self.list_displays().await?;
        for disp in displays {
            if disp.name == name {
                return Ok(disp);
            }
        }
        bail!("Virtual display {name:?} did not appear in Hyprland monitors.")
    }

    async fn remove_virtual_display(&self, name: &str) -> Result<()> {
        validate_virtual_display_name(name)?;
        let _ = self.hypr_ipc(&format!("output remove {name}")).await;
        self.lock_state().displays_cache = None;
        #[cfg(target_os = "linux")]
        {
            let wl = self.lock_state().wl_input.clone();
            if let Some(wl) = wl {
                let _ = wl.refresh_outputs();
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
async fn read_cursor_pos_standalone() -> Result<(f64, f64)> {
    let sock_path = hypr_socket_path()?;
    let mut stream = UnixStream::connect(&sock_path).await?;
    stream.write_all(b"j/cursorpos").await?;
    stream.flush().await?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await?;
    let data: Value = serde_json::from_slice(&buf)?;
    let x = HyprlandBackend::arg_f64(&data, "x")?;
    let y = HyprlandBackend::arg_f64(&data, "y")?;
    Ok((x, y))
}

#[cfg(not(unix))]
async fn read_cursor_pos_standalone() -> Result<(f64, f64)> {
    bail!("Hyprland IPC is only supported on Unix systems.")
}
