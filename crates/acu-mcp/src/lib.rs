//! Zero-SDK native MCP server exposing Antigravity Computer Use (`acu`) tools and Control Center UI
//! over local `stdio` or authenticated Streamable HTTP (`2025-03-26`).

pub mod http;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use acu_proto::config::{get_socket_path, MAX_IPC_LINE_BYTES};
use acu_proto::ipc::{read_bounded_line, send_ipc_request};
use anyhow::Result;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;

pub const APP_URI: &str = "ui://acu/control-center.html";
pub const PROTOCOL_VERSION_DEFAULT: &str = "2025-03-26";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];
pub const SERVER_NAME: &str = "acu-mcp";
pub const SERVER_TITLE: &str = "Antigravity Computer Use";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

const EMBEDDED_CONTROL_CENTER_HTML: &str =
    include_str!("../../../plugin/static/control-center.html");

/// Resolve the target daemon IPC socket path and whether it came from `ACU_SOCKET_PATH`.
fn target_socket_path() -> (PathBuf, bool) {
    if let Some(override_val) = std::env::var_os("ACU_SOCKET_PATH") {
        let s = override_val.to_string_lossy();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return (PathBuf::from(trimmed), true);
        }
    }
    (get_socket_path(), false)
}

fn should_auto_start_hud(start_hud: bool) -> bool {
    if !start_hud {
        return false;
    }
    if std::env::var("ACU_NO_AUTO_HUD").ok().as_deref() == Some("1") {
        return false;
    }
    if cfg!(any(target_os = "macos", windows)) {
        return true;
    }
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY")
        .is_some_and(|v| !v.is_empty());
    let has_x11 = std::env::var_os("DISPLAY")
        .is_some_and(|v| !v.is_empty());
    has_wayland || has_x11
}

fn resolve_acu_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate_name = if cfg!(windows) { "acu.exe" } else { "acu" };
            let sibling = dir.join(candidate_name);
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("acu")
}

async fn auto_start_daemon(auto_hud: bool) {
    let bin = resolve_acu_binary();
    let mut cmd = Command::new(bin);
    cmd.arg("start");
    if !auto_hud {
        cmd.arg("--no-hud");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Ok(mut child) = cmd.spawn() {
        let _ = timeout(Duration::from_secs(15), child.wait()).await;
    }
}

async fn rpc(
    method: &str,
    params: Value,
    ensure_running: bool,
    start_hud: bool,
    timeout_dur: Duration,
) -> Result<Value> {
    let (sock_path, is_override) = target_socket_path();
    match send_ipc_request(method, Some(params.clone()), Some(&sock_path), timeout_dur).await {
        Ok(val) => Ok(val),
        Err(err) => {
            if !ensure_running || is_override {
                return Err(err);
            }
            let auto_hud = should_auto_start_hud(start_hud);
            auto_start_daemon(auto_hud).await;
            send_ipc_request(method, Some(params), Some(&sock_path), timeout_dur).await
        }
    }
}

fn ensure_object(val: Value, default_key: &str) -> Value {
    if val.is_object() {
        val
    } else {
        json!({ default_key: val })
    }
}

async fn collect_dashboard_state(include_screenshot: bool, display_id: &str) -> Value {
    let params = json!({
        "include_screenshot": include_screenshot,
        "display": display_id,
        "max_long_edge": 800,
        "jpeg_quality": 70,
        "audit_limit": 25
    });
    match rpc(
        "core.dashboardSnapshot",
        params,
        true,
        true,
        Duration::from_secs(8),
    )
    .await
    {
        Ok(val) if val.is_object() => val,
        Ok(val) => json!({ "result": val }),
        Err(err) => json!({
            "status": {},
            "displays": [],
            "active_window": {},
            "preview": Value::Null,
            "recent_audit": [],
            "error": err.to_string()
        }),
    }
}

/// Load the Control Center MCP App HTML bundle from `ACU_APP_HTML` if present, otherwise embedded bytes.
pub fn read_control_center_html() -> Result<String> {
    if let Some(override_val) = std::env::var_os("ACU_APP_HTML") {
        let s = override_val.to_string_lossy();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            let p = Path::new(trimmed);
            if p.is_file() {
                return Ok(std::fs::read_to_string(p)?);
            }
        }
    }
    Ok(EMBEDDED_CONTROL_CENTER_HTML.to_string())
}

