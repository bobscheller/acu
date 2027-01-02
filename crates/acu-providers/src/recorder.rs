//! Opt-in session trace recorder (`trace.jsonl` + 16x16 visual anchors) and Playwright importer.
//! Strictly skips/redacts sensitive windows detected by `SafetyGatekeeper`.

use std::io::Write;
use std::path::{Path, PathBuf};

use acu_proto::config::{ensure_private_dir, get_audit_dir, open_private_file};
use acu_proto::skills::{validate_skill_slug, TraceEntry};
use acu_proto::ActiveWindowInfo;
use anyhow::Result;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::Utc;
use image::imageops::FilterType;
use serde_json::{json, Value};

/// Base directory for recorded sessions (`~/.local/state/acu/recordings/` on Linux).
pub fn get_recordings_dir() -> PathBuf {
    get_audit_dir()
        .parent()
        .map(|p| p.join("recordings"))
        .unwrap_or_else(|| get_audit_dir().join("recordings"))
}

/// Crop a `16x16` grayscale visual anchor around normalized `(norm_x, norm_y)` (0..999).
pub fn extract_anchor_16x16(image_bytes: &[u8], norm_x: f64, norm_y: f64) -> Option<String> {
    let img = image::load_from_memory(image_bytes).ok()?.to_luma8();
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let cx = ((norm_x.clamp(0.0, 999.0) / 1000.0) * w as f64).round() as i64;
    let cy = ((norm_y.clamp(0.0, 999.0) / 1000.0) * h as f64).round() as i64;
    let crop_w = (w / 10).clamp(32, 128);
    let crop_h = (h / 10).clamp(32, 128);
    let x0 = (cx - crop_w as i64 / 2).clamp(0, (w.saturating_sub(crop_w)) as i64) as u32;
    let y0 = (cy - crop_h as i64 / 2).clamp(0, (h.saturating_sub(crop_h)) as i64) as u32;
    let cropped = image::imageops::crop_imm(&img, x0, y0, crop_w.min(w), crop_h.min(h)).to_image();
    let thumb = image::imageops::resize(&cropped, 16, 16, FilterType::Triangle);
    Some(BASE64.encode(thumb.as_raw()))
}

/// Mean absolute pixel delta between two base64-encoded `16x16` grayscale anchors.
pub fn anchor_delta(anchor_a_b64: &str, anchor_b_b64: &str) -> Option<f64> {
    let a = BASE64.decode(anchor_a_b64).ok()?;
    let b = BASE64.decode(anchor_b_b64).ok()?;
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let sum: u64 = a.iter().zip(b.iter()).map(|(&x, &y)| x.abs_diff(y) as u64).sum();
    Some(sum as f64 / a.len() as f64)
}

/// Appends structured `TraceEntry` steps to `<recordings_dir>/<session_id>/trace.jsonl`.
#[derive(Debug, Clone)]
pub struct SessionRecorder {
    trace_path: PathBuf,
}

impl SessionRecorder {
    pub fn open(session_id: &str) -> Result<Self> {
        let slug = validate_skill_slug(session_id)?;
        let dir = ensure_private_dir(&get_recordings_dir().join(slug))?;
        Ok(Self {
            trace_path: dir.join("trace.jsonl"),
        })
    }

    pub fn open_at_dir(dir: &Path) -> Result<Self> {
        let safe = ensure_private_dir(dir)?;
        Ok(Self {
            trace_path: safe.join("trace.jsonl"),
        })
    }

    pub fn trace_path(&self) -> &Path {
        &self.trace_path
    }

