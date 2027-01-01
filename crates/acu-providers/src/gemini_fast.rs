//! Low-latency Gemini `generateContent` adapter (`POST {base_url}/v1beta/models/{model}:generateContent`).
//!
//! Uses explicit desktop function declarations with an optional `"done": boolean` flag so
//! single-step grounded actions complete in 1 HTTP turn (~900 ms on `gemini-3.5-flash-lite`
//! with `MINIMAL` thinking and `MEDIA_RESOLUTION_MEDIUM`) instead of requiring a mandatory
//! second screenshot + verification round-trip.

use std::time::Duration;

use anyhow::Result;
use reqwest::Client;
use serde_json::{json, Value};

use acu_proto::url_guard::validate_secret_no_control_chars;

use crate::gemini_interactions::{
    is_prompt_injection_message, is_retryable_status_or_message, shared_gemini_http_client,
    FunctionCallStep, InteractionResponse, InteractionsError, ParsedStep,
    DEFAULT_INTERACTIONS_BASE_URL,
};

fn build_decl(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut decl = json!({
        "name": name,
        "description": description,
        "parameters": {
            "type": "OBJECT",
            "properties": properties,
        }
    });
    if !required.is_empty() {
        decl["parameters"]["required"] = json!(required);
    }
    decl
}

fn done_prop() -> Value {
    json!({
        "type": "BOOLEAN",
        "description": "Set true ONLY when this action completely finishes the user's request with no further steps required (e.g. a single click, scroll, key press, or typing). Set false when subsequent UI steps or verification are needed."
    })
}

fn annotate_screen_decl() -> Value {
    build_decl(
        "annotate_screen",
        "Draw visual highlights, arrows, callout labels, pulse rings, or numbered step badges on the user's screen (normalized 0..999 coordinates) without moving the mouse.",
        json!({
            "annotations": {
                "type": "ARRAY",
                "items": {
                    "type": "OBJECT",
                    "properties": {
                        "id": { "type": "STRING" },
                        "kind": {
                            "type": "STRING",
                            "enum": ["highlight_box", "arrow", "callout", "pulse_ring", "step_badge"]
                        },
                        "x": { "type": "INTEGER" },
                        "y": { "type": "INTEGER" },
                        "width": { "type": "INTEGER" },
                        "height": { "type": "INTEGER" },
                        "to_x": { "type": "INTEGER" },
                        "to_y": { "type": "INTEGER" },
                        "label": { "type": "STRING" },
                        "color_role": { "type": "STRING" },
                        "ttl_ms": { "type": "INTEGER" }
                    },
                    "required": ["kind", "x", "y"]
                }
            },
            "clear_existing": { "type": "BOOLEAN" },
            "ttl_ms": { "type": "INTEGER" },
            "summary": { "type": "STRING", "description": "Concise 1-sentence guidance summary for the user." },
            "done": { "type": "BOOLEAN", "description": "Set true if this completes the user's question/goal with no further steps on subsequent screens; false if more steps follow." }
        }),
        &["annotations"],
    )
}