pub fn resource_definitions() -> Value {
    json!([
        {
            "uri": APP_URI,
            "name": "Computer Use Control Center",
            "description": "Interactive Antigravity side-pane and sidebar dashboard for desktop automation and Live voice.",
            "mimeType": "text/html;profile=mcp-app",
            "_meta": {
                "ui": {
                    "prefersBorder": false
                }
            }
        }
    ])
}

pub fn tool_definitions() -> Value {
    let pane_meta = json!({
        "ui": { "resourceUri": APP_URI },
        "com.google.antigravity/ui": {
            "entrypoints": [
                { "type": "aux_pane", "title": "Computer Use" },
                { "type": "global", "title": "Computer Use" }
            ]
        }
    });
    let app_only_meta = json!({
        "ui": { "visibility": ["app"] }
    });

    json!([
        {
            "name": "acu_open_panel",
            "title": "Computer Use Control Center",
            "description": "Open the interactive Computer Use Control Center UI in the side pane or sidebar.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    },
                    "include_screenshot": {
                        "type": "boolean",
                        "description": "Whether to include a JPEG desktop preview in the initial snapshot.",
                        "default": true
                    }
                }
            },
            "_meta": pane_meta
        },
        {
            "name": "acu_execute_task",
            "title": "Execute Desktop Task",
            "description": "Execute a natural-language desktop goal using Gemini 4 Computer Use. Set virtual_desktop=True to run on an isolated headless ACU-Virtual monitor without disturbing the user.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal": {
                        "type": "string",
                        "description": "Natural-language desktop goal to execute."
                    },
                    "model_tier": {
                        "type": "string",
                        "description": "Model tier to use ('fast', 'balanced', etc.).",
                        "default": "fast"
                    },
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    },
                    "virtual_desktop": {
                        "type": "boolean",
                        "description": "Run on an isolated headless ACU-Virtual monitor (or default isolated Windows worker) when true.",
                        "default": false
                    },
                    "target": {
                        "type": "string",
                        "description": "Optional worker target name from settings.workers ('local', 'hyprland_virtual', 'windows_sandbox', or remote Hyper-V/Tailscale worker id).",
                        "default": ""
                    },
                    "max_steps": {
                        "type": "integer",
                        "description": "Maximum number of execution steps.",
                        "default": 25
                    },
                    "wait": {
                        "type": "boolean",
                        "description": "Wait for task completion before returning.",
                        "default": true
                    }
                },
                "required": ["goal"]
            }
        },
        {
            "name": "acu_guide_user",
            "title": "Guide User on Screen",
            "description": "Analyze the desktop screenshot and render visual highlight/arrow/callout annotations without moving the mouse.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal": {
                        "type": "string",
                        "description": "Natural-language guidance goal."
                    },
                    "annotations_ttl_ms": {
                        "type": "integer",
                        "description": "How long rendered annotations remain visible (ms).",
                        "default": 20000
                    },
                    "model_tier": {
                        "type": "string",
                        "description": "Model tier to use.",
                        "default": "balanced"
                    },
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    }
                },
                "required": ["goal"]
            }
        },
        {
            "name": "acu_annotate_screen",
            "title": "Annotate Screen Overlay",
            "description": "Draw crisp vector annotations (`highlight_box`, `arrow`, `callout`, `pulse_ring`, `step_badge`) using 0..999 normalized coordinates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "annotations": {
                        "type": "array",
                        "description": "List of annotation objects using 0..999 normalized coordinates.",
                        "items": { "type": "object" }
                    },
                    "clear_existing": {
                        "type": "boolean",
                        "description": "Clear existing annotations before drawing.",
                        "default": true
                    },
                    "ttl_ms": {
                        "type": "integer",
                        "description": "Annotation time-to-live in milliseconds.",
                        "default": 15000
                    }
                },
                "required": ["annotations"]
            }
        },
        {
            "name": "acu_step_action",
            "title": "Single Desktop Step Action",
            "description": "Execute a single guarded desktop action (`click`, `type`, `hotkey`, `scroll`, `move`, etc.) through SafetyGatekeeper.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "description": "Action name to execute (e.g. 'click', 'type', 'hotkey', 'scroll', 'move')."
                    },
                    "args": {
                        "type": "object",
                        "description": "Action-specific arguments.",
                        "default": {}
                    },
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    }
                },
                "required": ["action"]
            }
        },
        {
            "name": "acu_capture_desktop",
            "title": "Capture Desktop Screenshot",
            "description": "Capture a clean JPEG preview of the target display and optionally inspect the active window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    },
                    "include_active_window": {
                        "type": "boolean",
                        "description": "Also fetch active window metadata.",
                        "default": true
                    },
                    "max_long_edge": {
                        "type": "integer",
                        "description": "Maximum long-edge resolution in pixels.",
                        "default": 1280
                    }
                }
            }
        },
        {
            "name": "acu_session_control",
            "title": "Control acu Session",
            "description": "Manage acu session state: 'status', 'pause', 'resume', 'stop', 'list_displays', 'clear_annotations', 'toggle_pill', 'start_live', 'stop_live', 'mute_mic', or 'unmute_mic'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Session control command.",
                        "enum": [
                            "status",
                            "list_displays",
                            "pause",
                            "stop",
                            "resume",
                            "clear_annotations",
                            "toggle_pill",
                            "start_live",
                            "stop_live",
                            "mute_mic",
                            "unmute_mic"
                        ],
                        "default": "status"
                    },
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    }
                }
            }
        },
        {
            "name": "acu_app_poll_state",
            "title": "Poll Control Center State",
            "description": "App-only tool used by the Control Center UI to refresh live state and preview.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_screenshot": {
                        "type": "boolean",
                        "description": "Whether to include a JPEG desktop preview.",
                        "default": true
                    },
                    "display_id": {
                        "type": "string",
                        "description": "Target display identifier or 'focused'.",
                        "default": "focused"
                    }
                }
            },
            "_meta": app_only_meta
        },
        {
            "name": "acu_app_dispatch",
            "title": "Control Center Action Dispatch",
            "description": "App-only tool used by the Control Center UI to invoke daemon actions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": {
                        "type": "string",
                        "description": "Control Center operation name.",
                        "enum": [
                            "submit_prompt",
                            "confirm",
                            "emergency_stop",
                            "toggle_pill",
                            "clear_annotations",
                            "toggle_live",
                            "toggle_mic",
                            "send_live_text",
                            "get_settings",
                            "update_settings",
                            "reset_theme",
                            "test_endpoint"
                        ]
                    },
                    "payload": {
                        "type": "object",
                        "description": "Operation payload object.",
                        "default": {}
                    }
                },
                "required": ["operation"]
            },
            "_meta": app_only_meta
        }
    ])
}

