use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use acu_proto::audit::AuditLogger;
use acu_proto::testing::{make_test_png, FakeDesktopBackend, MemoryAudioBackend};
use acu_proto::traits::BackendHooks;
use acu_proto::{
    ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo, LiveStateSnapshot, OverrideHook,
    PlatformBackend, SettingsManager,
};
use acu_providers::{
    build_gemini_fast_tools, build_openai_desktop_tools, extract_json_tool_call_fallback,
    match_fast_intent, ping_gemini_interactions_with_base_url, probe_live_ws_with_url,
    probe_openai_endpoint, prune_gemini_old_images, prune_old_images, settle_delay_ms_for_action,
    thinking_config_for_model, AdaptiveFrameEncoder, ComputerUseRunner,
    GeminiFastGenerateAdapter, GeminiInteractionsClient, GeminiLiveSessionManager,
    InteractionsError, LiveCallbacks, OpenAIChatInteractionAdapter, ParsedStep, RunOptions,
};

// ---------------------------------------------------------------------------
// Minimal mock HTTP server helper
// ---------------------------------------------------------------------------

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String, Vec<String>, String) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await.unwrap();
        if n == 0 {
            return (String::new(), String::new(), Vec::new(), String::new());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = header_str.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let headers: Vec<String> = lines.filter(|l| !l.is_empty()).map(ToString::to_string).collect();
    let content_length = headers
        .iter()
        .find_map(|h| {
            let (k, v) = h.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp).await.unwrap();
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);
    (
        method,
        path,
        headers,
        String::from_utf8_lossy(&body).to_string(),
    )
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) {
    let mut resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str("\r\n");
    resp.push_str(body);
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn spawn_http_mock<F>(handler: F) -> String
where
    F: Fn(String, String, Vec<String>, String) -> (u16, String, Vec<(String, String)>, String)
        + Send
        + Sync
        + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let h = handler.clone();
            tokio::spawn(async move {
                let (method, path, headers, body) = read_http_request(&mut stream).await;
                if method.is_empty() {
                    return;
                }
                let (status, reason, extra, resp_body) = h(method, path, headers, body);
                let extra_refs: Vec<(&str, &str)> = extra
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                write_http_response(&mut stream, status, &reason, &extra_refs, &resp_body).await;
            });
        }
    });
    format!("http://{addr}")
}

fn header_value(headers: &[String], name: &str) -> Option<String> {
    headers.iter().find_map(|h| {
        let (k, v) = h.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

fn make_pcm_chunk(amplitude: i16, samples: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples * 2);
    for _ in 0..samples {
        out.extend_from_slice(&amplitude.to_le_bytes());
    }
    out
}

/// Wrapper around `FakeDesktopBackend` that tracks screenshot capture counts and virtual display lifecycle.
#[derive(Clone)]
struct CountingBackend {
    inner: FakeDesktopBackend,
    captures: Arc<AtomicUsize>,
    virtual_created: Arc<AtomicUsize>,
    virtual_removed: Arc<AtomicUsize>,
}

impl CountingBackend {
    fn new(inner: FakeDesktopBackend) -> Self {
        Self {
            inner,
            captures: Arc::new(AtomicUsize::new(0)),
            virtual_created: Arc::new(AtomicUsize::new(0)),
            virtual_removed: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl PlatformBackend for CountingBackend {
    fn platform_name(&self) -> &'static str {
        self.inner.platform_name()
    }
    async fn list_displays(&self) -> anyhow::Result<Vec<DisplayInfo>> {
        self.inner.list_displays().await
    }
    async fn get_cursor_pos(&self) -> anyhow::Result<(f64, f64)> {
        self.inner.get_cursor_pos().await
    }
    async fn get_active_window(&self) -> anyhow::Result<ActiveWindowInfo> {
        self.inner.get_active_window().await
    }
    async fn capture_frame(
        &self,
        display_id: &str,
        max_long_edge: u32,
        output_format: &str,
        jpeg_quality: u8,
        clean: bool,
    ) -> anyhow::Result<CapturedFrame> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        if display_id == "ACU-Virtual" {
            let mut frame = self
                .inner
                .capture_frame("focused", max_long_edge, output_format, jpeg_quality, clean)
                .await?;
            frame.display = DisplayInfo {
                id: "ACU-Virtual".to_string(),
                name: "ACU-Virtual".to_string(),
                x: 2000,
                y: 0,
                logical_width: 1920,
                logical_height: 1080,
                physical_width: 1920,
                physical_height: 1080,
                scale: 1.0,
                is_focused: false,
                is_virtual: true,
            };
            return Ok(frame);
        }
        self.inner
            .capture_frame(display_id, max_long_edge, output_format, jpeg_quality, clean)
            .await
    }
    async fn actuate(
        &self,
        action: &str,
        args: &Value,
        display: &DisplayInfo,
    ) -> anyhow::Result<ActionReceipt> {
        self.inner.actuate(action, args, display).await
    }
    async fn release_all_inputs(&self) -> anyhow::Result<()> {
        self.inner.release_all_inputs().await
    }
    fn set_monitoring_active(&self, active: bool, virtual_display: bool) {
        self.inner.set_monitoring_active(active, virtual_display);
    }
    fn notify_escape_pressed(&self) -> bool {
        self.inner.notify_escape_pressed()
    }
    fn set_hooks(&self, hooks: BackendHooks) {
        self.inner.set_hooks(hooks);
    }
    async fn start_interrupt_watchdog(&self, on_override: OverrideHook) -> anyhow::Result<()> {
        self.inner.start_interrupt_watchdog(on_override).await
    }
    async fn stop_interrupt_watchdog(&self) -> anyhow::Result<()> {
        self.inner.stop_interrupt_watchdog().await
    }
    async fn create_virtual_display(&self, name: &str, mode: &str) -> anyhow::Result<DisplayInfo> {
        self.virtual_created.fetch_add(1, Ordering::SeqCst);
        self.inner.create_virtual_display(name, mode).await
    }
    async fn remove_virtual_display(&self, name: &str) -> anyhow::Result<()> {
        self.virtual_removed.fetch_add(1, Ordering::SeqCst);
        self.inner.remove_virtual_display(name).await
    }
}

// ---------------------------------------------------------------------------
// 1. Gemini Interactions tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gemini_interactions_wire_format_and_outputs_fallback() {
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>, Value)>::new()));
    let seen_c = seen.clone();
    let base = spawn_http_mock(move |method, path, headers, body| {
        assert_eq!(method, "POST");
        assert_eq!(path, "/v1/interactions");
        let key = header_value(&headers, "x-goog-api-key");
        let req_json: Value = serde_json::from_str(&body).unwrap();
        let mut s = seen_c.lock().unwrap();
        let turn = s.len();
        s.push((path, key, req_json));
        if turn == 0 {
            // Return primary `steps`.
            (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "id": "int-1",
                    "steps": [{
                        "type": "function_call",
                        "id": "fc-1",
                        "name": "click",
                        "arguments": { "x": 120, "y": 340 }
                    }]
                })
                .to_string(),
            )
        } else {
            // Return `outputs` fallback with direct `text` and `model_output`.
            (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "id": "int-2",
                    "outputs": [
                        { "type": "model_output", "content": [{ "type": "text", "text": "Clicked" }] },
                        { "type": "text", "text": "successfully." }
                    ]
                })
                .to_string(),
            )
        }
    })
    .await;

    let client = GeminiInteractionsClient::new("test-key-123", Some(&base), 10.0).unwrap();

    // Initial user turn -> must wrap in [{"type": "user_input", "content": [...]}]
    let r1 = client
        .create_interaction(
            "gemini-4-hydrogen",
            &[json!({"type": "computer_use", "environment": "desktop"})],
            json!([
                {"type": "text", "text": "Open menu"},
                {"type": "image", "mime_type": "image/jpeg", "data": "AAAA"}
            ]),
            Some("system policy"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(r1.id, "int-1");
    assert_eq!(r1.function_calls().len(), 1);
    assert_eq!(r1.function_calls()[0].name, "click");

    // Follow-up tool turn -> must send [{"type": "function_result", ...}] directly
    let r2 = client
        .create_interaction(
            "gemini-4-carbon",
            &[],
            json!([{
                "type": "function_result",
                "call_id": "fc-1",
                "name": "click",
                "result": [
                    {"type": "text", "text": "{\"executed\":true}"},
                    {"type": "image", "mime_type": "image/jpeg", "data": "BBBB"}
                ]
            }]),
            None,
            Some("int-1"),
        )
        .await
        .unwrap();
    assert_eq!(r2.id, "int-2");
    assert_eq!(r2.model_output_text(), "Clicked successfully.");
    assert!(matches!(r2.steps[0], ParsedStep::ModelOutputText(_)));

    let recorded = seen.lock().unwrap();
    assert_eq!(recorded[0].1.as_deref(), Some("test-key-123"));
    assert_eq!(recorded[0].2["generation_config"]["thinking_level"], "low");
    assert_eq!(recorded[0].2["input"][0]["type"], "user_input");
    assert_eq!(recorded[0].2["input"][0]["content"][0]["type"], "text");
    assert_eq!(recorded[0].2["input"][0]["content"][1]["type"], "image");
    assert_eq!(recorded[0].2["input"][0]["content"][1]["mime_type"], "image/jpeg");

    assert_eq!(recorded[1].2["generation_config"]["thinking_level"], "medium");
    assert_eq!(recorded[1].2["previous_interaction_id"], "int-1");
    assert_eq!(recorded[1].2["input"][0]["type"], "function_result");
    assert_eq!(recorded[1].2["input"][0]["call_id"], "fc-1");
}

#[tokio::test]
async fn gemini_interactions_error_classification_and_ping() {
    let base = spawn_http_mock(move |_m, _p, _h, body| {
        let req: Value = serde_json::from_str(&body).unwrap();
        let model = req["model"].as_str().unwrap_or("");
        match model {
            "inject-model" => (
                400,
                "Bad Request".to_string(),
                vec![],
                "Error: Prompt Injection Detected on screen".to_string(),
            ),
            "quota-model" => (
                429,
                "Too Many Requests".to_string(),
                vec![],
                "RESOURCE_EXHAUSTED: high demand".to_string(),
            ),
            "badgw-model" => (502, "Bad Gateway".to_string(), vec![], "upstream".to_string()),
            _ => (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "id": "ping-99",
                    "outputs": [{"type": "text", "text": "OK"}]
                })
                .to_string(),
            ),
        }
    })
    .await;

    let client = GeminiInteractionsClient::new("k", Some(&base), 10.0).unwrap();

    let err_inj = client
        .create_interaction("inject-model", &[], json!([{"type":"text","text":"hi"}]), None, None)
        .await
        .unwrap_err();
    assert!(matches!(err_inj, InteractionsError::PromptInjection { status: 400, .. }));
    assert!(err_inj.is_prompt_injection());

    let err_429 = client
        .create_interaction("quota-model", &[], json!([{"type":"text","text":"hi"}]), None, None)
        .await
        .unwrap_err();
    assert!(err_429.is_retryable());

    let err_502 = client
        .create_interaction("badgw-model", &[], json!([{"type":"text","text":"hi"}]), None, None)
        .await
        .unwrap_err();
    assert!(err_502.is_retryable());

    let ping = ping_gemini_interactions_with_base_url("k", "gemini-4-hydrogen", &base)
        .await
        .unwrap();
    assert_eq!(ping["model"], "gemini-4-hydrogen");
    assert_eq!(ping["interaction_id"], "ping-99");
    assert!(ping["latency_ms"].as_f64().is_some());
}

