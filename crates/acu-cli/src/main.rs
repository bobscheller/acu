//! Command-line interface entrypoint for Antigravity Computer Use (`acu`).

mod lifecycle;
mod shortcut;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};

use acu_hal::audio::detect_audio_tools;
use acu_hal::create_backend;
use acu_proto::audit::AuditLogger;
use acu_proto::config::{get_audit_dir, get_socket_path, resolve_api_key};
use acu_proto::ipc::send_ipc_request;
use acu_proto::models::{ConfirmationRequest, DEFAULT_LIVE_MODEL};
use acu_proto::settings::SettingsManager;
use acu_proto::skills::CompiledSkill;
use acu_providers::gemini_interactions::ping_gemini_interactions;
use acu_providers::gemini_live::probe_live_ws;
use acu_providers::recorder::{get_recordings_dir, import_playwright_json, load_trace_jsonl};
use acu_providers::runner::{ComputerUseRunner, ConfirmCallback, RunOptions, RunnerEventCallback};
use acu_providers::skill_compiler::{
    compile_trace_to_skill, get_skills_dir, replay_skill, save_compiled_skill,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Tier {
    Fast,
    Balanced,
    Reasoning,
    Lite,
}

impl Tier {
    fn as_str(self) -> &'static str {
        match self {
            Tier::Fast => "fast",
            Tier::Balanced => "balanced",
            Tier::Reasoning => "reasoning",
            Tier::Lite => "lite",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ShortcutAction {
    Status,
    Install,
    Remove,
}

impl ShortcutAction {
    fn as_str(self) -> &'static str {
        match self {
            ShortcutAction::Status => "status",
            ShortcutAction::Install => "install",
            ShortcutAction::Remove => "remove",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum LiveAction {
    Start,
    Stop,
    Mute,
    Unmute,
    Toggle,
    #[value(name = "toggle-mic")]
    ToggleMic,
    Say,
    Status,
}

#[derive(Subcommand)]
enum ApprovalsAction {
    /// List pending approval requests
    List,
    /// Approve a pending request by ID
    Approve {
        /// Request ID from `acu approvals list`
        request_id: String,
    },
    /// Deny a pending request by ID
    Deny {
        /// Request ID from `acu approvals list`
        request_id: String,
    },
}

#[derive(Subcommand)]
enum WorkersAction {
    /// List configured local and remote worker targets
    List,
}

#[derive(Subcommand)]
enum RecordAction {
    /// Start passive Hyprland window/event recording
    Start {
        /// Output trace JSONL path (defaults under recordings dir)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Maximum recording duration in seconds
        #[arg(long = "max-seconds", default_value_t = 120)]
        max_seconds: u64,
    },
    /// Convert a Playwright trace/actions JSON file into an ACU trace JSONL
    ImportPlaywright {
        /// Input Playwright JSON file
        input: PathBuf,
        /// Output trace JSONL path
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum SkillAction {
    /// Compile a recorded trace JSONL into a reusable skill + SKILL.md
    Compile {
        /// Path to recorded trace JSONL
        trace: PathBuf,
        /// Skill slug (letters, numbers, '-', '_')
        #[arg(long)]
        name: String,
        /// Short human-readable skill description
        #[arg(long, default_value = "Compiled ACU desktop workflow")]
        description: String,
        /// Literal-to-variable substitution as `literal=var_name` (repeatable)
        #[arg(long = "param")]
        params: Vec<String>,
        /// Also write an Antigravity SKILL.md under this root directory
        #[arg(long = "agy-skill-root")]
        agy_skill_root: Option<PathBuf>,
    },
    /// List compiled ACU skills
    List,
    /// Replay a compiled skill deterministically with vision fallback on drift
    Run {
        /// Skill slug
        slug: String,
        /// Runtime variable as `key=value` (repeatable)
        #[arg(long = "var")]
        vars: Vec<String>,
        /// Target display name or 'focused'
        #[arg(long, default_value = "focused")]
        display: String,
        /// Disable vision fallback on UI drift
        #[arg(long = "no-vision-fallback")]
        no_vision_fallback: bool,
    },
}

#[derive(Parser)]
#[command(name = "acu", about = "Antigravity Computer Use CLI", version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check OS HAL, screen capture, HUD, and Gemini API readiness
    Doctor {
        /// Emit JSON output
        #[arg(long)]
        json: bool,
        /// Perform live Gemini API ping checks
        #[arg(long = "check-api")]
        check_api: bool,
    },
    /// List detected displays and logical dimensions
    Displays {
        /// Emit JSON output
        #[arg(long)]
        json: bool,
    },
    /// Capture a screenshot of a display to a PNG file
    Capture {
        /// Display name or 'focused'
        #[arg(long, default_value = "focused")]
        display: String,
        /// Output PNG path
        #[arg(long)]
        out: PathBuf,
    },
    /// Execute a desktop goal with Gemini 4 Computer Use
    Run {
        /// Natural-language desktop goal
        goal: String,
        #[arg(long, value_enum, default_value_t = Tier::Fast)]
        tier: Tier,
        /// Explicit Gemini model ID (overrides --tier)
        #[arg(long)]
        model: Option<String>,
        /// Target display name or 'focused'
        #[arg(long, default_value = "focused")]
        display: String,
        /// Run on isolated headless ACU-Virtual display
        #[arg(long = "virtual")]
        virtual_desktop: bool,
        /// Target worker name from settings.workers (e.g. devkit-hyperv, win-sandbox)
        #[arg(long)]
        target: Option<String>,
        /// Record executed actions into a reusable trace JSONL session
        #[arg(long)]
        record: Option<String>,
        #[arg(long = "max-steps", default_value_t = 25)]
        max_steps: usize,
        /// Auto-approve confirmation prompts
        #[arg(long)]
        yes: bool,
        /// Disable automatic fallback on 503/429
        #[arg(long = "no-fallback")]
        no_fallback: bool,
        /// Disable prompt-injection screenshot blocking
        #[arg(long = "no-injection-scan")]
        no_injection_scan: bool,
        /// Launch/route through acu-daemon + acu-hud so cursor and pill animate live
        #[arg(long)]
        hud: bool,
    },
    /// Draw Guidance Mode visual annotations without moving the mouse
    Guide {
        /// What you want highlighted or explained on screen
        question: String,
        #[arg(long, value_enum, default_value_t = Tier::Fast)]
        tier: Tier,
        /// Explicit Gemini model ID (overrides --tier)
        #[arg(long)]
        model: Option<String>,
        /// Target display name or 'focused'
        #[arg(long, default_value = "focused")]
        display: String,
        /// Annotation auto-clear timeout (ms)
        #[arg(long = "ttl-ms", default_value_t = 20000)]
        ttl_ms: u64,
        /// Disable automatic fallback on 503/429
        #[arg(long = "no-fallback")]
        no_fallback: bool,
    },
    /// Ensure acu-daemon and acu-hud overlay are running
    Hud {
        /// Start with top control pill hidden
        #[arg(long)]
        hidden: bool,
    },
    /// Toggle or minimize/restore the acu-hud control pill
    Toggle,
    /// Clear any active Guidance Mode annotations from the overlay
    Clear,
    /// Manage the Omarchy Hyprland global shortcut in bindings.lua
    Shortcut {
        #[arg(value_enum)]
        action: ShortcutAction,
        /// Hyprland binding key chord
        #[arg(long, default_value = "CTRL + SPACE")]
        key: String,
    },
    /// Run the acu-daemon JSON-RPC 2.0 daemon
    Daemon,
    /// Immediately abort active run and release all virtual inputs
    #[command(name = "emergency-stop")]
    EmergencyStop,
    /// Control Gemini 4 Live real-time voice & video sessions
    Live {
        #[arg(value_enum)]
        live_action: LiveAction,
        /// Message text when using `acu live say ...`
        text: Vec<String>,
        /// Start Live session with mic muted
        #[arg(long)]
        muted: bool,
        /// Disable desktop video streaming in Live
        #[arg(long = "no-video")]
        no_video: bool,
        /// Target display name or 'focused'
        #[arg(long, default_value = "focused")]
        display: String,
    },
    /// Restart acu-daemon and acu-hud cleanly
    Restart {
        /// Start with top control pill hidden
        #[arg(long)]
        hidden: bool,
        /// Restart only the daemon
        #[arg(long = "no-hud")]
        no_hud: bool,
    },
    /// Start acu-daemon (and optionally acu-hud)
    Start {
        /// Start only the daemon
        #[arg(long = "no-hud")]
        no_hud: bool,
        /// Start with top control pill hidden
        #[arg(long)]
        hidden: bool,
    },
    /// Stop acu-daemon and acu-hud cleanly
    Stop,
    /// Show live daemon status
    Status,
    /// Manage pending SafetyGatekeeper approval prompts
    Approvals {
        #[command(subcommand)]
        action: ApprovalsAction,
    },
    /// Inspect configured execution workers (local, virtual, remote MCP)
    Workers {
        #[command(subcommand)]
        action: WorkersAction,
    },
    /// Record passive sessions or import Playwright traces
    Record {
        #[command(subcommand)]
        action: RecordAction,
    },
    /// Compile, list, and replay deterministic "Show-It-Once" skills
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if fs::metadata(&candidate)
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
                {
                    return Some(candidate);
                }
            }
            #[cfg(not(unix))]
            return Some(candidate);
        }
    }
    None
}

async fn run_doctor(check_api: bool) -> (i32, Value) {
    let mut ok = true;
    let mut checks = serde_json::Map::new();

    // 1. API Key check
    let (key_opt, source) = resolve_api_key(None, None, true);
    let has_key = key_opt.is_some();
    checks.insert(
        "api_key".to_string(),
        json!({
            "ok": has_key,
            "source": source,
            "note": if has_key { "Configured" } else { "Required for live `acu run` model calls" },
        }),
    );

    if check_api {
        let api_check = match &key_opt {
            None => {
                ok = false;
                json!({ "ok": false, "error": "No API key configured" })
            }
            Some(key) => {
                let t0 = Instant::now();
                match ping_gemini_interactions(key, "gemini-3.5-flash-lite").await {
                    Ok(mut v) => {
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert("ok".to_string(), Value::Bool(true));
                            obj.entry("model".to_string())
                                .or_insert_with(|| Value::String("gemini-3.5-flash-lite".to_string()));
                            obj.entry("latency_ms".to_string()).or_insert_with(|| {
                                json!((t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0)
                            });
                        }
                        v
                    }
                    Err(err) => {
                        ok = false;
                        json!({ "ok": false, "error": err.to_string() })
                    }
                }
            }
        };
        checks.insert("api_connectivity".to_string(), api_check);

        let live_check = match &key_opt {
            None => {
                ok = false;
                json!({
                    "ok": false,
                    "model": DEFAULT_LIVE_MODEL,
                    "error": "No API key configured",
                })
            }
            Some(key) => match probe_live_ws(key, DEFAULT_LIVE_MODEL).await {
                Ok(mut res) => {
                    if let Some(obj) = res.as_object_mut() {
                        obj.insert("ok".to_string(), Value::Bool(true));
                        obj.entry("model".to_string())
                            .or_insert_with(|| Value::String(DEFAULT_LIVE_MODEL.to_string()));
                    }
                    res
                }
                Err(err) => {
                    ok = false;
                    json!({
                        "ok": false,
                        "model": DEFAULT_LIVE_MODEL,
                        "error": err.to_string(),
                    })
                }
            },
        };
        checks.insert("live_api_connectivity".to_string(), live_check);
    }

    // 2. Audio backend check
    let audio_info = detect_audio_tools();
    if !audio_info.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        ok = false;
    }
    checks.insert("audio".to_string(), audio_info);

    // 3. Platform-specific display/input checks
    let backend = create_backend();
    #[cfg(target_os = "linux")]
    {
        let grim_path = find_in_path("grim");
        let grim_ok = grim_path.is_some();
        if !grim_ok {
            ok = false;
        }
        checks.insert(
            "grim".to_string(),
            json!({
                "ok": grim_ok,
                "path": grim_path.map(|p| p.display().to_string()),
            }),
        );

        let wl_check = acu_hal::wayland_ffi::probe_wayland_input();
        if !wl_check.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            ok = false;
        }
        checks.insert("wayland_virtual_input".to_string(), wl_check);
    }

    // 4. Platform HAL display + live capture check
    let hal_key = if cfg!(target_os = "macos") {
        "macos_hal"
    } else if cfg!(windows) {
        "windows_hal"
    } else {
        "hyprland_hal"
    };
    let hal_check = match backend.list_displays().await {
        Ok(displays) => match backend.get_active_window().await {
            Ok(win) => {
                let t0 = Instant::now();
                match backend.capture_frame("focused", 0, "png", 90, false).await {
                    Ok(frame) => {
                        let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
                        json!({
                            "ok": true,
                            "displays": displays,
                            "active_window": win,
                            "capture_test": {
                                "display": frame.display.name,
                                "bytes": frame.data.len(),
                                "width": frame.width,
                                "height": frame.height,
                                "latency_ms": elapsed_ms,
                            }
                        })
                    }
                    Err(err) => {
                        ok = false;
                        json!({ "ok": false, "error": err.to_string() })
                    }
                }
            }
            Err(err) => {
                ok = false;
                json!({ "ok": false, "error": err.to_string() })
            }
        },
        Err(err) => {
            ok = false;
            json!({ "ok": false, "error": err.to_string() })
        }
    };
    checks.insert(hal_key.to_string(), hal_check);

    // 5. Native Qt 6 HUD binary check
    let hud_bin = lifecycle::find_hud_binary();
    let hud_ok = hud_bin.is_some();
    if !hud_ok {
        ok = false;
    }
    checks.insert(
        "acu_hud".to_string(),
        json!({
            "ok": hud_ok,
            "path": hud_bin.map(|p| p.display().to_string()),
        }),
    );

    // 6. Audit & runtime paths
    let audit_dir = get_audit_dir();
    let _ = fs::create_dir_all(&audit_dir);
    checks.insert(
        "paths".to_string(),
        json!({
            "ok": true,
            "socket_path": get_socket_path().display().to_string(),
            "audit_dir": audit_dir.display().to_string(),
        }),
    );

    let report = json!({
        "ok": ok,
        "runtime": "rust-native",
        "version": env!("CARGO_PKG_VERSION"),
        "platform": env::consts::OS,
        "wayland_display": env::var("WAYLAND_DISPLAY").ok(),
        "hyprland_signature": env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
        "checks": Value::Object(checks),
    });
    (if ok { 0 } else { 1 }, report)
}

async fn cmd_displays(as_json: bool) -> Result<i32> {
    let backend = create_backend();
    let displays = backend.list_displays().await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&displays)?);
        return Ok(0);
    }
    for disp in displays {
        let mut flags = Vec::new();
        if disp.is_focused {
            flags.push("focused");
        }
        if disp.is_virtual {
            flags.push("virtual");
        }
        let tag = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(" "))
        };
        println!(
            "{}{}: logical {}x{} (physical {}x{} @ {}x) pos=({},{})",
            disp.name,
            tag,
            disp.logical_width,
            disp.logical_height,
            disp.physical_width,
            disp.physical_height,
            disp.scale,
            disp.x,
            disp.y
        );
    }
    Ok(0)
}