/// Build Gemini `generateContent` `tools` declarations for desktop actuation or Guidance Mode.
pub fn build_gemini_fast_tools(guide_only: bool) -> Vec<Value> {
    if guide_only {
        return vec![json!({
            "functionDeclarations": [annotate_screen_decl()]
        })];
    }

    let intent_prop = json!({ "type": "STRING", "description": "Short human-readable intent." });
    let x_prop = json!({ "type": "INTEGER", "description": "Normalized X coordinate (0..999)." });
    let y_prop = json!({ "type": "INTEGER", "description": "Normalized Y coordinate (0..999)." });

    let decls = vec![
        build_decl(
            "click",
            "Left-click at normalized 0..999 screen coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "double_click",
            "Double-click left mouse button at normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "triple_click",
            "Triple-click left mouse button at normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "middle_click",
            "Middle-click at normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "right_click",
            "Right-click at normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "mouse_down",
            "Press and hold left mouse button at normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "mouse_up",
            "Release left mouse button at normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "move",
            "Move pointer to normalized 0..999 coordinates.",
            json!({ "x": x_prop, "y": y_prop, "intent": intent_prop, "done": done_prop() }),
            &["x", "y"],
        ),
        build_decl(
            "type",
            "Type text into the focused input field.",
            json!({
                "text": { "type": "STRING" },
                "press_enter": { "type": "BOOLEAN" },
                "clear_before_typing": { "type": "BOOLEAN" },
                "intent": intent_prop,
                "done": done_prop()
            }),
            &["text"],
        ),
        build_decl(
            "drag_and_drop",
            "Drag from start coordinates to end coordinates (normalized 0..999).",
            json!({
                "start_x": x_prop,
                "start_y": y_prop,
                "end_x": x_prop,
                "end_y": y_prop,
                "intent": intent_prop,
                "done": done_prop()
            }),
            &["start_x", "start_y", "end_x", "end_y"],
        ),
        build_decl(
            "scroll",
            "Scroll at normalized 0..999 coordinates.",
            json!({
                "x": x_prop,
                "y": y_prop,
                "direction": { "type": "STRING", "enum": ["down", "up", "left", "right"] },
                "magnitude_in_pixels": { "type": "INTEGER" },
                "intent": intent_prop,
                "done": done_prop()
            }),
            &["x", "y", "direction"],
        ),
        build_decl(
            "press_key",
            "Press a single keyboard key (e.g. 'escape', 'enter', 'tab', 'space').",
            json!({ "key": { "type": "STRING" }, "intent": intent_prop, "done": done_prop() }),
            &["key"],
        ),
        build_decl(
            "key_down",
            "Press and hold a keyboard key.",
            json!({ "key": { "type": "STRING" }, "intent": intent_prop, "done": done_prop() }),
            &["key"],
        ),
        build_decl(
            "key_up",
            "Release a held keyboard key.",
            json!({ "key": { "type": "STRING" }, "intent": intent_prop, "done": done_prop() }),
            &["key"],
        ),
        build_decl(
            "hotkey",
            "Press a keyboard shortcut combination simultaneously (e.g. ['super', '4'] or ['ctrl', 'c']).",
            json!({
                "keys": { "type": "ARRAY", "items": { "type": "STRING" } },
                "intent": intent_prop,
                "done": done_prop()
            }),
            &["keys"],
        ),
        build_decl(
            "wait",
            "Pause briefly before checking screen state again.",
            json!({ "seconds": { "type": "NUMBER" }, "intent": intent_prop }),
            &["seconds"],
        ),
        build_decl(
            "take_screenshot",
            "Capture a fresh screenshot without actuating input.",
            json!({ "intent": intent_prop }),
            &[],
        ),
        build_decl(
            "yield_to_user",
            "Pause automation and yield control to the human user for CAPTCHAs, 2FA, login credentials, OS elevation prompts, or insurmountable obstacles.",
            json!({
                "reason": { "type": "STRING" },
                "category": {
                    "type": "STRING",
                    "enum": ["captcha", "auth_2fa", "credential", "destructive_approval", "ambiguous", "blocked"]
                }
            }),
            &["reason", "category"],
        ),
        annotate_screen_decl(),
        build_decl(
            "task_complete",
            "Call when the user's goal is already fully satisfied and no further desktop actions are needed.",
            json!({ "summary": { "type": "STRING" } }),
            &["summary"],
        ),
    ];

    vec![json!({ "functionDeclarations": decls })]
}

/// Return Gemini `generateContent` `thinkingConfig` for the lowest-latency supported level.
pub fn thinking_config_for_model(model: &str) -> Option<Value> {
    let low = model.trim().to_ascii_lowercase();
    if low.contains("3.5-flash-lite") {
        return Some(json!({ "thinkingLevel": "MINIMAL" }));
    }
    if low.contains("gemini-4-hydrogen")
        || low.contains("gemini-4-neon")
        || low.contains("gemini-3.8-flash")
    {
        return Some(json!({ "thinkingLevel": "LOW" }));
    }
    if low.contains("gemini-4-carbon") {
        return Some(json!({ "thinkingLevel": "MEDIUM" }));
    }
    None
}

