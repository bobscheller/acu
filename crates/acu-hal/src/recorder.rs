//! Human demonstration recorder for "Show-It-Once" skill capture.
//!
//! - **Linux (Hyprland):** Observes workspace and active-window transitions over Hyprland's
//!   `socket2.sock` (zero root / `/dev/input` required) and pairs them with user step markers.
//! - **Windows:** Records physical clicks/keys via `WH_MOUSE_LL` / `WH_KEYBOARD_LL` hooks
//!   (auto-pausing whenever `SafetyGatekeeper::is_sensitive_window` is true).

use std::path::{Path, PathBuf};

use acu_proto::config::ensure_private_dir;
use acu_proto::safety::SafetyGatekeeper;
use acu_proto::skills::TraceEntry;
use anyhow::Result;
use chrono::Utc;
use serde_json::json;

/// Write a slice of `TraceEntry` items to `<dir>/trace.jsonl` (mode `0600` on POSIX).
pub fn write_trace_jsonl(recording_dir: &Path, entries: &[TraceEntry]) -> Result<PathBuf> {
    ensure_private_dir(recording_dir)?;
    let path = recording_dir.join("trace.jsonl");
    let mut out = String::new();
    for entry in entries {
        out.push_str(&serde_json::to_string(entry)?);
        out.push('\n');
    }
    let mut file = acu_proto::config::open_private_file(&path, true, false)?;
    std::io::Write::write_all(&mut file, out.as_bytes())?;
    Ok(path)
}

/// Listen to Hyprland `socket2.sock` events for `max_events` window/workspace transitions
/// (omitting any sensitive windows detected by `SafetyGatekeeper`).
#[cfg(unix)]
pub async fn record_hyprland_events(
    max_events: usize,
    timeout_s: u64,
) -> Result<Vec<TraceEntry>> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::time::{timeout, Duration};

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
        .ok_or_else(|| anyhow::anyhow!("HYPRLAND_INSTANCE_SIGNATURE is not set."))?;
    let sock_path = PathBuf::from(runtime)
        .join("hypr")
        .join(sig)
        .join(".socket2.sock");

    let stream = UnixStream::connect(&sock_path).await?;
    let mut lines = BufReader::new(stream).lines();
    let gatekeeper = SafetyGatekeeper::new();
    let mut entries = Vec::new();
    let deadline = Duration::from_secs(timeout_s.max(1));

    let _ = timeout(deadline, async {
        while entries.len() < max_events {
            let Ok(Some(line)) = lines.next_line().await else {
                break;
            };
            let Some((kind, payload)) = line.split_once(">>") else {
                continue;
            };
            match kind {
                "activewindow" => {
                    let (cls, title) = payload.split_once(',').unwrap_or((payload, ""));
                    let win = acu_proto::ActiveWindowInfo {
                        app_class: cls.to_string(),
                        title: title.to_string(),
                        ..Default::default()
                    };
                    let (sensitive, _) = gatekeeper.is_sensitive_window(Some(&win));
                    if sensitive {
                        entries.push(TraceEntry {
                            ts: Utc::now().to_rfc3339(),
                            source: "hyprland_socket2".to_string(),
                            action: "sensitive_window_skipped".to_string(),
                            args: json!({}),
                            app_class: cls.to_string(),
                            window_title: "<REDACTED>".to_string(),
                            redacted: true,
                            anchor_luma_16x16: None,
                            intent: "Skipped sensitive window".to_string(),
                        });
                    } else {
                        entries.push(TraceEntry {
                            ts: Utc::now().to_rfc3339(),
                            source: "hyprland_socket2".to_string(),
                            action: "focus_window".to_string(),
                            args: json!({ "app_class": cls, "title": title }),
                            app_class: cls.to_string(),
                            window_title: title.to_string(),
                            redacted: false,
                            anchor_luma_16x16: None,
                            intent: format!("Focus {cls}"),
                        });
                    }
                }
                "workspace" => {
                    let ws = payload.trim();
                    let keys = if ws == "10" {
                        vec!["super", "0"]
                    } else if ws.len() == 1 && ws.as_bytes()[0].is_ascii_digit() {
                        vec!["super", ws]
                    } else {
                        continue;
                    };
                    entries.push(TraceEntry {
                        ts: Utc::now().to_rfc3339(),
                        source: "hyprland_socket2".to_string(),
                        action: "hotkey".to_string(),
                        args: json!({ "keys": keys }),
                        app_class: String::new(),
                        window_title: String::new(),
                        redacted: false,
                        anchor_luma_16x16: None,
                        intent: format!("Switch to workspace {ws}"),
                    });
                }
                _ => {}
            }
        }
    })
    .await;

    Ok(entries)
}