async fn cmd_capture(display: &str, out_path: &Path) -> Result<i32> {
    let backend = create_backend();
    let frame = backend.capture_frame(display, 0, "png", 90, true).await?;
    fs::write(out_path, &frame.data)
        .with_context(|| format!("writing {}", out_path.display()))?;
    println!(
        "Saved {}x{} PNG ({} bytes) -> {}",
        frame.width,
        frame.height,
        frame.data.len(),
        out_path.display()
    );
    Ok(0)
}

#[allow(clippy::too_many_arguments)]
async fn cmd_run(
    goal: String,
    tier: Tier,
    model: Option<String>,
    display: String,
    virtual_desktop: bool,
    target: Option<String>,
    record: Option<String>,
    max_steps: usize,
    yes: bool,
    no_fallback: bool,
    no_injection_scan: bool,
    hud: bool,
) -> Result<i32> {
    let mut use_daemon = hud || target.is_some();
    if !use_daemon {
        if let Ok(st) =
            send_ipc_request("core.status", None, None, Duration::from_millis(350)).await
        {
            if st.get("hud_clients").and_then(Value::as_u64).unwrap_or(0) > 0 {
                use_daemon = true;
            }
        }
    }

    let model_arg = model.unwrap_or_else(|| tier.as_str().to_string());

    if use_daemon {
        lifecycle::ensure_daemon_and_hud(true, false).await?;
        let mut params = json!({
            "goal": goal,
            "mode": "execute",
            "model": model_arg,
            "display": display,
            "virtual_desktop": virtual_desktop,
            "max_steps": max_steps,
            "allow_fallback": !no_fallback,
            "enable_prompt_injection_detection": !no_injection_scan,
            "wait": true,
        });
        if let Some(t) = target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            params["target"] = json!(t);
        }
        if let Some(r) = record.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            params["record_session"] = json!(r);
        }
        let res_dict = send_ipc_request(
            "core.submitPrompt",
            Some(params),
            None,
            Duration::from_secs(300),
        )
        .await?;
        let status = res_dict
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("error");
        let steps = res_dict
            .get("steps_executed")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let summary = res_dict
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model_note = res_dict
            .get("active_model")
            .and_then(Value::as_str)
            .map(|m| format!(", model={m}"))
            .unwrap_or_default();
        println!("\n[{status}] ({steps} steps{model_note}) {summary}");
        return Ok(if status == "completed" { 0 } else { 2 });
    }

    let backend = create_backend();
    let audit = Arc::new(AuditLogger::new(None)?);
    let settings = Arc::new(SettingsManager::new(None));

    let confirm_cb: ConfirmCallback = Arc::new(move |req: ConfirmationRequest| {
        Box::pin(async move {
            if yes {
                eprintln!("[confirm auto-approved] {}: {}", req.action, req.reason);
                return true;
            }
            eprintln!(
                "\n[CONFIRMATION REQUIRED] ({}) {}",
                req.category, req.reason
            );
            eprintln!("  Action: {} | Intent: {}", req.action, req.intent);
            eprint!("Approve? [y/N]: ");
            let _ = io::stderr().flush();
            let ans = tokio::task::spawn_blocking(|| {
                let mut line = String::new();
                let _ = io::stdin().lock().read_line(&mut line);
                line
            })
            .await
            .unwrap_or_default();
            let norm = ans.trim().to_ascii_lowercase();
            norm == "y" || norm == "yes"
        })
    });

    let on_event: RunnerEventCallback = Arc::new(|event: String, payload: Value| {
        Box::pin(async move {
            match event.as_str() {
                "intent" => {
                    let turn = payload.get("turn").cloned().unwrap_or(Value::Null);
                    let action = payload.get("action").and_then(Value::as_str).unwrap_or("");
                    let intent = payload.get("intent").and_then(Value::as_str).unwrap_or("");
                    println!("  [turn {turn}] {action}: {intent}");
                }
                "fallback" => {
                    let from = payload.get("from").and_then(Value::as_str).unwrap_or("");
                    let to = payload.get("to").and_then(Value::as_str).unwrap_or("");
                    let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("");
                    eprintln!("  [fallback] {from} -> {to} ({reason})");
                }
                "state" => {
                    if let Some(reason) = payload.get("reason").and_then(Value::as_str) {
                        if !reason.is_empty() {
                            let st = payload.get("state").and_then(Value::as_str).unwrap_or("");
                            println!("[state={st}] {reason}");
                        }
                    }
                }
                _ => {}
            }
        })
    });

    let runner = Arc::new(ComputerUseRunner::new(
        backend,
        audit,
        settings,
        Some(confirm_cb),
        Some(on_event),
    ));

    let sig_runner = runner.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            sig_runner.request_abort("USER_SIGINT");
        }
    });

    let opts = RunOptions {
        mode: "execute".to_string(),
        model_tier_or_id: model_arg,
        display_id: display,
        virtual_desktop,
        max_steps,
        ttl_ms: 20000,
        allow_fallback: !no_fallback,
        enable_prompt_injection_detection: !no_injection_scan,
        record_session: record,
    };

    let res = runner.execute(&goal, opts).await;
    let model_note = res
        .active_model
        .as_deref()
        .map(|m| format!(", model={m}"))
        .unwrap_or_default();
    println!(
        "\n[{}] ({} steps{}) {}",
        res.status, res.steps_executed, model_note, res.summary
    );
    Ok(if res.status == "completed" { 0 } else { 2 })
}