// ---------------------------------------------------------------------------
// 2. OpenAI-compatible / llama.cpp tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openai_probe_formats_redirect_policy_and_security_guards() {
    // Metadata host blocked
    let bad = probe_openai_endpoint("http://169.254.169.254/latest/meta-data", "", 2.0).await;
    assert_eq!(bad["ok"], false);

    // Control char in API key blocked
    let bad_key = probe_openai_endpoint("http://127.0.0.1:8080/v1", "sk-abc\r\nEvil: 1", 2.0).await;
    assert_eq!(bad_key["ok"], false);

    // OpenAI `data[].id` format
    let oa_base = spawn_http_mock(|_m, path, headers, _b| {
        assert_eq!(path, "/v1/models");
        assert_eq!(
            header_value(&headers, "authorization").as_deref(),
            Some("Bearer sk-test")
        );
        (
            200,
            "OK".to_string(),
            vec![],
            json!({"data": [{"id": "gpt-4.1"}, {"id": "gpt-4.1-mini"}]}).to_string(),
        )
    })
    .await;
    let res = probe_openai_endpoint(&format!("{oa_base}/v1"), "sk-test", 5.0).await;
    assert_eq!(res["ok"], true);
    assert_eq!(res["models"], json!(["gpt-4.1", "gpt-4.1-mini"]));

    // Ollama `models[].name` format
    let ollama_base = spawn_http_mock(|_m, _p, _h, _b| {
        (
            200,
            "OK".to_string(),
            vec![],
            json!({"models": [{"name": "qwen2.5-vl:7b"}, {"name": "llava:13b"}]}).to_string(),
        )
    })
    .await;
    let res_ol = probe_openai_endpoint(&format!("{ollama_base}/v1"), "", 5.0).await;
    assert_eq!(res_ol["ok"], true);
    assert_eq!(res_ol["models"], json!(["qwen2.5-vl:7b", "llava:13b"]));

    // Redirect must NOT be followed so bearer token never leaks cross-origin
    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_c = target_hits.clone();
    let target_base = spawn_http_mock(move |_m, _p, _h, _b| {
        target_hits_c.fetch_add(1, Ordering::SeqCst);
        (200, "OK".to_string(), vec![], json!({"data": []}).to_string())
    })
    .await;
    let redir_base = spawn_http_mock(move |_m, _p, _h, _b| {
        (
            302,
            "Found".to_string(),
            vec![("Location".to_string(), format!("{target_base}/models"))],
            "{}".to_string(),
        )
    })
    .await;
    let _ = probe_openai_endpoint(&redir_base, "BearerSecret", 5.0).await;
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn openai_tools_json_fallback_and_image_pruning() {
    assert_eq!(build_openai_desktop_tools(false).len(), 19);
    assert_eq!(build_openai_desktop_tools(true).len(), 1);

    // Fenced JSON fallback
    let fenced = "Thinking...\n```json\n{\"name\": \"click\", \"arguments\": {\"x\": 42, \"y\": 99}}\n```";
    let fc1 = extract_json_tool_call_fallback(fenced).unwrap();
    assert_eq!(fc1.name, "click");
    assert_eq!(fc1.arguments["x"], 42);

    // Raw JSON fallback
    let raw = "{\"name\": \"hotkey\", \"arguments\": {\"keys\": [\"super\", \"4\"]}}";
    let fc2 = extract_json_tool_call_fallback(raw).unwrap();
    assert_eq!(fc2.name, "hotkey");

    // Rolling 2-image context pruning
    let mut msgs = vec![
        json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,1"}}]}),
        json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,2"}}]}),
        json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,3"}}]}),
    ];
    prune_old_images(&mut msgs, 2);
    assert_eq!(msgs[0]["content"][0]["text"], "[previous screenshot omitted]");
    assert_eq!(msgs[1]["content"][0]["type"], "image_url");
    assert_eq!(msgs[2]["content"][0]["type"], "image_url");

    // Adapter round-trip with llama.cpp JSON-in-text fallback
    let base = spawn_http_mock(|_m, path, _h, body| {
        assert_eq!(path, "/v1/chat/completions");
        let req: Value = serde_json::from_str(&body).unwrap();
        let msg_count = req["messages"].as_array().unwrap().len();
        let content = if msg_count <= 2 {
            "```json\n{\"name\": \"click\", \"arguments\": {\"x\": 10, \"y\": 20}}\n```"
        } else {
            "Done."
        };
        (
            200,
            "OK".to_string(),
            vec![],
            json!({
                "id": "oa-1",
                "choices": [{"message": {"role": "assistant", "content": content}}]
            })
            .to_string(),
        )
    })
    .await;

    let mut adapter =
        OpenAIChatInteractionAdapter::new(&format!("{base}/v1"), "local-vl", "", 10.0, 2).unwrap();
    let t1 = adapter
        .create_turn(
            Some("sys"),
            &json!([
                {"type": "text", "text": "Click button"},
                {"type": "image", "mime_type": "image/jpeg", "data": "IMG1"}
            ]),
            false,
        )
        .await
        .unwrap();
    assert_eq!(t1.function_calls()[0].name, "click");
    let call_id = t1.function_calls()[0].id.clone();

    let t2 = adapter
        .create_turn(
            None,
            &json!([{
                "type": "function_result",
                "call_id": call_id,
                "name": "click",
                "result": [
                    {"type": "text", "text": "{\"executed\":true}"},
                    {"type": "image", "mime_type": "image/jpeg", "data": "IMG2"}
                ]
            }]),
            false,
        )
        .await
        .unwrap();
    assert_eq!(t2.model_output_text(), "Done.");
    // Non-native fallback must feed tool result back as role=user text.
    assert!(adapter
        .messages()
        .iter()
        .any(|m| m["role"] == "user"
            && m["content"]
                .as_str()
                .map(|s| s.starts_with("Tool result (click):"))
                .unwrap_or(false)));
}

