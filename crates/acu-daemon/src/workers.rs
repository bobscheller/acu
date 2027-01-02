//! Unified `WorkerRouter` dispatching tasks to `local`, `hyprland_virtual`, `remote_mcp`,
//! `hyperv_vm`, or ephemeral `windows_sandbox` workers.

use std::time::Duration;

use acu_proto::settings::{SettingsManager, WorkerConfig};
use acu_proto::url_guard::{normalize_base_url, validate_secret_no_control_chars};
use anyhow::{bail, Result};
use reqwest::redirect::Policy;
use reqwest::Client;
use serde_json::{json, Value};

/// Resolved execution destination for a desktop task.
#[derive(Debug, Clone)]
pub enum ResolvedWorker {
    Local,
    HyprlandVirtual,
    RemoteMcp(WorkerConfig),
    WindowsSandbox(Option<WorkerConfig>),
}

/// Resolve a worker target name or `virtual_desktop` flag against configured `settings.workers`.
pub fn resolve_worker(
    settings: &SettingsManager,
    target: Option<&str>,
    virtual_desktop: bool,
    platform_name: &str,
) -> Result<ResolvedWorker> {
    let raw_target = target.unwrap_or("").trim();
    if !raw_target.is_empty() {
        let low = raw_target.to_ascii_lowercase();
        if low == "local" {
            return Ok(ResolvedWorker::Local);
        }
        if matches!(low.as_str(), "hyprland_virtual" | "acu-virtual") {
            return Ok(ResolvedWorker::HyprlandVirtual);
        }
        if matches!(low.as_str(), "windows_sandbox" | "sandbox") {
            let match_cfg = settings
                .get_workers()
                .into_iter()
                .find(|w| w.enabled && w.kind == "windows_sandbox");
            return Ok(ResolvedWorker::WindowsSandbox(match_cfg));
        }

        let found = settings.get_workers().into_iter().find(|w| {
            w.enabled
                && (w.id.eq_ignore_ascii_case(raw_target)
                    || w.name.eq_ignore_ascii_case(raw_target))
        });
        let Some(cfg) = found else {
            bail!("Worker target {raw_target:?} not found or disabled in settings.workers.");
        };
        return match cfg.kind.as_str() {
            "local" => Ok(ResolvedWorker::Local),
            "hyprland_virtual" => Ok(ResolvedWorker::HyprlandVirtual),
            "windows_sandbox" => Ok(ResolvedWorker::WindowsSandbox(Some(cfg))),
            "remote_mcp" | "hyperv_vm" => Ok(ResolvedWorker::RemoteMcp(cfg)),
            other => bail!("Unsupported worker kind: {other:?}"),
        };
    }

    if virtual_desktop {
        if platform_name.eq_ignore_ascii_case("Hyprland") {
            return Ok(ResolvedWorker::HyprlandVirtual);
        }
        if let Some(def) = settings.get_default_virtual_worker() {
            return match def.kind.as_str() {
                "windows_sandbox" => Ok(ResolvedWorker::WindowsSandbox(Some(def))),
                "hyperv_vm" | "remote_mcp" => Ok(ResolvedWorker::RemoteMcp(def)),
                "hyprland_virtual" => Ok(ResolvedWorker::HyprlandVirtual),
                _ => Ok(ResolvedWorker::Local),
            };
        }
        if platform_name.to_ascii_lowercase().contains("windows") {
            return Ok(ResolvedWorker::WindowsSandbox(None));
        }
        bail!(
            "No default isolated virtual worker configured for {platform_name}. \
Run `packaging/windows/setup-hyperv-worker.ps1` or add a `remote_mcp`/`windows_sandbox` worker in settings.json."
        );
    }

    Ok(ResolvedWorker::Local)
}

/// Build public JSON list of available workers including built-in local/virtual entries.
pub fn list_workers_json(settings: &SettingsManager, platform_name: &str) -> Value {
    let mut items = vec![json!({
        "id": "local",
        "name": format!("Local Desktop ({platform_name})"),
        "kind": "local",
        "enabled": true,
        "builtin": true,
    })];
    if platform_name.eq_ignore_ascii_case("Hyprland") {
        items.push(json!({
            "id": "hyprland_virtual",
            "name": "Hyprland ACU-Virtual",
            "kind": "hyprland_virtual",
            "enabled": true,
            "is_default_virtual": true,
            "builtin": true,
        }));
    } else if platform_name.to_ascii_lowercase().contains("windows") {
        items.push(json!({
            "id": "windows_sandbox",
            "name": "Windows Sandbox (Ephemeral .wsb)",
            "kind": "windows_sandbox",
            "enabled": true,
            "builtin": true,
        }));
    }

    for w in settings.get_workers() {
        items.push(json!({
            "id": w.id,
            "name": w.name,
            "kind": w.kind,
            "url": w.url,
            "has_token": !w.token.trim().is_empty(),
            "is_default_virtual": w.is_default_virtual,
            "enabled": w.enabled,
            "builtin": false,
        }));
    }
    json!({ "workers": items })
}

/// Invoke a tool on a remote `acu-mcp --transport http` worker over Streamable HTTP.
pub async fn call_remote_mcp_tool(
    base_url: &str,
    bearer_token: &str,
    tool_name: &str,
    arguments: &Value,
    timeout_s: f64,
) -> Result<Value> {
    let norm = normalize_base_url(base_url)?;
    let endpoint = if norm.ends_with("/mcp") {
        norm
    } else {
        format!("{norm}/mcp")
    };
    let clean_token = validate_secret_no_control_chars(bearer_token)?;
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs_f64(timeout_s.max(5.0)))
        .build()?;

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments,
        }
    });

    let mut req = client
        .post(&endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if !clean_token.is_empty() {
        req = req.header("Authorization", format!("Bearer {clean_token}"));
    }

    let resp = req.json(&payload).send().await?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if status >= 400 {
        let snippet: String = text.chars().take(240).collect();
        bail!("Remote MCP worker HTTP {status}: {snippet}");
    }

    let body: Value = serde_json::from_str(&text)?;
    if let Some(err) = body.get("error") {
        bail!("Remote MCP error: {err}");
    }
    let result = body.get("result").cloned().unwrap_or(Value::Null);
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let msg = result
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("Remote tool execution failed");
        bail!("{msg}");
    }
    if let Some(sc) = result.get("structuredContent") {
        return Ok(sc.clone());
    }
    if let Some(txt) = result.pointer("/content/0/text").and_then(Value::as_str) {
        if let Ok(parsed) = serde_json::from_str::<Value>(txt) {
            return Ok(parsed);
        }
        return Ok(json!({ "text": txt }));
    }
    Ok(result)
}