async fn cmd_guide(
    question: String,
    tier: Tier,
    model: Option<String>,
    display: String,
    ttl_ms: u64,
    no_fallback: bool,
) -> Result<i32> {
    lifecycle::ensure_daemon_and_hud(true, false).await?;
    let model_arg = model.unwrap_or_else(|| tier.as_str().to_string());
    let res_dict = send_ipc_request(
        "core.submitPrompt",
        Some(json!({
            "goal": question,
            "mode": "guide",
            "model": model_arg,
            "display": display,
            "ttl_ms": ttl_ms,
            "allow_fallback": !no_fallback,
            "wait": true,
        })),
        None,
        Duration::from_secs(120),
    )
    .await?;
    let status = res_dict
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("error");
    let steps = res_dict
        .get("steps_executed")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let summary = res_dict
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("");
    let model_note = res_dict
        .get("active_model")
        .and_then(Value::as_str)
        .map(|m| format!(", model={m}"))
        .unwrap_or_default();
    println!("[{status}] ({steps} annotations{model_note}) {summary}");
    Ok(if status == "completed" { 0 } else { 2 })
}

async fn cmd_emergency_stop() -> Result<i32> {
    let sock = get_socket_path();
    if cfg!(windows) || sock.exists() {
        if let Ok(res) = send_ipc_request(
            "core.emergencyStop",
            Some(json!({"reason": "CLI_EMERGENCY_STOP"})),
            Some(&sock),
            Duration::from_secs(3),
        )
        .await
        {
            println!("Daemon stopped: {}", serde_json::to_string(&res)?);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Err(err) = acu_hal::wayland_ffi::release_all_best_effort() {
            eprintln!("Direct Wayland release warning: {err}");
        }
    }
    println!("All virtual inputs released.");
    Ok(0)
}

async fn cmd_live(
    action: LiveAction,
    text: Vec<String>,
    muted: bool,
    no_video: bool,
    display: String,
) -> Result<i32> {
    if matches!(
        action,
        LiveAction::Start
            | LiveAction::Unmute
            | LiveAction::Toggle
            | LiveAction::ToggleMic
            | LiveAction::Say
    ) {
        lifecycle::ensure_daemon_and_hud(true, false).await?;
    }

    let res = match action {
        LiveAction::Start => {
            send_ipc_request(
                "core.startLive",
                Some(json!({"muted": muted, "display": display, "video": !no_video})),
                None,
                Duration::from_secs(15),
            )
            .await?
        }
        LiveAction::Stop => {
            send_ipc_request("core.stopLive", Some(json!({})), None, Duration::from_secs(10))
                .await?
        }
        LiveAction::Mute => {
            send_ipc_request(
                "core.setMicMuted",
                Some(json!({"muted": true})),
                None,
                Duration::from_secs(10),
            )
            .await?
        }
        LiveAction::Unmute => {
            send_ipc_request(
                "core.setMicMuted",
                Some(json!({"muted": false})),
                None,
                Duration::from_secs(15),
            )
            .await?
        }
        LiveAction::Toggle => {
            send_ipc_request(
                "core.toggleLive",
                Some(json!({})),
                None,
                Duration::from_secs(15),
            )
            .await?
        }
        LiveAction::ToggleMic => {
            send_ipc_request(
                "core.toggleMic",
                Some(json!({})),
                None,
                Duration::from_secs(15),
            )
            .await?
        }
        LiveAction::Say => {
            let msg = text.join(" ").trim().to_string();
            if msg.is_empty() {
                bail!("Provide text after `acu live say`.");
            }
            send_ipc_request(
                "core.sendLiveText",
                Some(json!({"text": msg})),
                None,
                Duration::from_secs(15),
            )
            .await?
        }
        LiveAction::Status => {
            let st = send_ipc_request("core.status", Some(json!({})), None, Duration::from_secs(5))
                .await?;
            st.get("live").cloned().unwrap_or_else(|| json!({}))
        }
    };
    println!("{}", serde_json::to_string_pretty(&res)?);
    Ok(0)
}

fn parse_kv_pairs(items: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for item in items {
        let Some((k, v)) = item.split_once('=') else {
            bail!("Expected KEY=VALUE format, got: {item}");
        };
        out.push((k.trim().to_string(), v.trim().to_string()));
    }
    Ok(out)
}

async fn cmd_approvals(action: ApprovalsAction) -> Result<i32> {
    match action {
        ApprovalsAction::List => {
            let res = send_ipc_request(
                "core.pendingConfirmations",
                None,
                None,
                Duration::from_secs(5),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            Ok(0)
        }
        ApprovalsAction::Approve { request_id } => {
            let res = send_ipc_request(
                "core.resolveConfirmation",
                Some(json!({"request_id": request_id, "approved": true})),
                None,
                Duration::from_secs(5),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            Ok(0)
        }
        ApprovalsAction::Deny { request_id } => {
            let res = send_ipc_request(
                "core.resolveConfirmation",
                Some(json!({"request_id": request_id, "approved": false})),
                None,
                Duration::from_secs(5),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            Ok(0)
        }
    }
}

async fn cmd_workers(action: WorkersAction) -> Result<i32> {
    match action {
        WorkersAction::List => {
            if let Ok(res) =
                send_ipc_request("core.listWorkers", None, None, Duration::from_secs(3)).await
            {
                println!("{}", serde_json::to_string_pretty(&res)?);
                return Ok(0);
            }
            let mgr = SettingsManager::new(None);
            let workers = mgr.get_workers();
            let list: Vec<Value> = workers
                .into_iter()
                .map(|w| json!({
                    "id": w.id,
                    "name": w.name,
                    "kind": w.kind,
                    "url": w.url,
                    "is_default_virtual": w.is_default_virtual,
                    "enabled": w.enabled,
                }))
                .collect();
            println!("{}", serde_json::to_string_pretty(&json!({"workers": list}))?);
            Ok(0)
        }
    }
}

async fn cmd_record(action: RecordAction) -> Result<i32> {
    match action {
        RecordAction::Start { out, max_seconds } => {
            let rec_dir = out.unwrap_or_else(|| {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                get_recordings_dir().join(format!("session-{ts}"))
            });
            #[cfg(unix)]
            {
                println!(
                    "Recording Hyprland window/workspace events for up to {max_seconds}s to {} (Ctrl+C to stop)...",
                    rec_dir.display()
                );
                let entries = acu_hal::recorder::record_hyprland_events(250, max_seconds).await?;
                let path = acu_hal::recorder::write_trace_jsonl(&rec_dir, &entries)?;
                println!("Saved {} events to {}", entries.len(), path.display());
                Ok(0)
            }
            #[cfg(not(unix))]
            {
                let _ = (rec_dir, max_seconds);
                bail!("Passive Hyprland event recording is only supported on Linux/Hyprland; use `acu run --record <session>` or `acu record import-playwright`.");
            }
        }
        RecordAction::ImportPlaywright { input, out } => {
            let raw = fs::read_to_string(&input)
                .with_context(|| format!("Failed to read {}", input.display()))?;
            let entries = import_playwright_json(&raw)?;
            let rec_dir = out.unwrap_or_else(|| {
                let stem = input
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("playwright");
                get_recordings_dir().join(stem)
            });
            let path = acu_hal::recorder::write_trace_jsonl(&rec_dir, &entries)?;
            println!(
                "Imported {} Playwright actions to {}",
                entries.len(),
                path.display()
            );
            Ok(0)
        }
    }
}

async fn cmd_skill(action: SkillAction) -> Result<i32> {
    match action {
        SkillAction::Compile {
            trace,
            name,
            description,
            params,
            agy_skill_root,
        } => {
            let entries = load_trace_jsonl(&trace)?;
            let replacements = parse_kv_pairs(&params)?;
            let skill = compile_trace_to_skill(&entries, &name, &description, &replacements)?;
            let (wf_path, md_path) =
                save_compiled_skill(&skill, None, agy_skill_root.as_deref())?;
            println!("Compiled skill '{}' ({} steps)", skill.slug, skill.steps.len());
            println!("  workflow: {}", wf_path.display());
            if let Some(p) = md_path {
                println!("  SKILL.md: {}", p.display());
            }
            Ok(0)
        }
        SkillAction::List => {
            let dir = get_skills_dir();
            let mut skills = Vec::new();
            if dir.is_dir() {
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    let wf = entry.path().join("workflow.acu.json");
                    if wf.is_file() {
                        if let Ok(raw) = fs::read_to_string(&wf) {
                            if let Ok(sk) = serde_json::from_str::<CompiledSkill>(&raw) {
                                skills.push(json!({
                                    "slug": sk.slug,
                                    "description": sk.description,
                                    "steps": sk.steps.len(),
                                    "parameters": sk.parameters,
                                    "path": wf.to_string_lossy(),
                                }));
                            }
                        }
                    }
                }
            }
            println!("{}", serde_json::to_string_pretty(&json!({"skills": skills}))?);
            Ok(0)
        }
        SkillAction::Run {
            slug,
            vars,
            display,
            no_vision_fallback,
        } => {
            let wf_path = get_skills_dir().join(&slug).join("workflow.acu.json");
            let raw = fs::read_to_string(&wf_path)
                .with_context(|| format!("Skill not found: {}", wf_path.display()))?;
            let skill: CompiledSkill = serde_json::from_str(&raw)?;
            let var_map: HashMap<String, String> = parse_kv_pairs(&vars)?.into_iter().collect();

            let backend = create_backend();
            let fallback_runner = if no_vision_fallback {
                None
            } else {
                let audit = Arc::new(AuditLogger::new(None)?);
                let settings = Arc::new(SettingsManager::new(None));
                Some(ComputerUseRunner::new(
                    create_backend(),
                    audit,
                    settings,
                    None,
                    None,
                ))
            };
            let report = replay_skill(
                &skill,
                &var_map,
                backend.as_ref(),
                fallback_runner.as_ref(),
                &display,
            )
            .await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "slug": skill.slug,
                    "deterministic_steps": report.deterministic_steps,
                    "vision_fallback_steps": report.vision_fallback_steps,
                    "stopped_reason": report.stopped_reason,
                }))?
            );
            Ok(if report.stopped_reason.is_none() { 0 } else { 2 })
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let code = match cli.command {
        Commands::Doctor { json, check_api } => {
            let (code, report) = run_doctor(check_api).await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let status = if code == 0 { "OK" } else { "FAILED" };
                println!("acu doctor: {status} (rust-native {})", env!("CARGO_PKG_VERSION"));
                if let Some(checks) = report.get("checks").and_then(Value::as_object) {
                    for (name, info) in checks {
                        let ok = info.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        let mut details = info.clone();
                        if let Some(obj) = details.as_object_mut() {
                            obj.remove("ok");
                        }
                        println!(
                            "  - {name}: {} {details}",
                            if ok { "PASS" } else { "WARN/FAIL" }
                        );
                    }
                }
            }
            code
        }
        Commands::Displays { json } => cmd_displays(json).await?,
        Commands::Capture { display, out } => cmd_capture(&display, &out).await?,
        Commands::Run {
            goal,
            tier,
            model,
            display,
            virtual_desktop,
            target,
            record,
            max_steps,
            yes,
            no_fallback,
            no_injection_scan,
            hud,
        } => {
            cmd_run(
                goal,
                tier,
                model,
                display,
                virtual_desktop,
                target,
                record,
                max_steps,
                yes,
                no_fallback,
                no_injection_scan,
                hud,
            )
            .await?
        }
        Commands::Guide {
            question,
            tier,
            model,
            display,
            ttl_ms,
            no_fallback,
        } => cmd_guide(question, tier, model, display, ttl_ms, no_fallback).await?,
        Commands::Hud { hidden } => {
            let info = lifecycle::ensure_daemon_and_hud(true, hidden).await?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            0
        }
        Commands::Toggle => {
            let info = lifecycle::ensure_daemon_and_hud(true, false).await?;
            if !info
                .get("started_hud")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                send_ipc_request("core.togglePill", None, None, Duration::from_secs(5)).await?;
            }
            0
        }
        Commands::Clear => {
            let _ = send_ipc_request("core.clearAnnotations", None, None, Duration::from_secs(3))
                .await;
            0
        }
        Commands::Shortcut { action, key } => {
            let res = shortcut::manage_hypr_shortcut(action.as_str(), &key, None, true)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            0
        }
        Commands::Daemon => {
            acu_daemon::serve_forever().await?;
            0
        }
        Commands::EmergencyStop => cmd_emergency_stop().await?,
        Commands::Live {
            live_action,
            text,
            muted,
            no_video,
            display,
        } => cmd_live(live_action, text, muted, no_video, display).await?,
        Commands::Restart { hidden, no_hud } => {
            let info = lifecycle::restart_daemon_and_hud(!no_hud, hidden).await?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            0
        }
        Commands::Start { no_hud, hidden } => {
            let info = lifecycle::ensure_daemon_and_hud(!no_hud, hidden).await?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            0
        }
        Commands::Stop => {
            let info = lifecycle::stop_daemon_and_hud().await?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            0
        }
        Commands::Status => {
            let st = send_ipc_request("core.status", None, None, Duration::from_secs(3)).await?;
            println!("{}", serde_json::to_string_pretty(&st)?);
            0
        }
        Commands::Approvals { action } => cmd_approvals(action).await?,
        Commands::Workers { action } => cmd_workers(action).await?,
        Commands::Record { action } => cmd_record(action).await?,
        Commands::Skill { action } => cmd_skill(action).await?,
    };
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}