fn arg_str<'a>(args: &'a Map<String, Value>, key: &str, default: &'a str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or(default)
}

fn arg_bool(args: &Map<String, Value>, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn arg_i64(args: &Map<String, Value>, key: &str, default: i64) -> i64 {
    args.get(key).and_then(Value::as_i64).unwrap_or(default)
}

fn value_as_string(val: Option<&Value>, default: &str) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => default.to_string(),
        Some(other) => other.to_string(),
    }
}

fn value_as_bool(val: Option<&Value>, default: bool) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Null) | None => default,
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

async fn call_tool(name: &str, args: &Map<String, Value>) -> std::result::Result<Value, (bool, String)> {
    match name {
        "acu_open_panel" => {
            let display_id = arg_str(args, "display_id", "focused");
            let include_screenshot = arg_bool(args, "include_screenshot", true);
            Ok(collect_dashboard_state(include_screenshot, display_id).await)
        }
        "acu_execute_task" => {
            let goal = args
                .get("goal")
                .and_then(Value::as_str)
                .ok_or_else(|| (false, "Missing required string parameter 'goal'".to_string()))?;
            let model_tier = arg_str(args, "model_tier", "fast");
            let display_id = arg_str(args, "display_id", "focused");
            let virtual_desktop = arg_bool(args, "virtual_desktop", false);
            let target = arg_str(args, "target", "");
            let max_steps = arg_i64(args, "max_steps", 25);
            let wait = arg_bool(args, "wait", true);
            let timeout_dur = Duration::from_secs(if wait { 300 } else { 15 });
            let mut params = json!({
                "goal": goal,
                "mode": "execute",
                "model": model_tier,
                "display": display_id,
                "virtual_desktop": virtual_desktop,
                "max_steps": max_steps,
                "route_live": false,
                "wait": wait
            });
            if !target.trim().is_empty() {
                params["target"] = json!(target.trim());
            }
            let res = rpc("core.submitPrompt", params, true, true, timeout_dur)
                .await
                .map_err(|e| (false, e.to_string()))?;
            Ok(ensure_object(res, "result"))
        }
        "acu_guide_user" => {
            let goal = args
                .get("goal")
                .and_then(Value::as_str)
                .ok_or_else(|| (false, "Missing required string parameter 'goal'".to_string()))?;
            let annotations_ttl_ms = arg_i64(args, "annotations_ttl_ms", 20000);
            let model_tier = arg_str(args, "model_tier", "balanced");
            let display_id = arg_str(args, "display_id", "focused");
            let res = rpc(
                "core.submitPrompt",
                json!({
                    "goal": goal,
                    "mode": "guide",
                    "model": model_tier,
                    "display": display_id,
                    "ttl_ms": annotations_ttl_ms,
                    "route_live": false,
                    "wait": true
                }),
                true,
                true,
                Duration::from_secs(120),
            )
            .await
            .map_err(|e| (false, e.to_string()))?;
            Ok(ensure_object(res, "result"))
        }
        "acu_annotate_screen" => {
            let annotations = args
                .get("annotations")
                .filter(|v| v.is_array())
                .cloned()
                .ok_or_else(|| {
                    (
                        false,
                        "Missing required array parameter 'annotations'".to_string(),
                    )
                })?;
            let clear_existing = arg_bool(args, "clear_existing", true);
            let ttl_ms = arg_i64(args, "ttl_ms", 15000);
            let res = rpc(
                "core.setAnnotations",
                json!({
                    "annotations": annotations,
                    "clear_existing": clear_existing,
                    "ttl_ms": ttl_ms
                }),
                true,
                true,
                Duration::from_secs(10),
            )
            .await
            .map_err(|e| (false, e.to_string()))?;
            Ok(if res.is_object() {
                res
            } else {
                json!({ "ok": true })
            })
        }
        "acu_step_action" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        false,
                        "Missing required string parameter 'action'".to_string(),
                    )
                })?;
            let step_args = args
                .get("args")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            let display_id = arg_str(args, "display_id", "focused");
            let res = rpc(
                "core.stepAction",
                json!({
                    "action": action,
                    "args": step_args,
                    "display": display_id
                }),
                true,
                true,
                Duration::from_secs(30),
            )
            .await
            .map_err(|e| (false, e.to_string()))?;
            Ok(ensure_object(res, "result"))
        }
        "acu_capture_desktop" => {
            let display_id = arg_str(args, "display_id", "focused");
            let include_active_window = arg_bool(args, "include_active_window", true);
            let max_long_edge = arg_i64(args, "max_long_edge", 1280);
            let preview = rpc(
                "core.capturePreview",
                json!({
                    "display": display_id,
                    "max_long_edge": max_long_edge,
                    "jpeg_quality": 75,
                    "clean": true
                }),
                true,
                true,
                Duration::from_secs(15),
            )
            .await
            .map_err(|e| (false, e.to_string()))?;
            let mut out = Map::new();
            out.insert("preview".to_string(), preview);
            if include_active_window {
                let win = rpc("core.activeWindow", json!({}), true, true, Duration::from_secs(5))
                    .await
                    .map_err(|e| (false, e.to_string()))?;
                out.insert("active_window".to_string(), win);
            }
            Ok(Value::Object(out))
        }
        "acu_session_control" => {
            let command = arg_str(args, "command", "status");
            let display_id = arg_str(args, "display_id", "focused");
            let cmd = command.trim().to_ascii_lowercase();
            let res = match cmd.as_str() {
                "status" => rpc("core.status", json!({}), true, true, Duration::from_secs(15)).await,
                "list_displays" => {
                    let displays =
                        rpc("core.listDisplays", json!({}), true, true, Duration::from_secs(15))
                            .await
                            .map_err(|e| (false, e.to_string()))?;
                    return Ok(json!({ "displays": displays }));
                }
                "pause" => rpc("core.pause", json!({}), true, true, Duration::from_secs(15)).await,
                "stop" => {
                    rpc(
                        "core.emergencyStop",
                        json!({ "reason": "MCP_STOP" }),
                        true,
                        true,
                        Duration::from_secs(15),
                    )
                    .await
                }
                "resume" => rpc("core.status", json!({}), true, true, Duration::from_secs(15)).await,
                "clear_annotations" => {
                    rpc(
                        "core.clearAnnotations",
                        json!({}),
                        true,
                        true,
                        Duration::from_secs(15),
                    )
                    .await
                }
                "toggle_pill" => {
                    rpc("core.togglePill", json!({}), true, true, Duration::from_secs(15)).await
                }
                "start_live" => {
                    rpc(
                        "core.startLive",
                        json!({ "display": display_id, "muted": false }),
                        true,
                        true,
                        Duration::from_secs(20),
                    )
                    .await
                }
                "stop_live" => {
                    rpc("core.stopLive", json!({}), true, true, Duration::from_secs(10)).await
                }
                "mute_mic" => {
                    rpc(
                        "core.setMicMuted",
                        json!({ "muted": true }),
                        true,
                        true,
                        Duration::from_secs(10),
                    )
                    .await
                }
                "unmute_mic" => {
                    rpc(
                        "core.setMicMuted",
                        json!({ "muted": false }),
                        true,
                        true,
                        Duration::from_secs(20),
                    )
                    .await
                }
                _ => {
                    return Err((
                        false,
                        format!("Unsupported session control command: {command:?}"),
                    ));
                }
            };
            res.map(|v| ensure_object(v, "result"))
                .map_err(|e| (false, e.to_string()))
        }
        "acu_app_poll_state" => {
            let include_screenshot = arg_bool(args, "include_screenshot", true);
            let display_id = arg_str(args, "display_id", "focused");
            Ok(collect_dashboard_state(include_screenshot, display_id).await)
        }
        "acu_app_dispatch" => {
            let operation = args
                .get("operation")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        false,
                        "Missing required string parameter 'operation'".to_string(),
                    )
                })?;
            let empty_map = Map::new();
            let data = args
                .get("payload")
                .and_then(Value::as_object)
                .unwrap_or(&empty_map);
            let op = operation.trim().to_ascii_lowercase();
            let call_res = match op.as_str() {
                "submit_prompt" => {
                    rpc(
                        "core.submitPrompt",
                        json!({
                            "goal": value_as_string(data.get("goal"), ""),
                            "mode": value_as_string(data.get("mode"), "execute"),
                            "model": value_as_string(data.get("model"), "fast"),
                            "display": value_as_string(data.get("display"), "focused"),
                            "virtual_desktop": value_as_bool(data.get("virtual_desktop"), false),
                            "wait": false
                        }),
                        true,
                        true,
                        Duration::from_secs(15),
                    )
                    .await
                }
                "confirm" => {
                    rpc(
                        "core.confirmAction",
                        json!({
                            "request_id": value_as_string(data.get("request_id"), ""),
                            "approved": value_as_bool(data.get("approved"), false)
                        }),
                        true,
                        true,
                        Duration::from_secs(15),
                    )
                    .await
                }
                "emergency_stop" => {
                    rpc(
                        "core.emergencyStop",
                        json!({
                            "reason": value_as_string(data.get("reason"), "MCP_APP_STOP")
                        }),
                        true,
                        true,
                        Duration::from_secs(15),
                    )
                    .await
                }
                "toggle_pill" => {
                    rpc("core.togglePill", json!({}), true, true, Duration::from_secs(15)).await
                }
                "clear_annotations" => {
                    rpc(
                        "core.clearAnnotations",
                        json!({}),
                        true,
                        true,
                        Duration::from_secs(15),
                    )
                    .await
                }
                "toggle_live" => {
                    rpc("core.toggleLive", json!({}), true, true, Duration::from_secs(20)).await
                }
                "toggle_mic" => {
                    rpc("core.toggleMic", json!({}), true, true, Duration::from_secs(20)).await
                }
                "send_live_text" => {
                    rpc(
                        "core.sendLiveText",
                        json!({ "text": value_as_string(data.get("text"), "") }),
                        true,
                        true,
                        Duration::from_secs(20),
                    )
                    .await
                }
                "get_settings" => {
                    let settings =
                        rpc("core.getSettings", json!({}), true, true, Duration::from_secs(5))
                            .await
                            .map_err(|e| (false, e.to_string()))?;
                    return Ok(json!({ "settings": settings }));
                }
                "update_settings" => {
                    rpc(
                        "core.updateSettings",
                        Value::Object(data.clone()),
                        true,
                        true,
                        Duration::from_secs(10),
                    )
                    .await
                }
                "reset_theme" => {
                    let preset = value_as_string(data.get("preset"), "antigravity_dark");
                    rpc(
                        "core.updateSettings",
                        json!({ "theme": { "preset": preset, "reset_colors": true } }),
                        true,
                        true,
                        Duration::from_secs(10),
                    )
                    .await
                }
                "test_endpoint" => {
                    let res = rpc(
                        "core.testEndpoint",
                        Value::Object(data.clone()),
                        true,
                        true,
                        Duration::from_secs(20),
                    )
                    .await
                    .map_err(|e| (false, e.to_string()))?;
                    return Ok(json!({ "test_result": res }));
                }
                _ => {
                    return Err((
                        false,
                        format!("Unsupported Control Center operation: {operation:?}"),
                    ));
                }
            };
            call_res.map_err(|e| (false, e.to_string()))?;
            let display = value_as_string(data.get("display"), "focused");
            Ok(collect_dashboard_state(true, &display).await)
        }
        other => Err((true, format!("Unknown tool: {other}"))),
    }
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