/// Keep only the latest `keep_latest` inline screenshot parts across `contents` history.
pub fn prune_gemini_old_images(contents: &mut [Value], keep_latest: usize) {
    let mut positions: Vec<(usize, usize)> = Vec::new();
    for (ci, content) in contents.iter().enumerate() {
        if let Some(parts) = content.get("parts").and_then(Value::as_array) {
            for (pi, part) in parts.iter().enumerate() {
                if part.get("inlineData").is_some() {
                    positions.push((ci, pi));
                }
            }
        }
    }
    if positions.len() <= keep_latest {
        return;
    }
    let to_prune = positions.len() - keep_latest;
    for &(ci, pi) in &positions[..to_prune] {
        if let Some(parts) = contents[ci].get_mut("parts").and_then(Value::as_array_mut) {
            parts[pi] = json!({ "text": "[previous screenshot omitted]" });
        }
    }
}

/// Stateful multi-turn adapter for Gemini `generateContent` with verbatim `thoughtSignature`
/// preservation and rolling screenshot pruning.
#[derive(Clone)]
pub struct GeminiFastGenerateAdapter {
    http: Client,
    api_key: String,
    base_url: String,
    timeout: Duration,
    max_kept_images: usize,
    contents: Vec<Value>,
    call_seq: u64,
    turn_seq: u64,
    last_model: Option<String>,
}