    pub fn record_step(
        &self,
        source: &str,
        action: &str,
        args: &Value,
        window: Option<&ActiveWindowInfo>,
        sensitive: bool,
        frame_bytes: Option<&[u8]>,
        intent: &str,
    ) -> Result<()> {
        let safe_args = if sensitive {
            json!({})
        } else {
            acu_proto::audit::scrub_value(args, false)
        };
        let anchor = if sensitive {
            None
        } else if let (Some(bytes), Some(nx), Some(ny)) = (
            frame_bytes,
            args.get("x").and_then(Value::as_f64),
            args.get("y").and_then(Value::as_f64),
        ) {
            extract_anchor_16x16(bytes, nx, ny)
        } else {
            None
        };

        let entry = TraceEntry {
            ts: Utc::now().to_rfc3339(),
            source: source.to_string(),
            action: if sensitive {
                "sensitive_step_redacted".to_string()
            } else {
                action.to_string()
            },
            args: safe_args,
            app_class: window.map(|w| w.app_class.clone()).unwrap_or_default(),
            window_title: if sensitive {
                "<REDACTED>".to_string()
            } else {
                window.map(|w| w.title.clone()).unwrap_or_default()
            },
            redacted: sensitive,
            anchor_luma_16x16: anchor,
            intent: if sensitive {
                "Redacted sensitive window step".to_string()
            } else {
                intent.to_string()
            },
        };

        let mut f = open_private_file(&self.trace_path, false, true)?;
        let line = serde_json::to_string(&entry)?;
        writeln!(f, "{line}")?;
        Ok(())
    }
}

/// Read a `trace.jsonl` file into `Vec<TraceEntry>`.
pub fn load_trace_jsonl(path: &Path) -> Result<Vec<TraceEntry>> {
    let raw = std::fs::read_to_string(path)?;
    let mut entries = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        entries.push(serde_json::from_str::<TraceEntry>(trimmed)?);
    }
    Ok(entries)
}

/// Import a Playwright JSON action recording (`{"actions": [...]}` or `[...]`) into `TraceEntry` items.
pub fn import_playwright_json(raw: &str) -> Result<Vec<TraceEntry>> {
    let val: Value = serde_json::from_str(raw)?;
    let items = if let Some(arr) = val.as_array() {
        arr
    } else if let Some(arr) = val.get("actions").and_then(Value::as_array) {
        arr
    } else {
        anyhow::bail!("Expected Playwright JSON array or object with 'actions' array.");
    };

    let now = Utc::now().to_rfc3339();
    let mut out = Vec::new();
    for item in items {
        let kind = item
            .get("name")
            .or_else(|| item.get("action"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let selector = item.get("selector").and_then(Value::as_str).unwrap_or("");
        match kind.as_str() {
            "fill" | "type" => {
                let text = item.get("text").or_else(|| item.get("value")).and_then(Value::as_str).unwrap_or("");
                out.push(TraceEntry {
                    ts: now.clone(),
                    source: "playwright".to_string(),
                    action: "type".to_string(),
                    args: json!({ "text": text, "selector": selector }),
                    app_class: "browser".to_string(),
                    window_title: String::new(),
                    redacted: false,
                    anchor_luma_16x16: None,
                    intent: format!("Fill {selector}"),
                });
            }
            "press" | "press_key" => {
                let key = item.get("key").and_then(Value::as_str).unwrap_or("enter");
                out.push(TraceEntry {
                    ts: now.clone(),
                    source: "playwright".to_string(),
                    action: "press_key".to_string(),
                    args: json!({ "key": key }),
                    app_class: "browser".to_string(),
                    window_title: String::new(),
                    redacted: false,
                    anchor_luma_16x16: None,
                    intent: format!("Press {key}"),
                });
            }
            "click" => {
                let x = item.get("x").and_then(Value::as_f64).unwrap_or(500.0);
                let y = item.get("y").and_then(Value::as_f64).unwrap_or(500.0);
                out.push(TraceEntry {
                    ts: now.clone(),
                    source: "playwright".to_string(),
                    action: "click".to_string(),
                    args: json!({ "x": x, "y": y, "selector": selector }),
                    app_class: "browser".to_string(),
                    window_title: String::new(),
                    redacted: false,
                    anchor_luma_16x16: None,
                    intent: format!("Click {selector}"),
                });
            }
            _ => {}
        }
    }
    Ok(out)
}