// ---------------------------------------------------------------------------
// 3. AdaptiveFrameEncoder tests
// ---------------------------------------------------------------------------

#[test]
fn adaptive_frame_encoder_delta_gating_and_blackout() {
    let mut enc = AdaptiveFrameEncoder::new();
    let dark = make_test_png(320, 180, [20, 20, 20]);
    let bright = make_test_png(320, 180, [220, 220, 220]);

    // First frame always emitted
    let (f0, d0) = enc.encode_frame(&dark, true, Some(1.0)).unwrap();
    assert!(f0.is_some());
    assert_eq!(d0, 255.0);

    // Identical frame within heartbeat is skipped
    let (f1, d1) = enc.encode_frame(&dark, true, Some(1.5)).unwrap();
    assert!(f1.is_none());
    assert!(d1 < 4.0);

    // Identical frame at >= 2.0s idle heartbeat is emitted
    let (f2, _) = enc.encode_frame(&dark, false, Some(3.1)).unwrap();
    assert!(f2.is_some());

    // Changed frame inside active interval (0.33s) is skipped
    let (f3, d3) = enc.encode_frame(&bright, true, Some(3.2)).unwrap();
    assert!(f3.is_none());
    assert!(d3 >= 4.0);

    // Changed frame after active interval is emitted
    let (f4, _) = enc.encode_frame(&bright, true, Some(3.5)).unwrap();
    assert!(f4.is_some());

    // Privacy blackout is cached solid-black JPEG and resets baseline
    let b1 = enc.build_privacy_blackout_jpeg("1Password");
    let b2 = enc.build_privacy_blackout_jpeg("1Password");
    assert_eq!(b1, b2);
    let img = image::load_from_memory(&b1).unwrap().to_rgb8();
    assert_eq!(img.width(), 640);
    assert_eq!(img.height(), 360);
    let p = img.get_pixel(320, 180);
    assert!(p[0] < 5 && p[1] < 5 && p[2] < 5);

    // After blackout reset, even the same frame emits immediately
    let (f5, _) = enc.encode_frame(&bright, false, Some(3.55)).unwrap();
    assert!(f5.is_some());
}

