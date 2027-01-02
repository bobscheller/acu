//! Settings persistence, theme presets, per-tier model routing, and masked secret handling.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::Result;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::config::{ensure_private_dir, get_settings_path, open_private_file, resolve_api_key};
use crate::models::{model_for_tier, DEFAULT_LIVE_MODEL};
use crate::url_guard::{
    has_control_chars, mask_webhook_url, normalize_base_url, validate_secret_no_control_chars,
    validate_webhook_url,
};

static HEX_COLOR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap());

pub const TIER_KEYS: &[&str] = &["fast", "balanced", "reasoning", "lite"];

pub const GEMINI_AVAILABLE_MODELS: &[&str] = &[
    "gemini-4-hydrogen",
    "gemini-4-neon",
    "gemini-4-carbon",
    "gemini-3.5-flash-lite",
    "gemini-3.8-flash",
];

pub fn theme_color_keys() -> Value {
    json!([
        {"key": "background", "label": "Background", "group": "Surfaces"},
        {"key": "surface", "label": "Surface", "group": "Surfaces"},
        {"key": "surface_alt", "label": "Surface Alt", "group": "Surfaces"},
        {"key": "surface_hover", "label": "Surface Hover", "group": "Surfaces"},
        {"key": "input_background", "label": "Input Background", "group": "Surfaces"},
        {"key": "border", "label": "Border", "group": "Borders & Text"},
        {"key": "border_hover", "label": "Border Hover", "group": "Borders & Text"},
        {"key": "foreground", "label": "Foreground", "group": "Borders & Text"},
        {"key": "muted", "label": "Muted Text", "group": "Borders & Text"},
        {"key": "accent", "label": "Accent", "group": "Accents & Status"},
        {"key": "accent_foreground", "label": "Accent Text", "group": "Accents & Status"},
        {"key": "success", "label": "Success", "group": "Accents & Status"},
        {"key": "warning", "label": "Warning", "group": "Accents & Status"},
        {"key": "danger", "label": "Danger", "group": "Accents & Status"},
        {"key": "cursor", "label": "Agent Cursor", "group": "Accents & Status"}
    ])
}

fn valid_color_keys() -> HashSet<&'static str> {
    [
        "background",
        "surface",
        "surface_alt",
        "surface_hover",
        "input_background",
        "border",
        "border_hover",
        "foreground",
        "muted",
        "accent",
        "accent_foreground",
        "success",
        "warning",
        "danger",
        "cursor",
    ]
    .into_iter()
    .collect()
}

pub fn theme_presets() -> Vec<Value> {
    vec![
        json!({
            "id": "antigravity_dark",
            "name": "Antigravity Dark",
            "description": "Default rounded dark dialog palette with high-contrast yellow accent.",
            "colors": {
                "background": "#16161B", "surface": "#1C1C24", "surface_alt": "#22222A",
                "surface_hover": "#2B2B35", "input_background": "#101014", "border": "#2E2E38",
                "border_hover": "#454556", "foreground": "#F3F3F6", "muted": "#8E8E9A",
                "accent": "#FFD60A", "accent_foreground": "#111113", "success": "#22C55E",
                "warning": "#F59E0B", "danger": "#EF4444", "cursor": "#FFD60A"
            }
        }),
        json!({
            "id": "system_auto",
            "name": "System Auto (Omarchy / Host)",
            "description": "Follows Omarchy colors.toml live on Linux and host styles in Antigravity.",
            "colors": {
                "background": "#1E1E1E", "surface": "#282828", "surface_alt": "#3C3836",
                "surface_hover": "#484441", "input_background": "#181818", "border": "#504945",
                "border_hover": "#665C54", "foreground": "#D4BE98", "muted": "#928374",
                "accent": "#FFD60A", "accent_foreground": "#111113", "success": "#A9B665",
                "warning": "#D8A657", "danger": "#EA6962", "cursor": "#FFD60A"
            }
        }),
        json!({
            "id": "tokyo_night",
            "name": "Tokyo Night",
            "description": "Cool midnight indigo surfaces with luminous periwinkle blue accent.",
            "colors": {
                "background": "#1A1B26", "surface": "#24283B", "surface_alt": "#292E42",
                "surface_hover": "#333952", "input_background": "#16161E", "border": "#3B4261",
                "border_hover": "#565F89", "foreground": "#C0CAF5", "muted": "#787C99",
                "accent": "#7AA2F7", "accent_foreground": "#15161E", "success": "#9ECE6A",
                "warning": "#E0AF68", "danger": "#F7768E", "cursor": "#7DCFFF"
            }
        }),
        json!({
            "id": "catppuccin_mocha",
            "name": "Catppuccin Mocha",
            "description": "Warm pastel dark theme with mauve accent and soft contrast.",
            "colors": {
                "background": "#1E1E2E", "surface": "#252538", "surface_alt": "#313244",
                "surface_hover": "#45475A", "input_background": "#181825", "border": "#45475A",
                "border_hover": "#585B70", "foreground": "#CDD6F4", "muted": "#9399B2",
                "accent": "#CBA6F7", "accent_foreground": "#11111B", "success": "#A6E3A1",
                "warning": "#F9E2AF", "danger": "#F38BA8", "cursor": "#F5C2E7"
            }
        }),
        json!({
            "id": "gruvbox_dark",
            "name": "Gruvbox Dark",
            "description": "Retro earthy charcoal palette with bright amber-gold accent.",
            "colors": {
                "background": "#282828", "surface": "#32302F", "surface_alt": "#3C3836",
                "surface_hover": "#504945", "input_background": "#1D2021", "border": "#504945",
                "border_hover": "#665C54", "foreground": "#EBDBB2", "muted": "#A89984",
                "accent": "#FABD2F", "accent_foreground": "#1D2021", "success": "#B8BB26",
                "warning": "#FE8019", "danger": "#FB4934", "cursor": "#FABD2F"
            }
        }),
        json!({
            "id": "nord_light",
            "name": "Nord Light",
            "description": "Clean arctic light theme with crisp frost blue accents.",
            "colors": {
                "background": "#ECEFF4", "surface": "#E5E9F0", "surface_alt": "#D8DEE9",
                "surface_hover": "#CBD3E1", "input_background": "#FFFFFF", "border": "#C4CDD9",
                "border_hover": "#9EAAB8", "foreground": "#2E3440", "muted": "#5C677A",
                "accent": "#5E81AC", "accent_foreground": "#FFFFFF", "success": "#3F7A4D",
                "warning": "#B4690E", "danger": "#BF3F4E", "cursor": "#5E81AC"
            }
        }),
    ]
}

