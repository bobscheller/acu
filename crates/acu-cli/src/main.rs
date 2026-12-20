//! Command-line interface entrypoint for Antigravity Computer Use (`acu`).

mod lifecycle;
mod shortcut;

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
use acu_providers::gemini_interactions::ping_gemini_interactions;
use acu_providers::gemini_live::probe_live_ws;
use acu_providers::runner::{ComputerUseRunner, ConfirmCallback, RunOptions, RunnerEventCallback};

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
        #[arg(long, value_enum, default_value_t = Tier::Balanced)]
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
    max_steps: usize,
    yes: bool,
    no_fallback: bool,
    no_injection_scan: bool,
    hud: bool,
) -> Result<i32> {
    let mut use_daemon = hud;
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
        let res_dict = send_ipc_request(
            "core.submitPrompt",
            Some(json!({
                "goal": goal,
                "mode": "execute",
                "model": model_arg,
                "display": display,
                "virtual_desktop": virtual_desktop,
                "max_steps": max_steps,
                "allow_fallback": !no_fallback,
                "enable_prompt_injection_detection": !no_injection_scan,
                "wait": true,
            })),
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
    };
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}
