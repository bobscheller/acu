//! Shared schemas and slug validation for "Show-It-Once" recordings and compiled skills.

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

static SKILL_SLUG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,63}$").expect("valid skill slug regex"));

/// Validate a compiled skill slug (`^[a-z0-9][a-z0-9_-]{0,63}$`, preventing path traversal).
pub fn validate_skill_slug(slug: &str) -> anyhow::Result<String> {
    let trimmed = slug.trim().to_ascii_lowercase();
    if !SKILL_SLUG_RE.is_match(&trimmed) {
        anyhow::bail!(
            "Invalid skill slug {:?}; must match ^[a-z0-9][a-z0-9_-]{{0,63}}$.",
            slug
        );
    }
    Ok(trimmed)
}

/// A single recorded action entry saved in `trace.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TraceEntry {
    pub ts: String,
    pub source: String,
    pub action: String,
    pub args: Value,
    #[serde(default)]
    pub app_class: String,
    #[serde(default)]
    pub window_title: String,
    #[serde(default)]
    pub redacted: bool,
    /// Optional base64-encoded 16x16 grayscale (256 bytes) visual anchor around target `(x, y)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_luma_16x16: Option<String>,
    #[serde(default)]
    pub intent: String,
}

/// A single deterministic step in a compiled reusable `workflow.acu.json` skill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillStep {
    pub action: String,
    pub args: Value,
    #[serde(default)]
    pub expected_app_class: String,
    #[serde(default)]
    pub expected_title_contains: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_luma_16x16: Option<String>,
    #[serde(default)]
    pub fallback_goal: String,
}

/// Compiled hybrid deterministic + vision-fallback desktop skill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledSkill {
    pub slug: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub parameters: Vec<String>,
    pub steps: Vec<SkillStep>,
    pub created_at: String,
}