fn find_preset(id: &str) -> Option<Value> {
    theme_presets()
        .into_iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
}

pub fn endpoint_templates() -> Value {
    json!([
        {"id": "llama_cpp", "name": "llama.cpp (Local / LAN)", "base_url": "http://127.0.0.1:8080/v1", "default_model": "", "api_key_optional": true, "placeholder": "http://192.168.1.50:8080/v1"},
        {"id": "ollama", "name": "Ollama (Local / LAN)", "base_url": "http://127.0.0.1:11434/v1", "default_model": "", "api_key_optional": true, "placeholder": "http://127.0.0.1:11434/v1"},
        {"id": "lm_studio", "name": "LM Studio", "base_url": "http://127.0.0.1:1234/v1", "default_model": "", "api_key_optional": true, "placeholder": "http://127.0.0.1:1234/v1"},
        {"id": "openai", "name": "OpenAI", "base_url": "https://api.openai.com/v1", "default_model": "gpt-4.1", "api_key_optional": false, "placeholder": "https://api.openai.com/v1"},
        {"id": "openrouter", "name": "OpenRouter", "base_url": "https://openrouter.ai/api/v1", "default_model": "openai/gpt-4.1-mini", "api_key_optional": false, "placeholder": "https://openrouter.ai/api/v1"},
        {"id": "custom", "name": "Custom OpenAI-Compatible", "base_url": "http://192.168.1.100:8080/v1", "default_model": "", "api_key_optional": true, "placeholder": "http://host:port/v1"}
    ])
}

pub fn mask_secret(secret: &str) -> String {
    let s = secret.trim();
    if s.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 8 {
        return "*".repeat(chars.len());
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}...{tail}")
}

fn valid_hex(val: &Value) -> Option<String> {
    let s = val.as_str()?.trim();
    if HEX_COLOR_RE.is_match(s) {
        Some(s.to_ascii_uppercase())
    } else {
        None
    }
}

pub fn default_settings() -> Value {
    json!({
        "settings_version": 2,
        "theme": {
            "preset": "antigravity_dark",
            "colors": {},
            "corner_radius": 16,
            "hud_opacity": 0.96
        },
        "gemini": {
            "api_key": "",
            "live_model": DEFAULT_LIVE_MODEL
        },
        "endpoints": [],
        "tier_routes": {
            "fast": {"provider": "gemini", "model": model_for_tier("fast")},
            "balanced": {"provider": "gemini", "model": model_for_tier("balanced")},
            "reasoning": {"provider": "gemini", "model": model_for_tier("reasoning")},
            "lite": {"provider": "gemini", "model": model_for_tier("lite")}
        },
        "approvals": {
            "timeout_s": 120,
            "callback_base_url": "",
            "channels": []
        },
        "workers": [],
        "mcp_http": {
            "bind": "127.0.0.1:8787",
            "token": "",
            "allowed_origins": []
        }
    })
}