impl GeminiFastGenerateAdapter {
    pub fn new(
        api_key: impl Into<String>,
        base_url: Option<&str>,
        timeout_s: f64,
        max_kept_images: usize,
    ) -> Result<Self> {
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
            max_kept_images: max_kept_images.max(1),
            contents: Vec::new(),
            call_seq: 0,
            turn_seq: 0,
            last_model: None,
        })
    }

    pub fn contents(&self) -> &[Value] {
        &self.contents
    }

    fn append_input_as_user_content(&mut self, input_payload: &Value) {
        let Some(items) = input_payload.as_array() else {
            if let Some(txt) = input_payload.as_str() {
                self.contents.push(json!({
                    "role": "user",
                    "parts": [{ "text": txt }]
                }));
            }
            return;
        };

        let mut parts: Vec<Value> = Vec::new();
        for item in items {
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            match item_type {
                "text" => {
                    if let Some(txt) = item.get("text").and_then(Value::as_str) {
                        parts.push(json!({ "text": txt }));
                    }
                }
                "image" => {
                    let mime = item
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .unwrap_or("image/jpeg");
                    if let Some(data) = item.get("data").and_then(Value::as_str) {
                        parts.push(json!({
                            "inlineData": {
                                "mimeType": mime,
                                "data": data,
                            }
                        }));
                    }
                }
                "function_result" => {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                    let mut text_parts: Vec<String> = Vec::new();
                    let mut trailing_images: Vec<Value> = Vec::new();
                    if let Some(blocks) = item.get("result").and_then(Value::as_array) {
                        for b in blocks {
                            match b.get("type").and_then(Value::as_str).unwrap_or("") {
                                "text" => {
                                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                                        text_parts.push(t.to_string());
                                    }
                                }
                                "image" => {
                                    let mime = b
                                        .get("mime_type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("image/jpeg");
                                    if let Some(d) = b.get("data").and_then(Value::as_str) {
                                        trailing_images.push(json!({
                                            "inlineData": {
                                                "mimeType": mime,
                                                "data": d,
                                            }
                                        }));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    let joined = text_parts.join("\n");
                    let result_val = serde_json::from_str::<Value>(&joined)
                        .unwrap_or_else(|_| json!({ "output": joined }));
                    let mut fn_resp = json!({
                        "name": name,
                        "response": { "result": result_val }
                    });
                    if !call_id.is_empty() {
                        fn_resp["id"] = Value::String(call_id.to_string());
                    }
                    parts.push(json!({ "functionResponse": fn_resp }));
                    parts.extend(trailing_images);
                }
                _ => {}
            }
        }

        if !parts.is_empty() {
            self.contents.push(json!({
                "role": "user",
                "parts": parts,
            }));
        }
    }

    pub async fn create_turn(
        &mut self,
        model: &str,
        system_instruction: Option<&str>,
        input_payload: &Value,
        guide_only: bool,
    ) -> std::result::Result<InteractionResponse, InteractionsError> {
        let model_changed = self
            .last_model
            .as_deref()
            .map(|prev| prev != model)
            .unwrap_or(false);
        if model_changed {
            // Reset contents if falling back to a different model before turn 1 completes.
            self.contents.clear();
        }
        self.last_model = Some(model.to_string());

        let snapshot_len = self.contents.len();
        self.append_input_as_user_content(input_payload);
        prune_gemini_old_images(&mut self.contents, self.max_kept_images);

        let mut gen_cfg = json!({
            "temperature": 0.0,
            "mediaResolution": "MEDIA_RESOLUTION_MEDIUM",
        });
        if let Some(tcfg) = thinking_config_for_model(model) {
            gen_cfg["thinkingConfig"] = tcfg;
        }

        let mut body = json!({
            "contents": self.contents,
            "tools": build_gemini_fast_tools(guide_only),
            "generationConfig": gen_cfg,
        });
        if let Some(sys) = system_instruction {
            if !sys.is_empty() {
                body["systemInstruction"] = json!({
                    "parts": [{ "text": sys }]
                });
            }
        }

        let clean_model = model.trim().trim_start_matches("models/");
        let url = format!("{}/v1beta/models/{clean_model}:generateContent", self.base_url);

        let resp = match self
            .http
            .post(&url)
            .timeout(self.timeout)
            .header("x-goog-api-key", &self.api_key)
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                self.contents.truncate(snapshot_len);
                let msg = err.to_string();
                return Err(if err.is_timeout() || is_retryable_status_or_message(None, &msg) {
                    InteractionsError::Retryable {
                        status: None,
                        message: msg,
                    }
                } else {
                    InteractionsError::Transport(msg)
                });
            }
        };

        let status = resp.status().as_u16();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(err) => {
                self.contents.truncate(snapshot_len);
                return Err(InteractionsError::Transport(err.to_string()));
            }
        };

        if status >= 400 {
            self.contents.truncate(snapshot_len);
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

        let json_body: Value = serde_json::from_str(&text).map_err(|e| {
            self.contents.truncate(snapshot_len);
            InteractionsError::Transport(format!("Invalid JSON response: {e}"))
        })?;

        self.turn_seq += 1;
        let turn_id = format!("gc-{}", self.turn_seq);
        let mut steps = Vec::new();

        if let Some(content) = json_body
            .pointer("/candidates/0/content")
            .cloned()
        {
            // Preserve the exact raw model content (including `thought` parts and `thoughtSignature`).
            self.contents.push(content.clone());

            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                for part in parts {
                    if let Some(fc) = part.get("functionCall").and_then(Value::as_object) {
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| {
                                self.call_seq += 1;
                                format!("call-{}", self.call_seq)
                            });

                        if name == "task_complete" {
                            let summary = args
                                .get("summary")
                                .and_then(Value::as_str)
                                .unwrap_or("Task completed.")
                                .to_string();
                            steps.push(ParsedStep::ModelOutputText(summary));
                        } else {
                            steps.push(ParsedStep::FunctionCall(FunctionCallStep {
                                id,
                                name,
                                arguments: args,
                            }));
                        }
                        continue;
                    }

                    // Skip internal thinking text parts so reasoning never leaks as output.
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(txt) = part.get("text").and_then(Value::as_str) {
                        if !txt.trim().is_empty() {
                            steps.push(ParsedStep::ModelOutputText(txt.to_string()));
                        }
                    }
                }
            }
        }

        Ok(InteractionResponse { id: turn_id, steps })
    }
}