/// Handle a single parsed JSON-RPC 2.0 message. Returns `None` for notifications (no `"id"`).
pub async fn handle_message(msg: Value) -> Option<Value> {
    let Some(obj) = msg.as_object() else {
        return Some(jsonrpc_err(Value::Null, -32600, "Invalid Request"));
    };

    // Notifications omit "id" and must not receive a response.
    let id = match obj.get("id") {
        Some(id) => id.clone(),
        None => return None,
    };

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(jsonrpc_err(id, -32600, "Invalid Request: missing method"));
    };

    let params = obj.get("params");

    let response = match method {
        "initialize" => {
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION_DEFAULT);
            let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                PROTOCOL_VERSION_DEFAULT
            };
            jsonrpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false }
                    },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "title": SERVER_TITLE,
                        "version": SERVER_VERSION
                    }
                }),
            )
        }
        "ping" => jsonrpc_ok(id, json!({})),
        "resources/list" => jsonrpc_ok(id, json!({ "resources": resource_definitions() })),
        "resources/read" => {
            let uri = params
                .and_then(|p| p.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if uri == APP_URI {
                match read_control_center_html() {
                    Ok(html) => jsonrpc_ok(
                        id,
                        json!({
                            "contents": [
                                {
                                    "uri": APP_URI,
                                    "mimeType": "text/html;profile=mcp-app",
                                    "text": html,
                                    "_meta": {
                                        "ui": {
                                            "prefersBorder": false
                                        }
                                    }
                                }
                            ]
                        }),
                    ),
                    Err(err) => jsonrpc_err(id, -32603, format!("Failed to read resource: {err}")),
                }
            } else {
                jsonrpc_err(id, -32002, format!("Resource not found: {uri}"))
            }
        }
        "tools/list" => jsonrpc_ok(id, json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return Some(jsonrpc_err(id, -32602, "Missing required parameter 'name'"));
            };
            let empty_map = Map::new();
            let args = params
                .and_then(|p| p.get("arguments"))
                .and_then(Value::as_object)
                .unwrap_or(&empty_map);
            match call_tool(name, args).await {
                Ok(val) => {
                    let text = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
                    jsonrpc_ok(
                        id,
                        json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": text
                                }
                            ],
                            "structuredContent": val,
                            "isError": false
                        }),
                    )
                }
                Err((true, msg)) => jsonrpc_err(id, -32602, msg),
                Err((false, msg)) => jsonrpc_ok(
                    id,
                    json!({
                        "content": [
                            {
                                "type": "text",
                                "text": msg
                            }
                        ],
                        "isError": true
                    }),
                ),
            }
        }
        _ => jsonrpc_err(id, -32601, format!("Method not found: {method}")),
    };

    Some(response)
}

/// Run the newline-delimited JSON-RPC 2.0 MCP server on stdin/stdout until EOF.
pub async fn run_stdio() -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();

    loop {
        let Some(raw_line) = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES).await? else {
            break;
        };
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(line) {
            Ok(msg) => handle_message(msg).await,
            Err(err) => Some(jsonrpc_err(
                Value::Null,
                -32700,
                format!("Parse error: {err}"),
            )),
        };
        if let Some(payload) = resp {
            let mut out = serde_json::to_vec(&payload)?;
            out.push(b'\n');
            stdout.write_all(&out).await?;
            stdout.flush().await?;
        }
    }

    Ok(())
}
