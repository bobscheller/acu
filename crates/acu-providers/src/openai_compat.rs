//! OpenAI-compatible Chat Completions provider (OpenAI, OpenRouter, Ollama, LM Studio, LAN llama.cpp).

use std::time::{Duration, Instant};

use anyhow::Result;
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use reqwest::Client;
use serde_json::{json, Value};
use uuid::Uuid;

use acu_proto::schemas::{annotate_screen_parameters, annotate_screen_tool, yield_to_user_tool};
use acu_proto::url_guard::{normalize_base_url, validate_secret_no_control_chars};

use crate::gemini_interactions::{FunctionCallStep, InteractionResponse, ParsedStep};

static JSON_BLOCK_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?s)```(?:json)?\s*(\{.*?\})\s*```").unwrap());

fn build_no_redirect_client(timeout_s: f64) -> Result<Client> {
    Ok(Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs_f64(timeout_s.max(0.5)))
        .build()?)
}

fn auth_headers(api_key: &str) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let clean = validate_secret_no_control_chars(api_key)?;
    if !clean.is_empty() {
        let hv = HeaderValue::from_str(&format!("Bearer {clean}"))
            .map_err(|_| anyhow::anyhow!("Invalid API key header value."))?;
        headers.insert(AUTHORIZATION, hv);
    }
    Ok(headers)
}

/// Probe `GET <base_url>/models` and return `{ok, base_url, latency_ms, models, error?}`.
/// Supports both OpenAI (`data[].id`) and Ollama (`models[].name`) response formats.
pub async fn probe_openai_endpoint(base_url: &str, api_key: &str, timeout_s: f64) -> Value {
    let norm = match normalize_base_url(base_url) {
        Ok(u) => u,
        Err(err) => {
            return json!({
                "ok": false,
                "error": err.to_string(),
                "models": [],
                "base_url": base_url,
            });
        }
    };

    let headers = match auth_headers(api_key) {
        Ok(h) => h,
        Err(err) => {
            return json!({
                "ok": false,
                "error": err.to_string(),
                "models": [],
                "base_url": norm,
            });
        }
    };

    let client = match build_no_redirect_client(timeout_s) {
        Ok(c) => c,
        Err(err) => {
            return json!({
                "ok": false,
                "error": err.to_string(),
                "models": [],
                "base_url": norm,
            });
        }
    };

    let url = format!("{norm}/models");
    let t0 = Instant::now();
    let resp = match client.get(&url).headers(headers).send().await {
        Ok(r) => r,
        Err(err) => {
            let latency_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
            return json!({
                "ok": false,
                "base_url": norm,
                "latency_ms": latency_ms,
                "models": [],
                "error": err.to_string(),
            });
        }
    };

    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let latency_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;

    if status >= 400 {
        let snippet: String = text.chars().take(240).collect();
        return json!({
            "ok": false,
            "base_url": norm,
            "latency_ms": latency_ms,
            "models": [],
            "error": format!("HTTP {status}: {snippet}"),
        });
    }

    let body: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(err) => {
            return json!({
                "ok": false,
                "base_url": norm,
                "latency_ms": latency_ms,
                "models": [],
                "error": format!("Invalid JSON: {err}"),
            });
        }
    };

    let mut models: Vec<String> = Vec::new();
    if let Some(raw_list) = body.get("data").and_then(Value::as_array) {
        for entry in raw_list {
            if let Some(id) = entry.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    models.push(id.to_string());
                }
            }
        }
    } else if let Some(raw_models) = body.get("models").and_then(Value::as_array) {
        for entry in raw_models {
            if let Some(name) = entry.get("name").and_then(Value::as_str) {
                if !name.is_empty() {
                    models.push(name.to_string());
                }
            } else if let Some(name) = entry.as_str() {
                if !name.is_empty() {
                    models.push(name.to_string());
                }
            }
        }
    }

    json!({
        "ok": true,
        "base_url": norm,
        "latency_ms": latency_ms,
        "models": models,
    })
}

fn fn_tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": properties,
                "required": required,
            }
        }
    })
}