fn merge_loaded(raw: &Value) -> Value {
    let mut data = default_settings();
    let Some(obj) = raw.as_object() else {
        return data;
    };
    let color_keys = valid_color_keys();

    if let Some(rt) = obj.get("theme").and_then(Value::as_object) {
        if let Some(preset) = rt.get("preset").and_then(Value::as_str) {
            if find_preset(preset).is_some() {
                data["theme"]["preset"] = Value::String(preset.to_string());
            }
        }
        if let Some(rc) = rt.get("colors").and_then(Value::as_object) {
            let mut clean = Map::new();
            for (k, v) in rc {
                if color_keys.contains(k.as_str()) {
                    if let Some(hx) = valid_hex(v) {
                        clean.insert(k.clone(), Value::String(hx));
                    }
                }
            }
            data["theme"]["colors"] = Value::Object(clean);
        }
        if let Some(cr) = rt.get("corner_radius").and_then(Value::as_f64) {
            data["theme"]["corner_radius"] = json!((cr as i64).clamp(0, 24));
        }
        if let Some(op) = rt.get("hud_opacity").and_then(Value::as_f64) {
            data["theme"]["hud_opacity"] = json!(op.clamp(0.5, 1.0));
        }
    }

    if let Some(rg) = obj.get("gemini").and_then(Value::as_object) {
        if let Some(k) = rg.get("api_key").and_then(Value::as_str) {
            let t = k.trim();
            if !has_control_chars(t) {
                data["gemini"]["api_key"] = Value::String(t.to_string());
            }
        }
        if let Some(m) = rg.get("live_model").and_then(Value::as_str) {
            let t = m.trim();
            if !t.is_empty() {
                data["gemini"]["live_model"] = Value::String(t.to_string());
            }
        }
    }

    if let Some(eps) = obj.get("endpoints").and_then(Value::as_array) {
        let mut clean_eps = Vec::new();
        let mut seen = HashSet::new();
        for ep in eps {
            let Some(eo) = ep.as_object() else { continue };
            let eid = eo
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("ep-{}", &Uuid::new_v4().simple().to_string()[..8]));
            if !seen.insert(eid.clone()) {
                continue;
            }
            let Some(raw_url) = eo.get("base_url").and_then(Value::as_str) else {
                continue;
            };
            let Ok(norm_url) = normalize_base_url(raw_url) else {
                continue;
            };
            let mut api_key = eo
                .get("api_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if has_control_chars(&api_key) {
                api_key.clear();
            }
            let name = eo
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&eid)
                .to_string();
            let default_model = eo
                .get("default_model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let enabled = eo.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            clean_eps.push(json!({
                "id": eid,
                "name": name,
                "base_url": norm_url,
                "api_key": api_key,
                "default_model": default_model,
                "enabled": enabled
            }));
        }
        data["endpoints"] = Value::Array(clean_eps);
    }

    if let Some(rr) = obj.get("tier_routes").and_then(Value::as_object) {
        for tier in TIER_KEYS {
            if let Some(r) = rr.get(*tier).and_then(Value::as_object) {
                let provider = r
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("gemini")
                    .to_string();
                let model = r
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_for_tier(tier))
                    .to_string();
                data["tier_routes"][*tier] = json!({"provider": provider, "model": model});
            }
        }
    }

    // Migrate untouched v1 Gemini defaults to v2 low-latency tier routing.
    let loaded_version = obj
        .get("settings_version")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    if loaded_version < 2 {
        let fast_is_v1_default = data.pointer("/tier_routes/fast/provider").and_then(Value::as_str)
            == Some("gemini")
            && data.pointer("/tier_routes/fast/model").and_then(Value::as_str)
                == Some("gemini-4-hydrogen");
        if fast_is_v1_default {
            data["tier_routes"]["fast"]["model"] = Value::String(model_for_tier("fast").to_string());
        }
        let balanced_is_v1_default = data
            .pointer("/tier_routes/balanced/provider")
            .and_then(Value::as_str)
            == Some("gemini")
            && data
                .pointer("/tier_routes/balanced/model")
                .and_then(Value::as_str)
                == Some("gemini-4-neon");
        if balanced_is_v1_default {
            data["tier_routes"]["balanced"]["model"] =
                Value::String(model_for_tier("balanced").to_string());
        }
    }
    // Merge approvals config
    if let Some(ap) = obj.get("approvals").and_then(Value::as_object) {
        if let Some(t) = ap.get("timeout_s").and_then(Value::as_u64) {
            data["approvals"]["timeout_s"] = json!(t.clamp(10, 600));
        }
        if let Some(cb) = ap.get("callback_base_url").and_then(Value::as_str) {
            let trimmed = cb.trim();
            if trimmed.is_empty() {
                data["approvals"]["callback_base_url"] = Value::String(String::new());
            } else if let Ok(norm) = normalize_base_url(trimmed) {
                data["approvals"]["callback_base_url"] = Value::String(norm);
            }
        }
        if let Some(chs) = ap.get("channels").and_then(Value::as_array) {
            let mut clean_chs = Vec::new();
            let mut seen = HashSet::new();
            for ch in chs {
                let Some(co) = ch.as_object() else { continue };
                let cid = co
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("ch-{}", &Uuid::new_v4().simple().to_string()[..8]));
                if !seen.insert(cid.clone()) {
                    continue;
                }
                let kind = co
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("google_chat")
                    .trim()
                    .to_ascii_lowercase();
                if !matches!(
                    kind.as_str(),
                    "google_chat" | "ms_teams" | "ntfy" | "generic_webhook"
                ) {
                    continue;
                }
                let raw_url = co.get("webhook_url").and_then(Value::as_str).unwrap_or("").trim();
                let webhook_url = if raw_url.is_empty() {
                    String::new()
                } else if let Ok(u) = validate_webhook_url(raw_url) {
                    u
                } else {
                    continue;
                };
                let mut secret = co
                    .get("secret")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if has_control_chars(&secret) {
                    secret.clear();
                }
                let name = co
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&cid)
                    .to_string();
                let enabled = co.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                clean_chs.push(json!({
                    "id": cid,
                    "name": name,
                    "kind": kind,
                    "webhook_url": webhook_url,
                    "secret": secret,
                    "enabled": enabled
                }));
            }
            data["approvals"]["channels"] = Value::Array(clean_chs);
        }
    }

    // Merge workers config
    if let Some(ws) = obj.get("workers").and_then(Value::as_array) {
        let mut clean_ws = Vec::new();
        let mut seen = HashSet::new();
        for w in ws {
            let Some(wo) = w.as_object() else { continue };
            let wid = wo
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("wk-{}", &Uuid::new_v4().simple().to_string()[..8]));
            if !seen.insert(wid.clone()) {
                continue;
            }
            let kind = wo
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("remote_mcp")
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                kind.as_str(),
                "local" | "hyprland_virtual" | "remote_mcp" | "hyperv_vm" | "windows_sandbox"
            ) {
                continue;
            }
            let raw_url = wo.get("url").and_then(Value::as_str).unwrap_or("").trim();
            let url = if raw_url.is_empty() {
                String::new()
            } else if let Ok(u) = normalize_base_url(raw_url) {
                u
            } else {
                continue;
            };
            let mut token = wo
                .get("token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if has_control_chars(&token) {
                token.clear();
            }
            let name = wo
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&wid)
                .to_string();
            let is_default_virtual = wo
                .get("is_default_virtual")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let enabled = wo.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            clean_ws.push(json!({
                "id": wid,
                "name": name,
                "kind": kind,
                "url": url,
                "token": token,
                "is_default_virtual": is_default_virtual,
                "enabled": enabled
            }));
        }
        data["workers"] = Value::Array(clean_ws);
    }

    // Merge mcp_http config
    if let Some(mh) = obj.get("mcp_http").and_then(Value::as_object) {
        if let Some(b) = mh.get("bind").and_then(Value::as_str).map(str::trim) {
            if !b.is_empty() && !has_control_chars(b) {
                data["mcp_http"]["bind"] = Value::String(b.to_string());
            }
        }
        if let Some(t) = mh.get("token").and_then(Value::as_str) {
            let trimmed = t.trim();
            if !has_control_chars(trimmed) {
                data["mcp_http"]["token"] = Value::String(trimmed.to_string());
            }
        }
        if let Some(origins) = mh.get("allowed_origins").and_then(Value::as_array) {
            let clean: Vec<Value> = origins
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !has_control_chars(s))
                .map(|s| Value::String(s.to_string()))
                .collect();
            data["mcp_http"]["allowed_origins"] = Value::Array(clean);
        }
    }

    data["settings_version"] = json!(2);

    data
}

