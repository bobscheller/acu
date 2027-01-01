//! Gemini Interactions API HTTP client (`POST {base_url}/v1/interactions`).

use std::time::{Duration, Instant};

use anyhow::Result;
use once_cell::sync::Lazy;
use reqwest::Client;
use serde_json::{json, Value};
use thiserror::Error;

use acu_proto::default_thinking_level;
use acu_proto::url_guard::validate_secret_no_control_chars;

pub const DEFAULT_INTERACTIONS_BASE_URL: &str = "https://generativelanguage.googleapis.com";

static SHARED_GEMINI_HTTP: Lazy<Client> = Lazy::new(|| {
    Client::builder()
        .tcp_nodelay(true)
        .pool_max_idle_per_host(6)
        .pool_idle_timeout(Duration::from_secs(180))
        .http2_keep_alive_interval(Some(Duration::from_secs(25)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(25))
        .build()
        .expect("Failed to build shared Gemini HTTP client")
});

/// Process-wide persistent HTTP/2 client pool shared across Gemini API requests.
pub fn shared_gemini_http_client() -> &'static Client {
    &SHARED_GEMINI_HTTP
}

/// Pre-warm DNS, TCP, TLS 1.3, and HTTP/2 ALPN against the Gemini API origin.
/// Ignores HTTP error statuses (e.g. 404) since only connection setup matters.
pub async fn prewarm_gemini_tls(base_url: &str) {
    let url = format!("{}/", base_url.trim().trim_end_matches('/'));
    let _ = shared_gemini_http_client()
        .head(&url)
        .timeout(Duration::from_secs(3))
        .send()
        .await;
}

#[derive(Debug, Clone, PartialEq)]
pub struct FunctionCallStep {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedStep {
    FunctionCall(FunctionCallStep),
    ModelOutputText(String),
}

#[derive(Debug, Clone, Default)]
pub struct InteractionResponse {
    pub id: String,
    pub steps: Vec<ParsedStep>,
}

impl InteractionResponse {
    pub fn function_calls(&self) -> Vec<&FunctionCallStep> {
        self.steps
            .iter()
            .filter_map(|s| match s {
                ParsedStep::FunctionCall(fc) => Some(fc),
                _ => None,
            })
            .collect()
    }

    pub fn model_output_text(&self) -> String {
        let parts: Vec<&str> = self
            .steps
            .iter()
            .filter_map(|s| match s {
                ParsedStep::ModelOutputText(t) if !t.trim().is_empty() => Some(t.trim()),
                _ => None,
            })
            .collect();
        parts.join(" ").trim().to_string()
    }
}

#[derive(Debug, Error)]
pub enum InteractionsError {
    #[error("Prompt injection detected (HTTP {status}): {message}")]
    PromptInjection { status: u16, message: String },

    #[error("Retryable Gemini API error (HTTP {status:?}): {message}")]
    Retryable { status: Option<u16>, message: String },

    #[error("Gemini API error (HTTP {status}): {message}")]
    Api { status: u16, message: String },

    #[error("Gemini transport error: {0}")]
    Transport(String),
}

impl InteractionsError {
    pub fn is_prompt_injection(&self) -> bool {
        matches!(self, Self::PromptInjection { .. })
    }

    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Retryable { .. })
    }
}

pub fn is_prompt_injection_message(msg: &str) -> bool {
    msg.to_ascii_lowercase()
        .contains("prompt injection detected")
}

pub fn is_retryable_status_or_message(status: Option<u16>, msg: &str) -> bool {
    if let Some(code) = status {
        if matches!(code, 429 | 502 | 503 | 504) {
            return true;
        }
    }
    let low = msg.to_ascii_lowercase();
    low.contains("error code: 429")
        || low.contains("error code: 502")
        || low.contains("error code: 503")
        || low.contains("error code: 504")
        || low.contains("high demand")
        || low.contains("service_unavailable")
        || low.contains("rate limit exceeded")
        || low.contains("resource_exhausted")
        || low.contains("timed out")
        || low.contains("timeout")
}

/// Normalize an initial user turn input into the required Gemini Interactions API wire format:
/// `[{"type": "user_input", "content": [...]}]`.
pub fn format_initial_user_input(blocks: Vec<Value>) -> Value {
    if !blocks.is_empty()
        && blocks
            .iter()
            .all(|b| b.get("type").and_then(Value::as_str) == Some("user_input"))
    {
        return Value::Array(blocks);
    }
    json!([{
        "type": "user_input",
        "content": blocks,
    }])
}