// ---------------------------------------------------------------------------
// 4. Gemini Live WS tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn live_probe_and_session_binary_frames_tools_cancel_barge_in_hibernate() {
    let seen_setup = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_api_keys = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_outbound = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<Value>();
    let cmd_rx = Arc::new(tokio::sync::Mutex::new(cmd_rx));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/live");

    let seen_setup_c = seen_setup.clone();
    let seen_api_keys_c = seen_api_keys.clone();
    let seen_outbound_c = seen_outbound.clone();
    let cmd_rx_c = cmd_rx.clone();

    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let ss = seen_setup_c.clone();
            let sk = seen_api_keys_c.clone();
            let so = seen_outbound_c.clone();
            let crx = cmd_rx_c.clone();
            tokio::spawn(async move {
                let ws = accept_hdr_async(tcp, |req: &Request, resp: Response| {
                    if let Some(val) = req.headers().get("x-goog-api-key") {
                        sk.lock()
                            .unwrap()
                            .push(val.to_str().unwrap_or("").to_string());
                    }
                    Ok(resp)
                })
                .await
                .unwrap();
                let (mut write, mut read) = ws.split();

                // Read setup frame
                if let Some(Ok(Message::Text(txt))) = read.next().await {
                    let v: Value = serde_json::from_str(txt.as_str()).unwrap();
                    ss.lock().unwrap().push(v);
                }
                // Respond with setupComplete as a BINARY UTF-8 JSON frame!
                let sc_bytes = json!({"setupComplete": {}}).to_string().into_bytes();
                let _ = write.send(Message::Binary(sc_bytes.into())).await;

                // Forward scripted server commands and collect inbound client messages.
                loop {
                    let mut rx_guard = crx.lock().await;
                    tokio::select! {
                        biased;
                        cmd = rx_guard.recv() => {
                            drop(rx_guard);
                            match cmd {
                                Some(val) => {
                                    let is_close = val.get("_close").is_some();
                                    if is_close {
                                        let _ = write.close().await;
                                        break;
                                    }
                                    let b = val.to_string().into_bytes();
                                    if write.send(Message::Binary(b.into())).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                        incoming = read.next() => {
                            drop(rx_guard);
                            match incoming {
                                Some(Ok(Message::Text(txt))) => {
                                    if let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) {
                                        so.lock().unwrap().push(v);
                                    }
                                }
                                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                                _ => {}
                            }
                        }
                    }
                }
            });
        }
    });

    // 4a. Probe Live WS
    let probe = probe_live_ws_with_url(&ws_url, "live-secret", "gemini-4-live")
        .await
        .unwrap();
    assert_eq!(probe["model"], "gemini-4-live");
    assert!(probe["latency_ms"].as_f64().is_some());
    assert_eq!(seen_api_keys.lock().unwrap()[0], "live-secret");
    assert_eq!(
        seen_setup.lock().unwrap()[0]["setup"]["model"],
        "models/gemini-4-live"
    );

    // 4b. Full session manager
    let backend = Arc::new(FakeDesktopBackend::new());
    let audio = Arc::new(MemoryAudioBackend::new());

    let dispatch_gate = Arc::new(tokio::sync::Notify::new());
    let dispatch_gate_c = dispatch_gate.clone();
    let barge_in_count = Arc::new(AtomicUsize::new(0));
    let barge_in_count_c = barge_in_count.clone();
    let states = Arc::new(Mutex::new(Vec::<LiveStateSnapshot>::new()));
    let states_c = states.clone();
    let dispatched = Arc::new(AtomicBool::new(false));
    let dispatched_c = dispatched.clone();

    let callbacks = LiveCallbacks {
        on_dispatch_goal: Some(Arc::new(move |_goal, _mode, _tier| {
            let gate = dispatch_gate_c.clone();
            let flag = dispatched_c.clone();
            Box::pin(async move {
                flag.store(true, Ordering::SeqCst);
                gate.notified().await;
                json!({"status": "completed", "summary": "Opened terminal"})
            })
        })),
        on_annotate: Some(Arc::new(|args| {
            Box::pin(async move {
                let n = args["annotations"].as_array().map(|a| a.len()).unwrap_or(0);
                json!({"status": "ok", "count": n})
            })
        })),
        on_stop_goal: Some(Arc::new(|reason| {
            Box::pin(async move { json!({"status": "stopped", "reason": reason}) })
        })),
        on_quick_action: Some(Arc::new(|kind, args| {
            Box::pin(async move { json!({"status": "ok", "kind": kind, "args": args}) })
        })),
        on_barge_in: Some(Arc::new(move || {
            let c = barge_in_count_c.clone();
            Box::pin(async move {
                c.fetch_add(1, Ordering::SeqCst);
            })
        })),
        on_live_state: Some(Arc::new(move |snap| {
            states_c.lock().unwrap().push(snap);
            Box::pin(async {})
        })),
        is_task_running: None,
    };

    let mgr = GeminiLiveSessionManager::new(
        backend,
        audio.clone(),
        "gemini-4-live",
        callbacks,
    )
    .with_ws_url_and_key(&ws_url, "live-secret")
    .with_idle_hibernate_s(0.25);

    fn assert_send<T: Send>(_: &T) {}
    let start_fut = mgr.start(false, "focused", false);
    assert_send(&start_fut);
    let st = start_fut.await.unwrap();
    assert!(st.live_active);
    assert_eq!(st.connection_state, "listening");

    // Verify full setup payload
    {
        let setups = seen_setup.lock().unwrap();
        let s = &setups[1]["setup"];
        assert_eq!(s["model"], "models/gemini-4-live");
        assert_eq!(s["generationConfig"]["responseModalities"], json!(["AUDIO"]));
        assert_eq!(s["generationConfig"]["thinkingConfig"]["thinking_level"], "MINIMAL");
        assert!(s["tools"].as_array().unwrap().len() == 1);
        assert_eq!(
            s["realtimeInputConfig"]["turn_coverage"],
            "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
        );
        assert_eq!(s["proactivity"]["proactive_video"], true);
    }

    // Echo squelch & barge-in: send model audio so is_playing_output() == true
    let spk_pcm = make_pcm_chunk(1000, 1600);
    cmd_tx
        .send(json!({
            "serverContent": {
                "modelTurn": {
                    "parts": [{
                        "inlineData": {
                            "mimeType": "audio/pcm;rate=24000",
                            "data": BASE64.encode(&spk_pcm)
                        }
                    }]
                }
            }
        }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!audio.output_chunks().is_empty());

    // Push 1 quiet chunk (should be squelched to 3200 zero bytes) + 2 loud chunks (triggers barge-in!)
    audio.push_mic_chunk(make_pcm_chunk(100, 1600)); // RMS ~0.003 -> silence
    audio.push_mic_chunk(make_pcm_chunk(12000, 1600)); // RMS ~0.36 -> streak 1 (silence)
    audio.push_mic_chunk(make_pcm_chunk(12000, 1600)); // RMS ~0.36 -> streak 2 (barge-in!)
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(audio.flush_count() >= 1);
    assert!(barge_in_count.load(Ordering::SeqCst) >= 1);
    {
        let out = seen_outbound.lock().unwrap();
        let zero_b64 = BASE64.encode(vec![0u8; 3200]);
        assert!(out.iter().any(|m| {
            m.pointer("/realtime_input/audio/data").and_then(Value::as_str) == Some(&zero_b64)
        }));
    }

    // Tool call scheduling: stop_desktop_goal (INTERRUPT), annotate_screen (SILENT), quick_hotkey (WHEN_IDLE)
    cmd_tx
        .send(json!({
            "toolCall": {
                "functionCalls": [
                    {"id": "c-stop", "name": "stop_desktop_goal", "args": {"reason": "user"}},
                    {"id": "c-ann", "name": "annotate_screen", "args": {"annotations": [{"kind":"callout","x":1,"y":2}]}},
                    {"id": "c-hk", "name": "quick_hotkey", "args": {"keys": ["super", "4"]}}
                ]
            }
        }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let out = seen_outbound.lock().unwrap();
        let sched_for = |id: &str| {
            out.iter().find_map(|m| {
                let fr = m.pointer("/tool_response/functionResponses/0")?;
                if fr["id"] == id {
                    fr["scheduling"].as_str().map(ToString::to_string)
                } else {
                    None
                }
            })
        };
        assert_eq!(sched_for("c-stop").as_deref(), Some("INTERRUPT"));
        assert_eq!(sched_for("c-ann").as_deref(), Some("SILENT"));
        assert_eq!(sched_for("c-hk").as_deref(), Some("WHEN_IDLE"));
    }

    // Cancellation resilience: start dispatch_desktop_goal, cancel it, then finish it.
    cmd_tx
        .send(json!({
            "toolCall": {
                "functionCalls": [
                    {"id": "c-goal", "name": "dispatch_desktop_goal", "args": {"goal": "open term", "mode": "execute"}}
                ]
            }
        }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(dispatched.load(Ordering::SeqCst));
    cmd_tx
        .send(json!({"toolCallCancellation": {"ids": ["c-goal"]}}))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    dispatch_gate.notify_waiters();
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let out = seen_outbound.lock().unwrap();
        assert!(out.iter().any(|m| {
            m.pointer("/realtime_input/text")
                .and_then(Value::as_str)
                .map(|s| s.contains("[System update — desktop task finished: status=completed"))
                .unwrap_or(false)
        }));
    }

    // Session resumption handle + goAway reconnect
    cmd_tx
        .send(json!({"sessionResumptionUpdate": {"newHandle": "handle-xyz"}}))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(mgr.get_state().has_resumption_handle);
    let connects_before = mgr.session_connect_count();
    cmd_tx.send(json!({"goAway": {"timeLeft": "1s"}})).unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(mgr.session_connect_count() > connects_before);
    {
        let setups = seen_setup.lock().unwrap();
        let last = setups.last().unwrap();
        assert_eq!(last["setup"]["sessionResumption"]["handle"], "handle-xyz");
    }

    // Muted idle hibernation -> standby -> wake on send_text
    mgr.set_muted(true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(mgr.get_state().connection_state, "standby");
    mgr.send_text("wake up").await.unwrap();
    assert_ne!(mgr.get_state().connection_state, "standby");

    let stopped = mgr.stop().await.unwrap();
    assert!(!stopped.live_active);
    assert_eq!(stopped.connection_state, "off");
}

// ---------------------------------------------------------------------------
// 5. ComputerUseRunner tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runner_batch_optimization_fallback_safety_yield_and_guide() {
    assert_eq!(settle_delay_ms_for_action("wait"), 0);
    assert_eq!(settle_delay_ms_for_action("take_screenshot"), 0);
    assert_eq!(settle_delay_ms_for_action("type"), 12);
    assert_eq!(settle_delay_ms_for_action("hotkey"), 12);
    assert_eq!(settle_delay_ms_for_action("click"), 40);

    let tmp = tempfile::tempdir().unwrap();
    let audit = Arc::new(AuditLogger::new(Some(tmp.path().join("audit"))).unwrap());
    let settings = Arc::new(SettingsManager::new(Some(tmp.path().join("settings.json"))));

    // 5a. Multi-action batch + 429 fallback + virtual desktop cleanup
    let call_num = Arc::new(AtomicUsize::new(0));
    let cn = call_num.clone();
    let base = spawn_http_mock(move |_m, _p, _h, body| {
        let req: Value = serde_json::from_str(&body).unwrap();
        let n = cn.fetch_add(1, Ordering::SeqCst);
        match n {
            0 => {
                // First model gets 429 -> fallback to gemini-4-hydrogen
                assert_eq!(req["model"], "gemini-3.5-flash-lite");
                (429, "Too Many Requests".to_string(), vec![], "RESOURCE_EXHAUSTED".to_string())
            }
            1 => {
                // Second model returns a batch of 2 actions
                assert_eq!(req["model"], "gemini-4-hydrogen");
                (
                    200,
                    "OK".to_string(),
                    vec![],
                    json!({
                        "id": "b-1",
                        "steps": [
                            {"type": "function_call", "id": "a1", "name": "move", "arguments": {"x": 100, "y": 100}},
                            {"type": "function_call", "id": "a2", "name": "click", "arguments": {"x": 100, "y": 100}}
                        ]
                    })
                    .to_string(),
                )
            }
            _ => (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "id": "b-2",
                    "steps": [{"type": "model_output", "content": [{"type": "text", "text": "Batch done"}]}]
                })
                .to_string(),
            ),
        }
    })
    .await;

    let fake = FakeDesktopBackend::new();
    let backend = Arc::new(CountingBackend::new(fake.clone()));
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let ev_c = events.clone();

    let runner = ComputerUseRunner::new(
        backend.clone(),
        audit.clone(),
        settings.clone(),
        None,
        Some(Arc::new(move |ev, _payload| {
            ev_c.lock().unwrap().push(ev);
            Box::pin(async {})
        })),
    )
    .with_interactions_base_url(&base)
    .with_api_key("k");

    fn assert_send<T: Send>(_: &T) {}
    let exec_fut = runner.execute(
        "move and click",
        RunOptions {
            virtual_desktop: true,
            ..Default::default()
        },
    );
    assert_send(&exec_fut);
    let res = exec_fut.await;
    assert_eq!(res.status, "completed");
    assert_eq!(res.summary, "Batch done");
    assert_eq!(res.steps_executed, 2);
    assert_eq!(res.active_model.as_deref(), Some("gemini-4-hydrogen"));
    // Multi-action batch optimization: 1 initial + 1 trailing verification capture = 2 (NOT 3!)
    assert_eq!(backend.captures.load(Ordering::SeqCst), 2);
    assert_eq!(backend.virtual_created.load(Ordering::SeqCst), 1);
    assert_eq!(backend.virtual_removed.load(Ordering::SeqCst), 1);
    assert!(events.lock().unwrap().iter().any(|e| e == "fallback"));

    // 5b. Safety confirmation denied on destructive terminal command
    let conf_base = spawn_http_mock(|_m, _p, _h, _b| {
        (
            200,
            "OK".to_string(),
            vec![],
            json!({
                "id": "s-1",
                "steps": [{
                    "type": "function_call",
                    "id": "sc1",
                    "name": "type",
                    "arguments": {"text": "sudo rm -rf /"}
                }]
            })
            .to_string(),
        )
    })
    .await;
    let fake_term = FakeDesktopBackend::new();
    fake_term.set_active_window(ActiveWindowInfo {
        title: "Terminal".to_string(),
        app_class: "foot".to_string(),
        ..Default::default()
    });
    let confirmed = Arc::new(AtomicBool::new(false));
    let confirmed_c = confirmed.clone();
    let runner_conf = ComputerUseRunner::new(
        Arc::new(fake_term.clone()),
        audit.clone(),
        settings.clone(),
        Some(Arc::new(move |_req| {
            confirmed_c.store(true, Ordering::SeqCst);
            Box::pin(async { false })
        })),
        None,
    )
    .with_interactions_base_url(&conf_base)
    .with_api_key("k");
    let r_conf = runner_conf.execute("clean disk", RunOptions::default()).await;
    assert_eq!(r_conf.status, "paused_by_user");
    assert!(confirmed.load(Ordering::SeqCst));
    assert!(fake_term.recorded_actions().is_empty());

    // 5c. yield_to_user tool
    let yield_base = spawn_http_mock(|_m, _p, _h, _b| {
        (
            200,
            "OK".to_string(),
            vec![],
            json!({
                "id": "y-1",
                "steps": [{
                    "type": "function_call",
                    "id": "yc1",
                    "name": "yield_to_user",
                    "arguments": {"category": "captcha", "reason": "CAPTCHA visible"}
                }]
            })
            .to_string(),
        )
    })
    .await;
    let fake_y = FakeDesktopBackend::new();
    let runner_y = ComputerUseRunner::new(
        Arc::new(fake_y.clone()),
        audit.clone(),
        settings.clone(),
        None,
        None,
    )
    .with_interactions_base_url(&yield_base)
    .with_api_key("k");
    let r_y = runner_y.execute("login", RunOptions::default()).await;
    assert_eq!(r_y.status, "yielded");
    assert_eq!(r_y.yield_category.as_deref(), Some("captcha"));
    assert!(fake_y.released_count() >= 1);

    // 5d. Prompt-injection halt
    let inj_base = spawn_http_mock(|_m, _p, _h, _b| {
        (
            400,
            "Bad Request".to_string(),
            vec![],
            "prompt injection detected".to_string(),
        )
    })
    .await;
    let fake_i = FakeDesktopBackend::new();
    let runner_i = ComputerUseRunner::new(
        Arc::new(fake_i.clone()),
        audit.clone(),
        settings.clone(),
        None,
        None,
    )
    .with_interactions_base_url(&inj_base)
    .with_api_key("k");
    let r_i = runner_i.execute("read page", RunOptions::default()).await;
    assert_eq!(r_i.status, "blocked");
    assert!(fake_i.released_count() >= 1);

    // 5e. Guidance mode emits annotations without actuating input
    let g_step = Arc::new(AtomicUsize::new(0));
    let gs = g_step.clone();
    let guide_base = spawn_http_mock(move |_m, _p, _h, _b| {
        if gs.fetch_add(1, Ordering::SeqCst) == 0 {
            (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "id": "g-1",
                    "steps": [{
                        "type": "function_call",
                        "id": "ga1",
                        "name": "annotate_screen",
                        "arguments": {"annotations": [{"kind": "highlight_box", "x": 10, "y": 20, "label": "Here"}]}
                    }]
                })
                .to_string(),
            )
        } else {
            (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "id": "g-2",
                    "steps": [{"type": "model_output", "content": [{"type": "text", "text": "Click the highlighted button."}]}]
                })
                .to_string(),
            )
        }
    })
    .await;
    let fake_g = FakeDesktopBackend::new();
    let ann_seen = Arc::new(AtomicBool::new(false));
    let ann_seen_c = ann_seen.clone();
    let runner_g = ComputerUseRunner::new(
        Arc::new(fake_g.clone()),
        audit,
        settings,
        None,
        Some(Arc::new(move |ev, _p| {
            if ev == "annotations" {
                ann_seen_c.store(true, Ordering::SeqCst);
            }
            Box::pin(async {})
        })),
    )
    .with_interactions_base_url(&guide_base)
    .with_api_key("k");
    let r_g = runner_g
        .execute(
            "where is save?",
            RunOptions {
                mode: "guide".to_string(),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(r_g.status, "completed");
    assert_eq!(r_g.steps_executed, 1);
    assert!(ann_seen.load(Ordering::SeqCst));
    assert!(fake_g.recorded_actions().is_empty());
}

// ---------------------------------------------------------------------------
// 6. Fast-path intent router, GeminiFastGenerateAdapter, & Live quick tools
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fast_intent_matches_unambiguous_actions_and_enforces_safety() {
    // Hyprland / Linux workspace 1..10
    let w4 = match_fast_intent("Switch to virtual desktop 4", "Hyprland").unwrap();
    assert_eq!(w4.action, "hotkey");
    assert_eq!(w4.args["keys"], json!(["super", "4"]));

    let w10 = match_fast_intent("workspace 10", "Hyprland").unwrap();
    assert_eq!(w10.args["keys"], json!(["super", "0"]));

    // Windows MUST NOT map numbered desktops to Win+num (launches taskbar apps)
    assert!(match_fast_intent("switch to virtual desktop 4", "Windows").is_none());
    let w_next = match_fast_intent("next virtual desktop", "Windows").unwrap();
    assert_eq!(w_next.args["keys"], json!(["ctrl", "super", "right"]));

    // macOS clipboard uses cmd
    let mac_copy = match_fast_intent("copy", "macOS").unwrap();
    assert_eq!(mac_copy.args["keys"], json!(["cmd", "c"]));

    // Single key press, scroll, quoted typing
    let esc = match_fast_intent("Press escape", "Hyprland").unwrap();
    assert_eq!(esc.action, "press_key");
    assert_eq!(esc.args["key"], "escape");

    let scr = match_fast_intent("scroll down a little", "Hyprland").unwrap();
    assert_eq!(scr.action, "scroll");
    assert_eq!(scr.args["direction"], "down");
    assert_eq!(scr.args["magnitude_in_pixels"], 220);

    let typ = match_fast_intent("type \"hello world\" and press enter", "Hyprland").unwrap();
    assert_eq!(typ.action, "type");
    assert_eq!(typ.args["text"], "hello world");
    assert_eq!(typ.args["press_enter"], true);

    // Ambiguous / visually grounded / multi-step goals MUST fall through to LLM
    for goal in [
        "Click the Start Voice button",
        "Open Chrome and go to github.com",
        "Switch to workspace 2 and open terminal",
        "type hello without quotes",
    ] {
        assert!(match_fast_intent(goal, "Hyprland").is_none(), "should fall through: {goal}");
    }

    // Runner executes fast-path with 0 screenshots and 0 HTTP calls
    let tmp = tempfile::tempdir().unwrap();
    let audit = Arc::new(AuditLogger::new(Some(tmp.path().join("audit"))).unwrap());
    let settings = Arc::new(SettingsManager::new(Some(tmp.path().join("settings.json"))));
    let fake = FakeDesktopBackend::new();
    let counting = Arc::new(CountingBackend::new(fake.clone()));
    let runner = ComputerUseRunner::new(
        counting.clone(),
        audit.clone(),
        settings.clone(),
        None,
        None,
    );
    let r = runner
        .execute("switch to workspace 3", RunOptions::default())
        .await;
    assert_eq!(r.status, "completed");
    assert_eq!(r.active_model.as_deref(), Some("local-fast-intent"));
    assert_eq!(r.steps_executed, 1);
    assert_eq!(counting.captures.load(Ordering::SeqCst), 0);

    // SafetyGatekeeper STILL yields on sensitive windows for fast-path intents
    let fake_vault = FakeDesktopBackend::new();
    fake_vault.set_active_window(ActiveWindowInfo {
        title: "1Password".to_string(),
        app_class: "1password".to_string(),
        ..Default::default()
    });
    let runner_vault = ComputerUseRunner::new(
        Arc::new(fake_vault.clone()),
        audit.clone(),
        settings.clone(),
        None,
        None,
    );
    let rv = runner_vault
        .execute("type \"secret\"", RunOptions::default())
        .await;
    assert_eq!(rv.status, "yielded");
    assert!(fake_vault.recorded_actions().is_empty());

    // SafetyGatekeeper STILL confirms destructive terminal typing on fast-path intents
    let fake_term = FakeDesktopBackend::new();
    fake_term.set_active_window(ActiveWindowInfo {
        title: "Terminal".to_string(),
        app_class: "foot".to_string(),
        ..Default::default()
    });
    let asked_confirm = Arc::new(AtomicBool::new(false));
    let asked_c = asked_confirm.clone();
    let runner_term = ComputerUseRunner::new(
        Arc::new(fake_term.clone()),
        audit,
        settings,
        Some(Arc::new(move |_| {
            asked_c.store(true, Ordering::SeqCst);
            Box::pin(async { false })
        })),
        None,
    );
    let rt = runner_term
        .execute("type \"sudo rm -rf /\"", RunOptions::default())
        .await;
    assert_eq!(rt.status, "paused_by_user");
    assert!(asked_confirm.load(Ordering::SeqCst));
    assert!(fake_term.recorded_actions().is_empty());
}

#[tokio::test]
async fn gemini_fast_single_turn_done_thought_signature_and_guide() {
    assert_eq!(
        thinking_config_for_model("gemini-3.5-flash-lite"),
        Some(json!({ "thinkingLevel": "MINIMAL" }))
    );
    assert_eq!(
        thinking_config_for_model("gemini-4-hydrogen"),
        Some(json!({ "thinkingLevel": "LOW" }))
    );
    assert!(!build_gemini_fast_tools(false).is_empty());
    assert_eq!(
        build_gemini_fast_tools(true)[0]["functionDeclarations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Image pruning keeps latest 2 inlineData parts
    let mut contents = vec![
        json!({"role":"user","parts":[{"inlineData":{"mimeType":"image/jpeg","data":"1"}}]}),
        json!({"role":"user","parts":[{"inlineData":{"mimeType":"image/jpeg","data":"2"}}]}),
        json!({"role":"user","parts":[{"inlineData":{"mimeType":"image/jpeg","data":"3"}}]}),
    ];
    prune_gemini_old_images(&mut contents, 2);
    assert_eq!(contents[0]["parts"][0]["text"], "[previous screenshot omitted]");
    assert!(contents[1]["parts"][0].get("inlineData").is_some());
    assert!(contents[2]["parts"][0].get("inlineData").is_some());

    // 1. Single-turn done=true: MUST make only 1 HTTP POST and capture only 1 screenshot
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = hits.clone();
    let fast_base = spawn_http_mock(move |_m, path, _h, body| {
        hits_c.fetch_add(1, Ordering::SeqCst);
        assert!(path.contains(":generateContent"));
        let req: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(req["generationConfig"]["mediaResolution"], "MEDIA_RESOLUTION_MEDIUM");
        assert_eq!(req["generationConfig"]["thinkingConfig"]["thinkingLevel"], "MINIMAL");
        (
            200,
            "OK".to_string(),
            vec![],
            json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [
                            {"text": "internal thought", "thought": true},
                            {
                                "functionCall": {
                                    "id": "fc-1",
                                    "name": "click",
                                    "args": {"x": 779, "y": 943, "intent": "Click Start Voice", "done": true}
                                },
                                "thoughtSignature": "sig-abc"
                            }
                        ]
                    }
                }]
            })
            .to_string(),
        )
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let audit = Arc::new(AuditLogger::new(Some(tmp.path().join("audit"))).unwrap());
    let settings = Arc::new(SettingsManager::new(Some(tmp.path().join("settings.json"))));
    let fake = FakeDesktopBackend::new();
    let counting = Arc::new(CountingBackend::new(fake));
    let runner = ComputerUseRunner::new(
        counting.clone(),
        audit.clone(),
        settings.clone(),
        None,
        None,
    )
    .with_fast_generate_base_url(&fast_base)
    .with_api_key("k");

    let res = runner
        .execute("Click Start Voice button", RunOptions::default())
        .await;
    assert_eq!(res.status, "completed");
    assert_eq!(res.steps_executed, 1);
    assert_eq!(res.summary, "Click Start Voice");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(counting.captures.load(Ordering::SeqCst), 1);

    // 2. Multi-turn done=false preserves thoughtSignature verbatim and filters thought text
    let seen_second = Arc::new(Mutex::new(None::<Value>));
    let seen_second_c = seen_second.clone();
    let turn_idx = Arc::new(AtomicUsize::new(0));
    let turn_idx_c = turn_idx.clone();
    let multi_base = spawn_http_mock(move |_m, _p, _h, body| {
        let req: Value = serde_json::from_str(&body).unwrap();
        let n = turn_idx_c.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "candidates": [{
                        "content": {
                            "role": "model",
                            "parts": [
                                {"text": "secret reasoning", "thought": true},
                                {
                                    "functionCall": {"id": "c1", "name": "click", "args": {"x": 100, "y": 200, "done": false}},
                                    "thoughtSignature": "preserve-me-123"
                                }
                            ]
                        }
                    }]
                })
                .to_string(),
            )
        } else {
            *seen_second_c.lock().unwrap() = Some(req);
            (
                200,
                "OK".to_string(),
                vec![],
                json!({
                    "candidates": [{
                        "content": {
                            "role": "model",
                            "parts": [{"text": "All finished."}]
                        }
                    }]
                })
                .to_string(),
            )
        }
    })
    .await;

    let mut adapter = GeminiFastGenerateAdapter::new("k", Some(&multi_base), 10.0, 2).unwrap();
    let r1 = adapter
        .create_turn(
            "gemini-3.5-flash-lite",
            Some("sys"),
            &json!([{"type":"text","text":"go"}]),
            false,
        )
        .await
        .unwrap();
    assert_eq!(r1.model_output_text(), "");
    assert_eq!(r1.function_calls()[0].name, "click");
    let r2 = adapter
        .create_turn(
            "gemini-3.5-flash-lite",
            None,
            &json!([{"type":"function_result","name":"click","call_id":"c1","result":[{"type":"text","text":"{\"ok\":true}"}]}]),
            false,
        )
        .await
        .unwrap();
    assert_eq!(r2.model_output_text(), "All finished.");
    let sent_second = seen_second.lock().unwrap().clone().unwrap();
    assert_eq!(
        sent_second["contents"][1]["parts"][1]["thoughtSignature"],
        "preserve-me-123"
    );

    // 3. Single-turn Guidance Mode skips follow-up call
    let guide_hits = Arc::new(AtomicUsize::new(0));
    let gh_c = guide_hits.clone();
    let guide_base = spawn_http_mock(move |_m, _p, _h, _b| {
        gh_c.fetch_add(1, Ordering::SeqCst);
        (
            200,
            "OK".to_string(),
            vec![],
            json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [{
                            "functionCall": {
                                "id": "ga1",
                                "name": "annotate_screen",
                                "args": {
                                    "annotations": [{"kind":"highlight_box","x":10,"y":20}],
                                    "summary": "Save is highlighted in the top left."
                                }
                            }
                        }]
                    }
                }]
            })
            .to_string(),
        )
    })
    .await;
    let runner_g = ComputerUseRunner::new(
        Arc::new(FakeDesktopBackend::new()),
        audit,
        settings,
        None,
        None,
    )
    .with_fast_generate_base_url(&guide_base)
    .with_api_key("k");
    let rg = runner_g
        .execute(
            "where is save?",
            RunOptions {
                mode: "guide".to_string(),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(rg.status, "completed");
    assert_eq!(rg.summary, "Save is highlighted in the top left.");
    assert_eq!(guide_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn live_quick_tools_dispatch_directly() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/live");
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<Value>();
    let cmd_rx = Arc::new(tokio::sync::Mutex::new(cmd_rx));
    let seen_out = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_out_c = seen_out.clone();

    tokio::spawn(async move {
        if let Ok((tcp, _)) = listener.accept().await {
            let ws = accept_hdr_async(tcp, |_req: &Request, resp: Response| Ok(resp))
                .await
                .unwrap();
            let (mut write, mut read) = ws.split();
            let _ = read.next().await;
            let _ = write
                .send(Message::Text(json!({"setupComplete":{}}).to_string().into()))
                .await;
            loop {
                let mut rx = cmd_rx.lock().await;
                tokio::select! {
                    biased;
                    cmd = rx.recv() => {
                        drop(rx);
                        if let Some(v) = cmd {
                            if write.send(Message::Text(v.to_string().into())).await.is_err() { break; }
                        } else { break; }
                    }
                    inc = read.next() => {
                        drop(rx);
                        match inc {
                            Some(Ok(Message::Text(t))) => {
                                if let Ok(v) = serde_json::from_str::<Value>(t.as_str()) {
                                    seen_out_c.lock().unwrap().push(v);
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }
        }
    });

    let actions = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let actions_c = actions.clone();
    let callbacks = LiveCallbacks {
        on_quick_action: Some(Arc::new(move |kind, args| {
            actions_c.lock().unwrap().push((kind.clone(), args.clone()));
            Box::pin(async move { json!({"executed": true, "kind": kind}) })
        })),
        ..Default::default()
    };
    let mgr = GeminiLiveSessionManager::new(
        Arc::new(FakeDesktopBackend::new()),
        Arc::new(MemoryAudioBackend::new()),
        "gemini-4-live",
        callbacks,
    )
    .with_ws_url_and_key(&ws_url, "k");

    mgr.start(true, "focused", false).await.unwrap();
    cmd_tx
        .send(json!({
            "toolCall": {
                "functionCalls": [
                    {"id": "q1", "name": "quick_click", "args": {"x": 200, "y": 300, "button": "double", "reason": "open file"}},
                    {"id": "q2", "name": "quick_type", "args": {"text": "hello", "press_enter": true}},
                    {"id": "q3", "name": "quick_press_key", "args": {"key": "escape"}},
                    {"id": "q4", "name": "quick_scroll", "args": {"direction": "down", "magnitude_in_pixels": 500}}
                ]
            }
        }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let recorded = actions.lock().unwrap().clone();
    assert!(recorded.iter().any(|(k, a)| k == "double_click" && a["x"] == 200 && a["y"] == 300));
    assert!(recorded.iter().any(|(k, a)| k == "type" && a["text"] == "hello" && a["press_enter"] == true));
    assert!(recorded.iter().any(|(k, a)| k == "press_key" && a["key"] == "escape"));
    assert!(recorded.iter().any(|(k, a)| k == "scroll" && a["direction"] == "down" && a["magnitude_in_pixels"] == 500));

    let out = seen_out.lock().unwrap();
    for id in ["q1", "q2", "q3", "q4"] {
        assert!(out.iter().any(|m| {
            let fr = m.pointer("/tool_response/functionResponses/0");
            fr.and_then(|v| v["id"].as_str()) == Some(id)
                && fr.and_then(|v| v["scheduling"].as_str()) == Some("WHEN_IDLE")
        }), "missing WHEN_IDLE response for {id}");
    }
    let _ = mgr.stop().await;
}


#[tokio::test]
async fn session_recorder_redacts_sensitive_windows_and_compiles_skill() {
    use acu_providers::recorder::{import_playwright_json, load_trace_jsonl, SessionRecorder};
    use acu_providers::skill_compiler::{compile_trace_to_skill, replay_skill, save_compiled_skill};
    use std::collections::HashMap;

    let tmp = tempfile::tempdir().unwrap();
    let rec = SessionRecorder::open_at_dir(tmp.path()).unwrap();

    let safe_win = ActiveWindowInfo {
        title: "Docs".to_string(),
        app_class: "chromium".to_string(),
        ..Default::default()
    };
    let vault_win = ActiveWindowInfo {
        title: "1Password — Vault".to_string(),
        app_class: "1password".to_string(),
        ..Default::default()
    };

    rec.record_step(
        "runner",
        "type",
        &json!({ "text": "https://example.com" }),
        Some(&safe_win),
        false,
        None,
        "Navigate to target site",
    )
    .unwrap();
    rec.record_step(
        "runner",
        "type",
        &json!({ "text": "super-secret-password" }),
        Some(&vault_win),
        true,
        None,
        "Enter password",
    )
    .unwrap();

    let entries = load_trace_jsonl(rec.trace_path()).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[1].redacted);
    assert!(!serde_json::to_string(&entries[1]).unwrap().contains("super-secret-password"));

    let skill = compile_trace_to_skill(
        &entries,
        "open-docs",
        "Opens a parameterized URL",
        &[("https://example.com".to_string(), "target_url".to_string())],
    )
    .unwrap();
    assert_eq!(skill.steps.len(), 1);
    assert_eq!(skill.parameters, vec!["target_url"]);
    assert_eq!(skill.steps[0].args["text"], "{{target_url}}");

    let (wf_path, md_path) =
        save_compiled_skill(&skill, Some(&tmp.path().join("skills")), Some(&tmp.path().join("agy")))
            .unwrap();
    assert!(wf_path.is_file());
    let md = std::fs::read_to_string(md_path.unwrap()).unwrap();
    assert!(md.contains("acu skill run open-docs --var target_url=<value>"));

    // Playwright import
    let pw = import_playwright_json(
        r##"{"actions":[{"action":"fill","selector":"#q","text":"rust"},{"action":"press","key":"Enter"}]}"##,
    )
    .unwrap();
    assert_eq!(pw.len(), 2);
    assert_eq!(pw[0].action, "type");
    assert_eq!(pw[1].action, "press_key");

    // Deterministic replay executes when window matches
    let fake = FakeDesktopBackend::new();
    fake.set_active_window(safe_win);
    let mut vars = HashMap::new();
    vars.insert("target_url".to_string(), "https://acu.local".to_string());
    let rep = replay_skill(&skill, &vars, &fake, None, "focused").await.unwrap();
    assert_eq!(rep.deterministic_steps, 1);
    assert_eq!(rep.vision_fallback_steps, 0);
    assert!(rep.stopped_reason.is_none());
    let actions = fake.recorded_actions();
    assert_eq!(actions[0].0, "type");
    assert_eq!(actions[0].1["text"], "https://acu.local");

    // Drift detected when active window changes and no fallback runner provided
    fake.set_active_window(ActiveWindowInfo {
        title: "Terminal".to_string(),
        app_class: "alacritty".to_string(),
        ..Default::default()
    });
    let drift = replay_skill(&skill, &vars, &fake, None, "focused").await.unwrap();
    assert_eq!(drift.deterministic_steps, 0);
    assert!(drift.stopped_reason.unwrap().contains("UI drift detected"));
}