/// Build OpenAI function-calling tool schemas matching all 17 desktop actions + `yield_to_user` + `annotate_screen`.
pub fn build_openai_desktop_tools(guide_only: bool) -> Vec<Value> {
    let ann_def = annotate_screen_tool();
    let annotate_tool = json!({
        "type": "function",
        "function": {
            "name": ann_def["name"],
            "description": ann_def["description"],
            "parameters": annotate_screen_parameters(),
        }
    });
    if guide_only {
        return vec![annotate_tool];
    }

    let yield_def = yield_to_user_tool();
    let yield_tool = json!({
        "type": "function",
        "function": {
            "name": yield_def["name"],
            "description": yield_def["description"],
            "parameters": yield_def["parameters"],
        }
    });

    let intent_prop = json!({"type": "string", "description": "Short explanation of this action."});
    let xy_props = json!({
        "x": {"type": "integer", "description": "Normalized X coordinate (0..999)."},
        "y": {"type": "integer", "description": "Normalized Y coordinate (0..999)."},
        "intent": intent_prop.clone(),
    });

    vec![
        fn_tool(
            "click",
            "Left-click at normalized (0..999) coordinates.",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "double_click",
            "Double-click at (0..999) coordinates.",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "triple_click",
            "Triple-click at (0..999) coordinates.",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "right_click",
            "Right-click at (0..999) coordinates.",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "middle_click",
            "Middle-click at (0..999) coordinates.",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "mouse_down",
            "Press and hold left mouse button at (0..999).",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "mouse_up",
            "Release left mouse button at (0..999).",
            xy_props.clone(),
            &["x", "y"],
        ),
        fn_tool(
            "move",
            "Move cursor to normalized (0..999) coordinates.",
            xy_props,
            &["x", "y"],
        ),
        fn_tool(
            "drag_and_drop",
            "Drag from (start_x, start_y) to (end_x, end_y) in 0..999 coordinates.",
            json!({
                "start_x": {"type": "integer"},
                "start_y": {"type": "integer"},
                "end_x": {"type": "integer"},
                "end_y": {"type": "integer"},
                "intent": intent_prop.clone(),
            }),
            &["start_x", "start_y", "end_x", "end_y"],
        ),
        fn_tool(
            "scroll",
            "Scroll at (x, y) in the given direction.",
            json!({
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                "magnitude_in_pixels": {"type": "integer"},
                "intent": intent_prop.clone(),
            }),
            &["x", "y", "direction"],
        ),
        fn_tool(
            "type",
            "Type text into the currently focused control.",
            json!({
                "text": {"type": "string"},
                "press_enter": {"type": "boolean"},
                "intent": intent_prop.clone(),
            }),
            &["text"],
        ),
        fn_tool(
            "press_key",
            "Press and release a single key (e.g. 'return', 'tab', 'escape').",
            json!({"key": {"type": "string"}, "intent": intent_prop.clone()}),
            &["key"],
        ),
        fn_tool(
            "key_down",
            "Press and hold a key.",
            json!({"key": {"type": "string"}, "intent": intent_prop.clone()}),
            &["key"],
        ),
        fn_tool(
            "key_up",
            "Release a held key.",
            json!({"key": {"type": "string"}, "intent": intent_prop.clone()}),
            &["key"],
        ),
        fn_tool(
            "hotkey",
            "Press a key chord simultaneously (e.g. ['super', '4'], ['ctrl', 'c']).",
            json!({"keys": {"type": "array", "items": {"type": "string"}}, "intent": intent_prop.clone()}),
            &["keys"],
        ),
        fn_tool(
            "wait",
            "Pause briefly before checking the screen again.",
            json!({"seconds": {"type": "number"}, "intent": intent_prop.clone()}),
            &[],
        ),
        fn_tool(
            "take_screenshot",
            "Capture a fresh screenshot without clicking.",
            json!({"intent": intent_prop}),
            &[],
        ),
        yield_tool,
        annotate_tool,
    ]
}

