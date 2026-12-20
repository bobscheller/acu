//! Local JSONL audit logger with unconditional recursive secret redaction.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::Utc;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value};

use crate::config::{ensure_private_dir, get_audit_dir, open_private_file};

const SECRET_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "token",
    "access_token",
    "refresh_token",
    "authorization",
    "auth",
    "password",
    "passwd",
    "secret",
    "client_secret",
    "private_key",
];

static INLINE_SECRET_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:Bearer\s+[A-Za-z0-9._~+/=-]{12,}|AIza[0-9A-Za-z_-]{20,}|sk-[A-Za-z0-9_-]{20,})")
        .unwrap()
});

pub fn scrub_value(value: &Value, sensitive: bool) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let key_norm = k.trim().to_ascii_lowercase();
                if (sensitive && key_norm == "text") || SECRET_KEYS.contains(&key_norm.as_str()) {
                    out.insert(k.clone(), Value::String("<REDACTED>".to_string()));
                } else {
                    out.insert(k.clone(), scrub_value(v, sensitive));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(|i| scrub_value(i, sensitive)).collect()),
        Value::String(s) => Value::String(INLINE_SECRET_RE.replace_all(s, "<REDACTED>").into_owned()),
        other => other.clone(),
    }
}

#[derive(Debug, Clone)]
pub struct AuditLogger {
    dir: PathBuf,
}

impl AuditLogger {
    pub fn new(audit_dir: Option<PathBuf>) -> Result<Self> {
        let dir = ensure_private_dir(&audit_dir.unwrap_or_else(get_audit_dir))?;
        Ok(Self { dir })
    }

    pub fn audit_dir(&self) -> &Path {
        &self.dir
    }

    fn log_file_for_today(&self) -> PathBuf {
        let day = Utc::now().format("%Y-%m-%d").to_string();
        self.dir.join(format!("{day}.jsonl"))
    }

    pub fn redact_args(args: &Value, sensitive: bool) -> Value {
        scrub_value(args, sensitive)
    }

    pub fn log(&self, event_type: &str, payload: &Value, sensitive: bool) -> Result<PathBuf> {
        let mut entry = Map::new();
        entry.insert("ts".to_string(), Value::String(Utc::now().to_rfc3339()));
        entry.insert("event".to_string(), Value::String(event_type.to_string()));
        if sensitive {
            entry.insert("redacted".to_string(), Value::Bool(true));
        }
        entry.insert("data".to_string(), Self::redact_args(payload, sensitive));

        let target = self.log_file_for_today();
        let mut file = open_private_file(&target, false, true)?;
        let line = serde_json::to_string(&Value::Object(entry))?;
        writeln!(file, "{line}")?;
        Ok(target)
    }

    pub fn recent_events(&self, limit: usize) -> Vec<Value> {
        let clamped = limit.clamp(1, 100);
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|de| de.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
            .collect();
        files.sort();
        let Some(latest) = files.last() else {
            return Vec::new();
        };
        let Ok(content) = fs::read_to_string(latest) else {
            return Vec::new();
        };
        let lines: Vec<&str> = content.lines().collect();
        let start = lines.len().saturating_sub(clamped);
        let mut out = Vec::new();
        for ln in &lines[start..] {
            if let Ok(v) = serde_json::from_str::<Value>(ln) {
                if v.is_object() {
                    out.push(v);
                }
            }
        }
        out
    }
}
