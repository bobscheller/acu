//! Shared models, state enums, and Gemini model tier configuration.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// High-level daemon/HUD session state matching Qt HUD QML state names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    #[serde(rename = "IDLE")]
    Idle,
    #[serde(rename = "LISTENING")]
    Listening,
    #[serde(rename = "GUIDING")]
    Guiding,
    #[serde(rename = "ACTUATING")]
    Actuating,
    #[serde(rename = "AWAITING_CONFIRMATION")]
    AwaitingConfirmation,
    #[serde(rename = "PAUSED_BY_USER")]
    PausedByUser,
    #[serde(rename = "STOPPED")]
    Stopped,
}

impl SessionState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Listening => "LISTENING",
            Self::Guiding => "GUIDING",
            Self::Actuating => "ACTUATING",
            Self::AwaitingConfirmation => "AWAITING_CONFIRMATION",
            Self::PausedByUser => "PAUSED_BY_USER",
            Self::Stopped => "STOPPED",
        }
    }
}

pub const MODEL_TIERS: &[(&str, &str)] = &[
    ("fast", "gemini-3.5-flash-lite"),
    ("balanced", "gemini-4-hydrogen"),
    ("reasoning", "gemini-4-carbon"),
    ("lite", "gemini-3.5-flash-lite"),
];

pub const FALLBACK_CHAIN: &[&str] = &[
    "gemini-3.5-flash-lite",
    "gemini-4-hydrogen",
    "gemini-4-neon",
    "gemini-4-carbon",
    "gemini-3.8-flash",
];

pub const DEFAULT_LIVE_MODEL: &str = "gemini-4-live";

/// Return the lowest-latency supported `thinking_level` for standard Gemini Computer Use models.
/// Note: `gemini-4-hydrogen` rejects `"minimal"` with HTTP 400 and requires `"low"`.
pub fn default_thinking_level(model_id: &str) -> Option<&'static str> {
    let low = model_id.trim().to_ascii_lowercase();
    if low.contains("3.5-flash-lite") {
        return Some("minimal");
    }
    if low.contains("gemini-4-hydrogen")
        || low.contains("gemini-4-neon")
        || low.contains("gemini-3.8-flash")
    {
        return Some("low");
    }
    if low.contains("gemini-4-carbon") {
        return Some("medium");
    }
    None
}

/// Resolve a tier alias (`fast`, `balanced`, `reasoning`, `lite`) or pass through an explicit model ID.
pub fn resolve_model(tier_or_model: Option<&str>) -> String {
    let raw = tier_or_model.unwrap_or("").trim();
    if raw.is_empty() {
        return "gemini-3.5-flash-lite".to_string();
    }
    let key = raw.to_ascii_lowercase();
    for (tier, model) in MODEL_TIERS {
        if *tier == key {
            return (*model).to_string();
        }
    }
    raw.to_string()
}

pub fn model_for_tier(tier: &str) -> &'static str {
    let key = tier.trim().to_ascii_lowercase();
    for (t, m) in MODEL_TIERS {
        if *t == key {
            return m;
        }
    }
    "gemini-3.5-flash-lite"
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale: f64,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapturedFrame {
    pub display: DisplayInfo,
    pub data: Vec<u8>,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub timestamp_s: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveWindowInfo {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub app_class: String,
    #[serde(default)]
    pub pid: Option<i64>,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub floating: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionReceipt {
    pub action: String,
    pub executed: bool,
    #[serde(default)]
    pub actual_x: Option<i32>,
    #[serde(default)]
    pub actual_y: Option<i32>,
    #[serde(default)]
    pub details: HashMap<String, Value>,
}

impl ActionReceipt {
    pub fn ok(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            executed: true,
            actual_x: None,
            actual_y: None,
            details: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SafetyVerdict {
    /// One of `"allow"`, `"confirm"`, `"yield"`, `"block"`.
    pub action: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub requires_acknowledgement: bool,
}

impl SafetyVerdict {
    pub fn allow() -> Self {
        Self {
            action: "allow".to_string(),
            category: String::new(),
            reason: String::new(),
            requires_acknowledgement: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmationRequest {
    pub request_id: String,
    pub action: String,
    pub intent: String,
    pub reason: String,
    pub category: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    /// One of `"completed"`, `"paused_by_user"`, `"yielded"`, `"blocked"`, `"error"`, `"max_steps"`.
    pub status: String,
    pub summary: String,
    #[serde(default)]
    pub steps_executed: usize,
    #[serde(default)]
    pub interaction_id: Option<String>,
    #[serde(default)]
    pub yield_category: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub active_model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveStateSnapshot {
    pub live_active: bool,
    pub connection_state: String,
    pub live_status: String,
    pub mic_muted: bool,
    pub mic_level: f64,
    pub interaction_status: String,
    pub user_transcript: String,
    pub agent_transcript: String,
    pub privacy_blackout: bool,
    pub has_resumption_handle: bool,
    pub last_error: String,
}

impl Default for LiveStateSnapshot {
    fn default() -> Self {
        Self {
            live_active: false,
            connection_state: "off".to_string(),
            live_status: "off".to_string(),
            mic_muted: false,
            mic_level: 0.0,
            interaction_status: "IDLE".to_string(),
            user_transcript: String::new(),
            agent_transcript: String::new(),
            privacy_blackout: false,
            has_resumption_handle: false,
            last_error: String::new(),
        }
    }
}