/// Fallback parser for local `llama.cpp` models returning JSON tool calls as plain text
/// (either fenced ```` ```json {...} ``` ```` or raw `{...}`).
pub fn extract_json_tool_call_fallback(content: &str) -> Option<FunctionCallStep> {
    if content.is_empty() {
        return None;
    }
    let mut candidates: Vec<&str> = JSON_BLOCK_RE
        .captures_iter(content)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str()))
        .collect();
    let stripped = content.trim();
    if stripped.starts_with('{') && stripped.ends_with('}') {
        candidates.push(stripped);
    }
    for raw in candidates {
        let Ok(obj) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(map) = obj.as_object() else {
            continue;
        };
        let Some(name) = map.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(arguments) = map.get("arguments") else {
            continue;
        };
        if arguments.is_object() {
            return Some(FunctionCallStep {
                id: format!("oa-fb-{}", &Uuid::new_v4().simple().to_string()[..8]),
                name: name.to_string(),
                arguments: arguments.clone(),
            });
        }
    }
    None
}

/// Keep only the `keep_latest` most recent `image_url` blocks so local `n_ctx` stays lean.
pub fn prune_old_images(messages: &mut [Value], keep_latest: usize) {
    let mut img_locs: Vec<(usize, usize)> = Vec::new();
    for (mi, msg) in messages.iter().enumerate() {
        if let Some(parts) = msg.get("content").and_then(Value::as_array) {
            for (pi, part) in parts.iter().enumerate() {
                if part.get("type").and_then(Value::as_str) == Some("image_url") {
                    img_locs.push((mi, pi));
                }
            }
        }
    }
    let excess = img_locs.len().saturating_sub(keep_latest);
    for &(mi, pi) in &img_locs[..excess] {
        if let Some(parts) = messages[mi].get_mut("content").and_then(Value::as_array_mut) {
            if let Some(slot) = parts.get_mut(pi) {
                *slot = json!({"type": "text", "text": "[previous screenshot omitted]"});
            }
        }
    }
}

/// Stateful Chat Completions adapter matching `ComputerUseRunner`'s turn interface.
pub struct OpenAIChatInteractionAdapter {
    pub base_url: String,
    pub model: String,
    api_key: String,
    http: Client,
    pub max_images_in_context: usize,
    messages: Vec<Value>,
    used_native_tools: bool,
}

impl OpenAIChatInteractionAdapter {
    pub fn new(
        base_url: &str,
        model: impl Into<String>,
        api_key: impl Into<String>,
        timeout_s: f64,
        max_images_in_context: usize,
    ) -> Result<Self> {
        let norm = normalize_base_url(base_url)?;
        let key = validate_secret_no_control_chars(&api_key.into())?;
        let http = build_no_redirect_client(timeout_s)?;
        Ok(Self {
            base_url: norm,
            model: model.into(),
            api_key: key,
            http,
            max_images_in_context,
            messages: Vec::new(),
            used_native_tools: false,
        })
    }

    pub fn messages(&self) -> &[Value] {
        &self.messages
    }