#[derive(Debug, Clone)]
pub struct ApprovalChannelConfig {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub webhook_url: String,
    pub secret: String,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct ApprovalsConfig {
    pub timeout_s: u64,
    pub callback_base_url: String,
    pub channels: Vec<ApprovalChannelConfig>,
}

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub url: String,
    pub token: String,
    pub is_default_virtual: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct McpHttpConfig {
    pub bind: String,
    pub token: String,
    pub allowed_origins: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EndpointConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub default_model: String,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct SettingsManager {
    path: PathBuf,
    data: Arc<RwLock<Value>>,
}

impl SettingsManager {
    pub fn new(settings_path: Option<PathBuf>) -> Self {
        let path = settings_path.unwrap_or_else(get_settings_path);
        let mgr = Self {
            path,
            data: Arc::new(RwLock::new(default_settings())),
        };
        mgr.reload();
        mgr
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reload(&self) {
        let next = if self.path.is_file() {
            fs::read_to_string(&self.path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .map(|v| merge_loaded(&v))
                .unwrap_or_else(default_settings)
        } else {
            default_settings()
        };
        *self.data.write().unwrap() = next;
    }

    fn save_locked(&self, data: &Value) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            ensure_private_dir(parent)?;
        }
        if let Ok(meta) = fs::symlink_metadata(&self.path) {
            if meta.file_type().is_symlink() {
                anyhow::bail!("Refusing to write settings through symlink: {}", self.path.display());
            }
        }
        let tmp_path = self.path.with_extension("json.tmp");
        if let Ok(meta) = fs::symlink_metadata(&tmp_path) {
            if meta.file_type().is_symlink() {
                fs::remove_file(&tmp_path)?;
            }
        }
        let payload = format!("{}\n", serde_json::to_string_pretty(data)?);
        let mut f = open_private_file(&tmp_path, true, false)?;
        f.write_all(payload.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp_path, &self.path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn get_gemini_api_key(&self) -> String {
        self.data
            .read()
            .unwrap()
            .pointer("/gemini/api_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    }

    pub fn get_live_model(&self) -> String {
        self.data
            .read()
            .unwrap()
            .pointer("/gemini/live_model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_LIVE_MODEL)
            .to_string()
    }

    pub fn get_endpoint(&self, endpoint_id: &str) -> Option<EndpointConfig> {
        let guard = self.data.read().unwrap();
        let eps = guard.get("endpoints")?.as_array()?;
        for ep in eps {
            if ep.get("id").and_then(Value::as_str) == Some(endpoint_id) {
                return Some(EndpointConfig {
                    id: endpoint_id.to_string(),
                    name: ep.get("name").and_then(Value::as_str).unwrap_or(endpoint_id).to_string(),
                    base_url: ep.get("base_url").and_then(Value::as_str).unwrap_or("").to_string(),
                    api_key: ep.get("api_key").and_then(Value::as_str).unwrap_or("").to_string(),
                    default_model: ep
                        .get("default_model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    enabled: ep.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                });
            }
        }
        None
    }

    pub fn resolved_theme(&self) -> Value {
        let guard = self.data.read().unwrap();
        let theme = &guard["theme"];
        let mut preset_id = theme
            .get("preset")
            .and_then(Value::as_str)
            .unwrap_or("antigravity_dark");
        let preset_val = find_preset(preset_id).unwrap_or_else(|| {
            preset_id = "antigravity_dark";
            find_preset("antigravity_dark").unwrap()
        });
        let mut merged = preset_val["colors"].as_object().cloned().unwrap_or_default();
        let overrides = theme
            .get("colors")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in &overrides {
            merged.insert(k.clone(), v.clone());
        }
        json!({
            "preset": preset_id,
            "colors": Value::Object(merged),
            "overrides": Value::Object(overrides),
            "corner_radius": theme.get("corner_radius").and_then(Value::as_i64).unwrap_or(16),
            "hud_opacity": theme.get("hud_opacity").and_then(Value::as_f64).unwrap_or(0.96)
        })
    }

    pub fn to_public_dict(&self) -> Value {
        let stored_key = self.get_gemini_api_key();
        let (resolved_key, key_source) = resolve_api_key(
            if stored_key.is_empty() {
                None
            } else {
                Some(stored_key.as_str())
            },
            None,
            true,
        );
        let guard = self.data.read().unwrap();
        let mut public_eps = Vec::new();
        if let Some(eps) = guard.get("endpoints").and_then(Value::as_array) {
            for ep in eps {
                let ek = ep.get("api_key").and_then(Value::as_str).unwrap_or("").trim();
                public_eps.push(json!({
                    "id": ep["id"],
                    "name": ep["name"],
                    "base_url": ep["base_url"],
                    "default_model": ep["default_model"],
                    "enabled": ep.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    "has_api_key": !ek.is_empty(),
                    "api_key_masked": mask_secret(ek)
                }));
            }
        }
        let routes = guard["tier_routes"].clone();
        let mut public_channels = Vec::new();
        if let Some(chs) = guard.pointer("/approvals/channels").and_then(Value::as_array) {
            for ch in chs {
                let raw_url = ch.get("webhook_url").and_then(Value::as_str).unwrap_or("");
                let secret = ch.get("secret").and_then(Value::as_str).unwrap_or("");
                public_channels.push(json!({
                    "id": ch["id"],
                    "name": ch["name"],
                    "kind": ch["kind"],
                    "webhook_url_masked": mask_webhook_url(raw_url),
                    "has_webhook_url": !raw_url.trim().is_empty(),
                    "has_secret": !secret.trim().is_empty(),
                    "secret_masked": mask_secret(secret),
                    "enabled": ch.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                }));
            }
        }
        let approvals_public = json!({
            "timeout_s": guard.pointer("/approvals/timeout_s").and_then(Value::as_u64).unwrap_or(120),
            "callback_base_url": guard.pointer("/approvals/callback_base_url").and_then(Value::as_str).unwrap_or(""),
            "channels": public_channels
        });
        let mut public_workers = Vec::new();
        if let Some(ws) = guard.get("workers").and_then(Value::as_array) {
            for w in ws {
                let tok = w.get("token").and_then(Value::as_str).unwrap_or("");
                public_workers.push(json!({
                    "id": w["id"],
                    "name": w["name"],
                    "kind": w["kind"],
                    "url": w["url"],
                    "has_token": !tok.trim().is_empty(),
                    "token_masked": mask_secret(tok),
                    "is_default_virtual": w.get("is_default_virtual").and_then(Value::as_bool).unwrap_or(false),
                    "enabled": w.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                }));
            }
        }
        let mcp_tok = guard.pointer("/mcp_http/token").and_then(Value::as_str).unwrap_or("");
        let mcp_http_public = json!({
            "bind": guard.pointer("/mcp_http/bind").and_then(Value::as_str).unwrap_or("127.0.0.1:8787"),
            "has_token": !mcp_tok.trim().is_empty(),
            "token_masked": mask_secret(mcp_tok),
            "allowed_origins": guard.pointer("/mcp_http/allowed_origins").cloned().unwrap_or_else(|| json!([]))
        });
        drop(guard);

        let masked_source = if !stored_key.is_empty() {
            stored_key.as_str()
        } else {
            resolved_key.as_deref().unwrap_or("")
        };

        json!({
            "settings_path": self.path.display().to_string(),
            "theme": self.resolved_theme(),
            "gemini": {
                "has_saved_key": !stored_key.is_empty(),
                "has_key": resolved_key.is_some(),
                "key_source": if !stored_key.is_empty() { "settings:gemini_api_key".to_string() } else { key_source },
                "api_key_masked": mask_secret(masked_source),
                "live_model": self.get_live_model(),
                "available_models": GEMINI_AVAILABLE_MODELS
            },
            "endpoints": public_eps,
            "tier_routes": routes,
            "approvals": approvals_public,
            "workers": public_workers,
            "mcp_http": mcp_http_public,
            "presets": theme_presets(),
            "color_keys": theme_color_keys(),
            "endpoint_templates": endpoint_templates()
        })
    }

    pub fn apply_update(&self, patch: &Value) -> Result<Value> {
        let Some(pobj) = patch.as_object() else {
            return Ok(self.to_public_dict());
        };
        let color_keys = valid_color_keys();

        {
            let mut guard = self.data.write().unwrap();
            let mut next = guard.clone();

            if let Some(tp) = pobj.get("theme").and_then(Value::as_object) {
                let reset_colors = tp.get("reset_colors").and_then(Value::as_bool).unwrap_or(false);
                if let Some(pid) = tp.get("preset").and_then(Value::as_str).map(str::trim) {
                    if find_preset(pid).is_some() {
                        let cur_pid = next["theme"]["preset"].as_str().unwrap_or("").to_string();
                        if reset_colors || (pid != cur_pid && !tp.contains_key("colors")) {
                            next["theme"]["colors"] = json!({});
                        }
                        next["theme"]["preset"] = Value::String(pid.to_string());
                    }
                }
                if reset_colors {
                    next["theme"]["colors"] = json!({});
                }
                if let Some(tc) = tp.get("colors").and_then(Value::as_object) {
                    let mut colors = next["theme"]["colors"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default();
                    for (k, v) in tc {
                        if !color_keys.contains(k.as_str()) {
                            continue;
                        }
                        if v.is_null() || v.as_str() == Some("") {
                            colors.remove(k);
                        } else if let Some(hx) = valid_hex(v) {
                            colors.insert(k.clone(), Value::String(hx));
                        }
                    }
                    next["theme"]["colors"] = Value::Object(colors);
                }
                if let Some(cr) = tp.get("corner_radius").and_then(Value::as_f64) {
                    next["theme"]["corner_radius"] = json!((cr as i64).clamp(0, 24));
                }
                if let Some(op) = tp.get("hud_opacity").and_then(Value::as_f64) {
                    next["theme"]["hud_opacity"] = json!(op.clamp(0.5, 1.0));
                }
            }

            if let Some(gp) = pobj.get("gemini").and_then(Value::as_object) {
                if gp.get("clear_api_key").and_then(Value::as_bool).unwrap_or(false) {
                    next["gemini"]["api_key"] = Value::String(String::new());
                } else if let Some(k) = gp.get("api_key").and_then(Value::as_str) {
                    if !k.trim().is_empty() {
                        let clean = validate_secret_no_control_chars(k)?;
                        next["gemini"]["api_key"] = Value::String(clean);
                    }
                }
                if let Some(m) = gp.get("live_model").and_then(Value::as_str) {
                    let t = m.trim();
                    if !t.is_empty() {
                        next["gemini"]["live_model"] = Value::String(t.to_string());
                    }
                }
            }

            if let Some(eps) = pobj.get("endpoints").and_then(Value::as_array) {
                let mut existing: HashMap<String, String> = HashMap::new();
                if let Some(cur_eps) = next["endpoints"].as_array() {
                    for e in cur_eps {
                        if let (Some(id), Some(k)) = (
                            e.get("id").and_then(Value::as_str),
                            e.get("api_key").and_then(Value::as_str),
                        ) {
                            existing.insert(id.to_string(), k.to_string());
                        }
                    }
                }
                let mut next_eps = Vec::new();
                let mut seen = HashSet::new();
                for item in eps {
                    let Some(io) = item.as_object() else { continue };
                    let eid = io
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| {
                            format!("ep-{}", &Uuid::new_v4().simple().to_string()[..8])
                        });
                    if !seen.insert(eid.clone()) {
                        continue;
                    }
                    let raw_url = io.get("base_url").and_then(Value::as_str).unwrap_or("").trim();
                    if raw_url.is_empty() {
                        continue;
                    }
                    let base_url = normalize_base_url(raw_url)?;
                    let api_key =
                        if io.get("clear_api_key").and_then(Value::as_bool).unwrap_or(false) {
                            String::new()
                        } else if let Some(k) = io.get("api_key").and_then(Value::as_str) {
                            if !k.trim().is_empty() {
                                validate_secret_no_control_chars(k)?
                            } else {
                                existing.get(&eid).cloned().unwrap_or_default()
                            }
                        } else {
                            existing.get(&eid).cloned().unwrap_or_default()
                        };
                    let name = io
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&eid)
                        .to_string();
                    let default_model = io
                        .get("default_model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let enabled = io.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    next_eps.push(json!({
                        "id": eid,
                        "name": name,
                        "base_url": base_url,
                        "api_key": api_key,
                        "default_model": default_model,
                        "enabled": enabled
                    }));
                }
                next["endpoints"] = Value::Array(next_eps);
            }

            if let Some(rp) = pobj.get("tier_routes").and_then(Value::as_object) {
                for tier in TIER_KEYS {
                    if let Some(r) = rp.get(*tier).and_then(Value::as_object) {
                        let provider = r
                            .get("provider")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("gemini")
                            .to_string();
                        let mut model = r
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if model.is_empty() {
                            if provider == "gemini" {
                                model = model_for_tier(tier).to_string();
                            } else if let Some(eps) = next["endpoints"].as_array() {
                                for ep in eps {
                                    if ep.get("id").and_then(Value::as_str) == Some(&provider) {
                                        model = ep
                                            .get("default_model")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .trim()
                                            .to_string();
                                        break;
                                    }
                                }
                            }
                        }
                        next["tier_routes"][*tier] =
                            json!({"provider": provider, "model": model});
                    }
                }
            }

            if let Some(ap) = pobj.get("approvals").and_then(Value::as_object) {
                if let Some(t) = ap.get("timeout_s").and_then(Value::as_u64) {
                    next["approvals"]["timeout_s"] = json!(t.clamp(10, 600));
                }
                if let Some(cb) = ap.get("callback_base_url").and_then(Value::as_str) {
                    let trimmed = cb.trim();
                    if trimmed.is_empty() {
                        next["approvals"]["callback_base_url"] = Value::String(String::new());
                    } else {
                        next["approvals"]["callback_base_url"] =
                            Value::String(normalize_base_url(trimmed)?);
                    }
                }
                if let Some(chs) = ap.get("channels").and_then(Value::as_array) {
                    let mut existing_urls: HashMap<String, String> = HashMap::new();
                    let mut existing_secrets: HashMap<String, String> = HashMap::new();
                    if let Some(cur) = next.pointer("/approvals/channels").and_then(Value::as_array) {
                        for c in cur {
                            if let Some(id) = c.get("id").and_then(Value::as_str) {
                                existing_urls.insert(
                                    id.to_string(),
                                    c.get("webhook_url").and_then(Value::as_str).unwrap_or("").to_string(),
                                );
                                existing_secrets.insert(
                                    id.to_string(),
                                    c.get("secret").and_then(Value::as_str).unwrap_or("").to_string(),
                                );
                            }
                        }
                    }
                    let mut next_chs = Vec::new();
                    let mut seen = HashSet::new();
                    for item in chs {
                        let Some(co) = item.as_object() else { continue };
                        let cid = co
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("ch-{}", &Uuid::new_v4().simple().to_string()[..8]));
                        if !seen.insert(cid.clone()) {
                            continue;
                        }
                        let kind = co
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("google_chat")
                            .trim()
                            .to_ascii_lowercase();
                        if !matches!(
                            kind.as_str(),
                            "google_chat" | "ms_teams" | "ntfy" | "generic_webhook"
                        ) {
                            anyhow::bail!("Unsupported approval channel kind: {kind:?}");
                        }
                        let webhook_url = if let Some(u) = co.get("webhook_url").and_then(Value::as_str) {
                            let t = u.trim();
                            if t.is_empty() {
                                existing_urls.get(&cid).cloned().unwrap_or_default()
                            } else {
                                validate_webhook_url(t)?
                            }
                        } else {
                            existing_urls.get(&cid).cloned().unwrap_or_default()
                        };
                        let secret = if co.get("clear_secret").and_then(Value::as_bool).unwrap_or(false) {
                            String::new()
                        } else if let Some(s) = co.get("secret").and_then(Value::as_str) {
                            let t = s.trim();
                            if t.is_empty() {
                                existing_secrets.get(&cid).cloned().unwrap_or_default()
                            } else {
                                validate_secret_no_control_chars(t)?
                            }
                        } else {
                            existing_secrets.get(&cid).cloned().unwrap_or_default()
                        };
                        let name = co
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&cid)
                            .to_string();
                        let enabled = co.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        next_chs.push(json!({
                            "id": cid,
                            "name": name,
                            "kind": kind,
                            "webhook_url": webhook_url,
                            "secret": secret,
                            "enabled": enabled
                        }));
                    }
                    next["approvals"]["channels"] = Value::Array(next_chs);
                }
            }

            if let Some(ws) = pobj.get("workers").and_then(Value::as_array) {
                let mut existing_tokens: HashMap<String, String> = HashMap::new();
                if let Some(cur) = next.get("workers").and_then(Value::as_array) {
                    for w in cur {
                        if let Some(id) = w.get("id").and_then(Value::as_str) {
                            existing_tokens.insert(
                                id.to_string(),
                                w.get("token").and_then(Value::as_str).unwrap_or("").to_string(),
                            );
                        }
                    }
                }
                let mut next_ws = Vec::new();
                let mut seen = HashSet::new();
                for item in ws {
                    let Some(wo) = item.as_object() else { continue };
                    let wid = wo
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("wk-{}", &Uuid::new_v4().simple().to_string()[..8]));
                    if !seen.insert(wid.clone()) {
                        continue;
                    }
                    let kind = wo
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("remote_mcp")
                        .trim()
                        .to_ascii_lowercase();
                    if !matches!(
                        kind.as_str(),
                        "local" | "hyprland_virtual" | "remote_mcp" | "hyperv_vm" | "windows_sandbox"
                    ) {
                        anyhow::bail!("Unsupported worker kind: {kind:?}");
                    }
                    let raw_url = wo.get("url").and_then(Value::as_str).unwrap_or("").trim();
                    let url = if raw_url.is_empty() {
                        String::new()
                    } else {
                        normalize_base_url(raw_url)?
                    };
                    let token = if wo.get("clear_token").and_then(Value::as_bool).unwrap_or(false) {
                        String::new()
                    } else if let Some(t) = wo.get("token").and_then(Value::as_str) {
                        let tr = t.trim();
                        if tr.is_empty() {
                            existing_tokens.get(&wid).cloned().unwrap_or_default()
                        } else {
                            validate_secret_no_control_chars(tr)?
                        }
                    } else {
                        existing_tokens.get(&wid).cloned().unwrap_or_default()
                    };
                    let name = wo
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&wid)
                        .to_string();
                    let is_default_virtual = wo
                        .get("is_default_virtual")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let enabled = wo.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    next_ws.push(json!({
                        "id": wid,
                        "name": name,
                        "kind": kind,
                        "url": url,
                        "token": token,
                        "is_default_virtual": is_default_virtual,
                        "enabled": enabled
                    }));
                }
                next["workers"] = Value::Array(next_ws);
            }

            if let Some(mh) = pobj.get("mcp_http").and_then(Value::as_object) {
                if let Some(b) = mh.get("bind").and_then(Value::as_str).map(str::trim) {
                    if !b.is_empty() {
                        if has_control_chars(b) {
                            anyhow::bail!("mcp_http.bind must not contain control characters.");
                        }
                        next["mcp_http"]["bind"] = Value::String(b.to_string());
                    }
                }
                if mh.get("clear_token").and_then(Value::as_bool).unwrap_or(false) {
                    next["mcp_http"]["token"] = Value::String(String::new());
                } else if let Some(t) = mh.get("token").and_then(Value::as_str) {
                    let tr = t.trim();
                    if !tr.is_empty() {
                        next["mcp_http"]["token"] =
                            Value::String(validate_secret_no_control_chars(tr)?);
                    }
                }
                if let Some(origins) = mh.get("allowed_origins").and_then(Value::as_array) {
                    let clean: Vec<Value> = origins
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !has_control_chars(s))
                        .map(|s| Value::String(s.to_string()))
                        .collect();
                    next["mcp_http"]["allowed_origins"] = Value::Array(clean);
                }
            }

            self.save_locked(&next)?;
            *guard = next;
        }

        Ok(self.to_public_dict())
    }

    pub fn get_approvals_config(&self) -> ApprovalsConfig {
        let guard = self.data.read().unwrap();
        let timeout_s = guard
            .pointer("/approvals/timeout_s")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(10, 600);
        let callback_base_url = guard
            .pointer("/approvals/callback_base_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut channels = Vec::new();
        if let Some(chs) = guard.pointer("/approvals/channels").and_then(Value::as_array) {
            for c in chs {
                channels.push(ApprovalChannelConfig {
                    id: c.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                    name: c.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    kind: c
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("google_chat")
                        .to_string(),
                    webhook_url: c
                        .get("webhook_url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    secret: c.get("secret").and_then(Value::as_str).unwrap_or("").to_string(),
                    enabled: c.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                });
            }
        }
        ApprovalsConfig {
            timeout_s,
            callback_base_url,
            channels,
        }
    }

    pub fn get_workers(&self) -> Vec<WorkerConfig> {
        let guard = self.data.read().unwrap();
        let mut out = Vec::new();
        if let Some(ws) = guard.get("workers").and_then(Value::as_array) {
            for w in ws {
                out.push(WorkerConfig {
                    id: w.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                    name: w.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    kind: w
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("remote_mcp")
                        .to_string(),
                    url: w.get("url").and_then(Value::as_str).unwrap_or("").to_string(),
                    token: w.get("token").and_then(Value::as_str).unwrap_or("").to_string(),
                    is_default_virtual: w
                        .get("is_default_virtual")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    enabled: w.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                });
            }
        }
        out
    }

    pub fn get_default_virtual_worker(&self) -> Option<WorkerConfig> {
        let workers = self.get_workers();
        workers
            .iter()
            .find(|w| w.enabled && w.is_default_virtual)
            .cloned()
            .or_else(|| {
                workers
                    .into_iter()
                    .find(|w| w.enabled && matches!(w.kind.as_str(), "hyperv_vm" | "windows_sandbox"))
            })
    }

    pub fn get_mcp_http_config(&self) -> McpHttpConfig {
        let guard = self.data.read().unwrap();
        McpHttpConfig {
            bind: guard
                .pointer("/mcp_http/bind")
                .and_then(Value::as_str)
                .unwrap_or("127.0.0.1:8787")
                .to_string(),
            token: guard
                .pointer("/mcp_http/token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            allowed_origins: guard
                .pointer("/mcp_http/allowed_origins")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn resolve_tier(&self, tier_or_model: Option<&str>) -> (String, String, Option<EndpointConfig>) {
        let raw = tier_or_model.unwrap_or("fast").trim();
        let raw = if raw.is_empty() { "fast" } else { raw };
        let key = raw.to_ascii_lowercase();
        if TIER_KEYS.contains(&key.as_str()) {
            let guard = self.data.read().unwrap();
            let route = &guard["tier_routes"][key.as_str()];
            let provider = route
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("gemini")
                .to_string();
            let model = route
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(model_for_tier(&key))
                .to_string();
            drop(guard);
            if provider == "gemini" {
                return ("gemini".to_string(), model, None);
            }
            if let Some(ep) = self.get_endpoint(&provider) {
                if ep.enabled {
                    let chosen = if model.is_empty() {
                        ep.default_model.clone()
                    } else {
                        model
                    };
                    return (provider, chosen, Some(ep));
                }
            }
            return ("gemini".to_string(), model_for_tier(&key).to_string(), None);
        }

        if let Some((prefix, rest)) = raw.split_once('/') {
            if let Some(ep) = self.get_endpoint(prefix.trim()) {
                if ep.enabled {
                    let m = rest.trim();
                    let chosen = if m.is_empty() {
                        ep.default_model.clone()
                    } else {
                        m.to_string()
                    };
                    return (ep.id.clone(), chosen, Some(ep));
                }
            }
        }

        ("gemini".to_string(), raw.to_string(), None)
    }
}