/// Parse an Interactions API JSON body into `InteractionResponse`.
/// Handles `"steps"` as primary and falls back to `"outputs"` when `"steps"` is absent.
pub fn parse_interaction_response(body: &Value) -> InteractionResponse {
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let raw_items = body
        .get("steps")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .or_else(|| body.get("outputs").and_then(Value::as_array));

    let mut steps = Vec::new();
    if let Some(items) = raw_items {
        for item in items {
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            match item_type {
                "function_call" => {
                    let call_id = item
                        .get("id")
                        .or_else(|| item.get("call_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let arguments = item
                        .get("arguments")
                        .or_else(|| item.get("args"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    steps.push(ParsedStep::FunctionCall(FunctionCallStep {
                        id: call_id,
                        name,
                        arguments,
                    }));
                }
                "model_output" => {
                    if let Some(content) = item.get("content").and_then(Value::as_array) {
                        for block in content {
                            if block.get("type").and_then(Value::as_str) == Some("text") {
                                if let Some(txt) = block.get("text").and_then(Value::as_str) {
                                    if !txt.is_empty() {
                                        steps.push(ParsedStep::ModelOutputText(txt.to_string()));
                                    }
                                }
                            }
                        }
                    } else if let Some(txt) = item.get("text").and_then(Value::as_str) {
                        if !txt.is_empty() {
                            steps.push(ParsedStep::ModelOutputText(txt.to_string()));
                        }
                    }
                }
                "text" => {
                    if let Some(txt) = item.get("text").and_then(Value::as_str) {
                        if !txt.is_empty() {
                            steps.push(ParsedStep::ModelOutputText(txt.to_string()));
                        }
                    }
                }
                _ => {
                    if let Some(txt) = item.get("text").and_then(Value::as_str) {
                        if !txt.is_empty() {
                            steps.push(ParsedStep::ModelOutputText(txt.to_string()));
                        }
                    }
                }
            }
        }
    }

    InteractionResponse { id, steps }
}

#[derive(Clone)]
pub struct GeminiInteractionsClient {
    http: Client,
    api_key: String,
    base_url: String,
    timeout: Duration,
}

impl GeminiInteractionsClient {
    pub fn new(api_key: impl Into<String>, base_url: Option<&str>, timeout_s: f64) -> Result<Self> {
        let key = validate_secret_no_control_chars(&api_key.into())?;
        let base = base_url
            .unwrap_or(DEFAULT_INTERACTIONS_BASE_URL)
            .trim()
            .trim_end_matches('/')
            .to_string();
        Ok(Self {
            http: shared_gemini_http_client().clone(),
            api_key: key,
            base_url: base,
            timeout: Duration::from_secs_f64(timeout_s.max(1.0)),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Build the exact JSON body sent to `POST {base_url}/v1/interactions`.
    pub fn build_request_body(
        model: &str,
        tools: &[Value],
        input_payload: Value,
        system_instruction: Option<&str>,
        previous_interaction_id: Option<&str>,
    ) -> Value {
        let wire_input = if previous_interaction_id.is_none() {
            match input_payload {
                Value::Array(blocks) => format_initial_user_input(blocks),
                Value::String(text) => format_initial_user_input(vec![json!({
                    "type": "text",
                    "text": text,
                })]),
                other => other,
            }
        } else {
            input_payload
        };

        let mut body = json!({
            "model": model,
            "input": wire_input,
        });

        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }
        if let Some(tl) = default_thinking_level(model) {
            body["generation_config"] = json!({ "thinking_level": tl });
        }
        if let Some(sys) = system_instruction {
            if !sys.is_empty() {
                body["system_instruction"] = Value::String(sys.to_string());
            }
        }
        if let Some(prev) = previous_interaction_id {
            if !prev.is_empty() {
                body["previous_interaction_id"] = Value::String(prev.to_string());
            }
        }
        body
    }

    pub async fn create_interaction(
        &self,
        model: &str,
        tools: &[Value],
        input_payload: Value,
        system_instruction: Option<&str>,
        previous_interaction_id: Option<&str>,
    ) -> std::result::Result<InteractionResponse, InteractionsError> {
        let url = format!("{}/v1/interactions", self.base_url);
        let body = Self::build_request_body(
            model,
            tools,
            input_payload,
            system_instruction,
            previous_interaction_id,
        );

        let resp = self
            .http
            .post(&url)
            .timeout(self.timeout)
            .header("x-goog-api-key", &self.api_key)
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|err| {
                let msg = err.to_string();
                if err.is_timeout() || is_retryable_status_or_message(None, &msg) {
                    InteractionsError::Retryable {
                        status: None,
                        message: msg,
                    }
                } else {
                    InteractionsError::Transport(msg)
                }
            })?;

        let status = resp.status().as_u16();
        let text = resp
            .text()
            .await
            .map_err(|e| InteractionsError::Transport(e.to_string()))?;

        if status >= 400 {
            if status == 400 && is_prompt_injection_message(&text) {
                return Err(InteractionsError::PromptInjection {
                    status,
                    message: text,
                });
            }
            if is_retryable_status_or_message(Some(status), &text) {
                return Err(InteractionsError::Retryable {
                    status: Some(status),
                    message: text,
                });
            }
            return Err(InteractionsError::Api {
                status,
                message: text,
            });
        }

        let json_body: Value = serde_json::from_str(&text)
            .map_err(|e| InteractionsError::Transport(format!("Invalid JSON response: {e}")))?;
        Ok(parse_interaction_response(&json_body))
    }
}

/// Minimal health-check ping against `POST {base_url}/v1/interactions`.
pub async fn ping_gemini_interactions_with_base_url(
    api_key: &str,
    model: &str,
    base_url: &str,
) -> Result<Value> {
    let client = GeminiInteractionsClient::new(api_key, Some(base_url), 20.0)?;
    let t0 = Instant::now();
    let resp = client
        .create_interaction(
            model,
            &[],
            json!([{"type": "text", "text": "Reply with OK"}]),
            None,
            None,
        )
        .await?;
    let latency_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    Ok(json!({
        "model": model,
        "interaction_id": resp.id,
        "latency_ms": latency_ms,
    }))
}

/// Minimal health-check ping against the default Gemini Interactions API endpoint.
pub async fn ping_gemini_interactions(api_key: &str, model: &str) -> Result<Value> {
    ping_gemini_interactions_with_base_url(api_key, model, DEFAULT_INTERACTIONS_BASE_URL).await
}