    fn append_input_payload(&mut self, input_payload: &Value) {
        let Some(items) = input_payload.as_array() else {
            self.messages.push(json!({
                "role": "user",
                "content": input_payload.as_str().map(ToString::to_string).unwrap_or_else(|| input_payload.to_string()),
            }));
            return;
        };

        let all_fn_results = !items.is_empty()
            && items
                .iter()
                .all(|item| item.get("type").and_then(Value::as_str) == Some("function_result"));

        if all_fn_results {
            let mut trailing_images: Vec<Value> = Vec::new();
            for item in items {
                let mut text_parts: Vec<String> = Vec::new();
                if let Some(res_blocks) = item.get("result").and_then(Value::as_array) {
                    for blk in res_blocks {
                        match blk.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text" => {
                                if let Some(t) = blk.get("text").and_then(Value::as_str) {
                                    text_parts.push(t.to_string());
                                }
                            }
                            "image" => {
                                let mime = blk
                                    .get("mime_type")
                                    .and_then(Value::as_str)
                                    .unwrap_or("image/jpeg");
                                let b64 = blk.get("data").and_then(Value::as_str).unwrap_or("");
                                trailing_images.push(json!({
                                    "type": "image_url",
                                    "image_url": {"url": format!("data:{mime};base64,{b64}")},
                                }));
                            }
                            _ => {}
                        }
                    }
                }
                let summary_text = if text_parts.is_empty() {
                    "{}".to_string()
                } else {
                    text_parts.join("\n")
                };
                if self.used_native_tools {
                    let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                    self.messages.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": summary_text,
                    }));
                } else {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    self.messages.push(json!({
                        "role": "user",
                        "content": format!("Tool result ({name}): {summary_text}"),
                    }));
                }
            }
            if !trailing_images.is_empty() {
                let mut content =
                    vec![json!({"type": "text", "text": "Updated screenshot after the action:"})];
                content.extend(trailing_images);
                self.messages.push(json!({
                    "role": "user",
                    "content": content,
                }));
            }
            return;
        }

        // Initial user prompt + screenshot blocks.
        let mut parts: Vec<Value> = Vec::new();
        for item in items {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    let t = item.get("text").and_then(Value::as_str).unwrap_or("");
                    parts.push(json!({"type": "text", "text": t}));
                }
                "image" => {
                    let mime = item
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .unwrap_or("image/jpeg");
                    let b64 = item.get("data").and_then(Value::as_str).unwrap_or("");
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": {"url": format!("data:{mime};base64,{b64}")},
                    }));
                }
                _ => {}
            }
        }
        self.messages.push(json!({
            "role": "user",
            "content": parts,
        }));
    }

    pub async fn create_turn(
        &mut self,
        system_instruction: Option<&str>,
        input_payload: &Value,
        guide_only: bool,
    ) -> Result<InteractionResponse> {
        if self.messages.is_empty() {
            if let Some(sys) = system_instruction {
                self.messages.push(json!({
                    "role": "system",
                    "content": sys,
                }));
            }
        }
        self.append_input_payload(input_payload);
        prune_old_images(&mut self.messages, self.max_images_in_context);

        let body = json!({
            "model": self.model,
            "messages": self.messages,
            "tools": build_openai_desktop_tools(guide_only),
            "tool_choice": "auto",
            "temperature": 0.1,
        });

        let url = format!("{}/chat/completions", self.base_url);
        let headers = auth_headers(&self.api_key)?;
        let resp = self.http.post(&url).headers(headers).json(&body).send().await?;
        let status = resp.status().as_u16();
        let text = resp.text().await?;
        if status >= 400 {
            let snippet: String = text.chars().take(300).collect();
            anyhow::bail!("OpenAI-compatible endpoint error ({status} at {url}): {snippet}");
        }

        let data: Value = serde_json::from_str(&text)?;
        let choices = data
            .get("choices")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("Empty choices returned by {url}"))?;
        let first = choices
            .first()
            .ok_or_else(|| anyhow::anyhow!("Empty choices returned by {url}"))?;
        let msg = first.get("message").unwrap_or(&Value::Null);
        let content_text = msg.get("content").and_then(Value::as_str).unwrap_or("");
        let tool_calls = msg.get("tool_calls").and_then(Value::as_array);

        let mut steps: Vec<ParsedStep> = Vec::new();
        if let Some(tcs) = tool_calls.filter(|a| !a.is_empty()) {
            self.used_native_tools = true;
            self.messages.push(json!({
                "role": "assistant",
                "content": msg.get("content").cloned().unwrap_or(Value::Null),
                "tool_calls": tcs,
            }));
            for tc in tcs {
                let fn_obj = tc.get("function").unwrap_or(&Value::Null);
                let parsed_args = match fn_obj.get("arguments") {
                    Some(Value::String(raw)) => {
                        if raw.trim().is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({}))
                        }
                    }
                    Some(Value::Object(m)) => Value::Object(m.clone()),
                    _ => json!({}),
                };
                let id = tc
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        format!("oa-{}", &Uuid::new_v4().simple().to_string()[..8])
                    });
                let name = fn_obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                steps.push(ParsedStep::FunctionCall(FunctionCallStep {
                    id,
                    name,
                    arguments: parsed_args,
                }));
            }
        } else {
            self.used_native_tools = false;
            let fallback = extract_json_tool_call_fallback(content_text);
            self.messages.push(json!({
                "role": "assistant",
                "content": content_text,
            }));
            if let Some(fc) = fallback {
                steps.push(ParsedStep::FunctionCall(fc));
            } else if !content_text.trim().is_empty() {
                steps.push(ParsedStep::ModelOutputText(content_text.trim().to_string()));
            }
        }

        let id = data
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("oa-{}", &Uuid::new_v4().simple().to_string()[..8]));

        Ok(InteractionResponse { id, steps })
    }
}
