#![cfg(unix)]

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
struct RecordedRpc {
    method: String,
    params: Value,
}

struct MockDaemon {
    recorded: Arc<Mutex<Vec<RecordedRpc>>>,
    task: JoinHandle<()>,
}

impl MockDaemon {
    fn start(sock_path: &Path, sensitive_window: bool) -> Self {
        let listener = UnixListener::bind(sock_path).expect("bind mock daemon unix socket");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);

        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let rec = Arc::clone(&recorded_clone);
                tokio::spawn(async move {
                    handle_daemon_conn(stream, rec, sensitive_window).await;
                });
            }
        });

        Self { recorded, task }
    }

    fn calls(&self) -> Vec<RecordedRpc> {
        self.recorded.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.recorded.lock().unwrap().clear();
    }
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn mock_dashboard_snapshot(include_screenshot: bool) -> Value {
    let preview = if include_screenshot {
        json!({
            "mime_type": "image/jpeg",
            "data_base64": "AAAA",
            "width": 800,
            "height": 450
        })
    } else {
        Value::Null
    };
    json!({
        "status": { "state": "IDLE", "pill_visible": true, "live_active": false },
        "displays": [{ "name": "eDP-1", "focused": true, "width": 1920, "height": 1080 }],
        "active_window": { "title": "Editor", "app_class": "antigravity" },
        "preview": preview,
        "recent_audit": [{ "event": "task_start", "goal": "Smoke test" }]
    })
}

async fn handle_daemon_conn(
    stream: UnixStream,
    recorded: Arc<Mutex<Vec<RecordedRpc>>>,
    sensitive_window: bool,
) {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line).await {
        if n == 0 {
            break;
        }
        let req: Value = serde_json::from_str(line.trim()).expect("valid daemon json-rpc");
        line.clear();
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
        recorded.lock().unwrap().push(RecordedRpc {
            method: method.to_string(),
            params: params.clone(),
        });

        let result = match method {
            "core.dashboardSnapshot" => {
                let inc = params
                    .get("include_screenshot")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                mock_dashboard_snapshot(inc)
            }
            "core.setAnnotations" => json!({ "ok": true, "count": 1 }),
            "core.listDisplays" => {
                json!([{ "name": "eDP-1", "focused": true, "width": 1920, "height": 1080 }])
            }
            "core.capturePreview" => json!({
                "mime_type": "image/jpeg",
                "data_base64": "BBBB",
                "width": 1280,
                "height": 720
            }),
            "core.activeWindow" => {
                if sensitive_window {
                    json!({ "title": "Unlock 1Password", "app_class": "1password" })
                } else {
                    json!({ "title": "Editor", "app_class": "antigravity" })
                }
            }
            "core.stepAction" => {
                if sensitive_window {
                    json!({ "executed": false, "verdict": "yield", "reason": "sensitive_window" })
                } else {
                    json!({ "executed": true, "verdict": "allow", "action": params["action"] })
                }
            }
            "core.status" => json!({ "state": "IDLE" }),
            "core.pause" => json!({ "state": "PAUSED" }),
            "core.emergencyStop" => json!({ "state": "STOPPED", "reason": params["reason"] }),
            "core.clearAnnotations" => json!({ "ok": true }),
            "core.togglePill" => json!({ "ok": true, "pill_visible": false }),
            "core.startLive" => json!({ "ok": true, "live_active": true }),
            "core.stopLive" => json!({ "ok": true, "live_active": false }),
            "core.setMicMuted" => json!({ "ok": true, "muted": params["muted"] }),
            "core.toggleLive" => json!({ "ok": true }),
            "core.toggleMic" => json!({ "ok": true }),
            "core.sendLiveText" => json!({ "ok": true }),
            "core.submitPrompt" => json!({ "ok": true, "mode": params["mode"], "task_id": "t-1" }),
            "core.confirmAction" => json!({ "ok": true }),
            "core.getSettings" => json!({ "theme": { "preset": "antigravity_dark" } }),
            "core.updateSettings" => json!({ "ok": true }),
            "core.testEndpoint" => json!({ "ok": true, "latency_ms": 42 }),
            other => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("unknown method {other}") }
                });
                let mut bytes = serde_json::to_vec(&err_resp).unwrap();
                bytes.push(b'\n');
                let _ = w.write_all(&bytes).await;
                let _ = w.flush().await;
                continue;
            }
        };

        // Emit an async notification first to confirm acu-proto skips notifications cleanly.
        let notif = json!({ "jsonrpc": "2.0", "method": "hud.setState", "params": { "state": "IDLE" } });
        let mut nbytes = serde_json::to_vec(&notif).unwrap();
        nbytes.push(b'\n');
        let _ = w.write_all(&nbytes).await;

        let resp = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let mut bytes = serde_json::to_vec(&resp).unwrap();
        bytes.push(b'\n');
        let _ = w.write_all(&bytes).await;
        let _ = w.flush().await;
    }
}

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl McpClient {
    fn spawn(sock_path: &Path, html_override: Option<&Path>) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_acu-mcp"));
        cmd.env("ACU_SOCKET_PATH", sock_path)
            .env("ACU_NO_AUTO_HUD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(p) = html_override {
            cmd.env("ACU_APP_HTML", p);
        } else {
            cmd.env_remove("ACU_APP_HTML");
        }
        let mut child = cmd.spawn().expect("spawn acu-mcp binary");
        let stdin = child.stdin.take().expect("stdin pipe");
        let stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    async fn send_raw(&mut self, msg: Value) {
        let mut bytes = serde_json::to_vec(&msg).unwrap();
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .await;
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).await.unwrap();
        assert!(n > 0, "acu-mcp closed stdout unexpectedly for {method}");
        let resp: Value = serde_json::from_str(line.trim()).expect("valid json-rpc response");
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], id);
        resp
    }

    async fn call_tool(&mut self, name: &str, args: Value) -> Value {
        let resp = self
            .request("tools/call", json!({ "name": name, "arguments": args }))
            .await;
        assert!(resp.get("error").is_none(), "unexpected RPC error: {resp}");
        resp["result"].clone()
    }

    async fn shutdown(mut self) {
        drop(self.stdin);
        let _ = self.child.wait().await;
    }
}

#[tokio::test]
async fn mcp_stdio_end_to_end() {
    let dir = tempdir().unwrap();
    let sock_path = dir.path().join("acu-mcp-test.sock");
    let daemon = MockDaemon::start(&sock_path, false);
    let mut client = McpClient::spawn(&sock_path, None);

    // 1. Initialize & protocol version negotiation
    let init = client
        .request("initialize", json!({ "protocolVersion": "2024-11-05" }))
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "acu-mcp");
    assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(
        init["result"]["capabilities"]["resources"]["subscribe"],
        false
    );

    // Notification must produce NO response before next ping response.
    client
        .send_raw(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await;
    let ping = client.request("ping", json!({})).await;
    assert_eq!(ping["result"], json!({}));

    // 2. Resources list & read
    let res_list = client.request("resources/list", json!({})).await;
    let resources = res_list["result"]["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0]["uri"], "ui://acu/control-center.html");
    assert_eq!(resources[0]["mimeType"], "text/html;profile=mcp-app");
    assert_eq!(resources[0]["_meta"]["ui"]["prefersBorder"], false);

    let res_read = client
        .request(
            "resources/read",
            json!({ "uri": "ui://acu/control-center.html" }),
        )
        .await;
    let item = &res_read["result"]["contents"][0];
    assert_eq!(item["uri"], "ui://acu/control-center.html");
    assert_eq!(item["mimeType"], "text/html;profile=mcp-app");
    let html = item["text"].as_str().unwrap();
    assert!(html.contains("<title>Antigravity Computer Use"));
    let lower = html.to_ascii_lowercase();
    assert!(!lower.contains("<script src=\"http"));
    assert!(!lower.contains("<script src='http"));
    assert!(!lower.contains("<link href=\"http"));
    assert!(!lower.contains("<link href='http"));

    // 3. Tools list & metadata
    let tools_resp = client.request("tools/list", json!({})).await;
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 9);
    let find_tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();

    let panel_tool = find_tool("acu_open_panel");
    assert_eq!(
        panel_tool["_meta"]["ui"]["resourceUri"],
        "ui://acu/control-center.html"
    );
    let entrypoints = panel_tool["_meta"]["com.google.antigravity/ui"]["entrypoints"]
        .as_array()
        .unwrap();
    let types: Vec<&str> = entrypoints
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"aux_pane") && types.contains(&"global"));

    for app_tool in ["acu_app_poll_state", "acu_app_dispatch"] {
        assert_eq!(
            find_tool(app_tool)["_meta"]["ui"]["visibility"],
            json!(["app"])
        );
    }

    for required in [
        "acu_open_panel",
        "acu_execute_task",
        "acu_guide_user",
        "acu_annotate_screen",
        "acu_step_action",
        "acu_capture_desktop",
        "acu_session_control",
        "acu_app_poll_state",
        "acu_app_dispatch",
    ] {
        let t = find_tool(required);
        assert_eq!(t["inputSchema"]["type"], "object");
    }

    // 4. acu_open_panel
    let panel = client.call_tool("acu_open_panel", json!({})).await;
    assert_eq!(panel["isError"], false);
    let sc = &panel["structuredContent"];
    assert_eq!(sc["status"]["state"], "IDLE");
    assert_eq!(sc["displays"][0]["name"], "eDP-1");
    assert_eq!(sc["active_window"]["app_class"], "antigravity");
    assert_eq!(sc["preview"]["mime_type"], "image/jpeg");
    assert!(!sc["recent_audit"].as_array().unwrap().is_empty());

    // 5. acu_annotate_screen
    let ann = client
        .call_tool(
            "acu_annotate_screen",
            json!({
                "annotations": [{ "kind": "highlight_box", "x": 500, "y": 500, "label": "Here" }]
            }),
        )
        .await;
    assert_eq!(ann["isError"], false);
    assert_eq!(ann["structuredContent"]["ok"], true);

    // 6. acu_execute_task & acu_guide_user
    let exec_res = client
        .call_tool(
            "acu_execute_task",
            json!({ "goal": "Open calculator", "virtual_desktop": true, "wait": false }),
        )
        .await;
    assert_eq!(exec_res["isError"], false);
    assert_eq!(exec_res["structuredContent"]["mode"], "execute");

    let guide_res = client
        .call_tool("acu_guide_user", json!({ "goal": "Show Save button" }))
        .await;
    assert_eq!(guide_res["isError"], false);
    assert_eq!(guide_res["structuredContent"]["mode"], "guide");

    // 7. acu_session_control (all 11 commands)
    for (cmd, expected_method) in [
        ("status", "core.status"),
        ("list_displays", "core.listDisplays"),
        ("pause", "core.pause"),
        ("stop", "core.emergencyStop"),
        ("resume", "core.status"),
        ("clear_annotations", "core.clearAnnotations"),
        ("toggle_pill", "core.togglePill"),
        ("start_live", "core.startLive"),
        ("stop_live", "core.stopLive"),
        ("mute_mic", "core.setMicMuted"),
        ("unmute_mic", "core.setMicMuted"),
    ] {
        daemon.clear();
        let res = client
            .call_tool("acu_session_control", json!({ "command": cmd }))
            .await;
        assert_eq!(res["isError"], false, "command {cmd} failed: {res}");
        let calls = daemon.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, expected_method, "for command {cmd}");
        if cmd == "list_displays" {
            assert_eq!(res["structuredContent"]["displays"][0]["name"], "eDP-1");
        }
    }
    let bad_cmd = client
        .call_tool("acu_session_control", json!({ "command": "bogus" }))
        .await;
    assert_eq!(bad_cmd["isError"], true);

    // 8. acu_capture_desktop
    let cap = client.call_tool("acu_capture_desktop", json!({})).await;
    assert_eq!(cap["isError"], false);
    assert_eq!(cap["structuredContent"]["preview"]["mime_type"], "image/jpeg");
    assert_eq!(
        cap["structuredContent"]["active_window"]["app_class"],
        "antigravity"
    );

    let cap_no_win = client
        .call_tool(
            "acu_capture_desktop",
            json!({ "include_active_window": false }),
        )
        .await;
    assert_eq!(cap_no_win["isError"], false);
    assert!(cap_no_win["structuredContent"].get("active_window").is_none());

    // 9. acu_step_action (normal)
    daemon.clear();
    let step = client
        .call_tool(
            "acu_step_action",
            json!({ "action": "click", "args": { "x": 500, "y": 500, "intent": "Test click" } }),
        )
        .await;
    assert_eq!(step["isError"], false);
    assert_eq!(step["structuredContent"]["executed"], true);
    assert_eq!(daemon.calls()[0].params["action"], "click");

    // 10. acu_app_poll_state
    let poll = client
        .call_tool("acu_app_poll_state", json!({ "include_screenshot": false }))
        .await;
    assert_eq!(poll["isError"], false);
    assert_eq!(poll["structuredContent"]["status"]["state"], "IDLE");
    assert!(poll["structuredContent"]["preview"].is_null());

    // 11. acu_app_dispatch (all 12 operations)
    for (op, payload, expected_first_method, early_key) in [
        (
            "submit_prompt",
            json!({ "goal": "hi", "display": "eDP-1" }),
            "core.submitPrompt",
            None,
        ),
        (
            "confirm",
            json!({ "request_id": "r1", "approved": true }),
            "core.confirmAction",
            None,
        ),
        ("emergency_stop", json!({}), "core.emergencyStop", None),
        ("toggle_pill", json!({}), "core.togglePill", None),
        ("clear_annotations", json!({}), "core.clearAnnotations", None),
        ("toggle_live", json!({}), "core.toggleLive", None),
        ("toggle_mic", json!({}), "core.toggleMic", None),
        (
            "send_live_text",
            json!({ "text": "hello" }),
            "core.sendLiveText",
            None,
        ),
        ("get_settings", json!({}), "core.getSettings", Some("settings")),
        (
            "update_settings",
            json!({ "hud": { "enabled": true } }),
            "core.updateSettings",
            None,
        ),
        (
            "reset_theme",
            json!({ "preset": "light" }),
            "core.updateSettings",
            None,
        ),
        (
            "test_endpoint",
            json!({ "url": "https://example.invalid" }),
            "core.testEndpoint",
            Some("test_result"),
        ),
    ] {
        daemon.clear();
        let res = client
            .call_tool(
                "acu_app_dispatch",
                json!({ "operation": op, "payload": payload }),
            )
            .await;
        assert_eq!(res["isError"], false, "op {op} failed: {res}");
        let calls = daemon.calls();
        assert_eq!(calls[0].method, expected_first_method, "for op {op}");
        if let Some(key) = early_key {
            assert_eq!(calls.len(), 1);
            assert!(res["structuredContent"].get(key).is_some());
        } else {
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].method, "core.dashboardSnapshot");
            assert_eq!(res["structuredContent"]["status"]["state"], "IDLE");
        }
    }
    let bad_op = client
        .call_tool("acu_app_dispatch", json!({ "operation": "nope" }))
        .await;
    assert_eq!(bad_op["isError"], true);

    client.shutdown().await;
}

#[tokio::test]
async fn mcp_step_action_sensitive_window_yields() {
    let dir = tempdir().unwrap();
    let sock_path = dir.path().join("acu-mcp-sens.sock");
    let _daemon = MockDaemon::start(&sock_path, true);
    let mut client = McpClient::spawn(&sock_path, None);

    let step = client
        .call_tool(
            "acu_step_action",
            json!({ "action": "type", "args": { "text": "secret-password" } }),
        )
        .await;
    assert_eq!(step["isError"], false);
    assert_eq!(step["structuredContent"]["executed"], false);
    assert_eq!(step["structuredContent"]["verdict"], "yield");

    client.shutdown().await;
}

#[tokio::test]
async fn mcp_graceful_snapshot_when_daemon_unreachable_and_html_override() {
    let dir = tempdir().unwrap();
    let missing_sock = dir.path().join("does-not-exist.sock");
    let html_path = dir.path().join("custom.html");
    std::fs::write(&html_path, "<html><title>Custom</title></html>").unwrap();

    let mut client = McpClient::spawn(&missing_sock, Some(&html_path));

    // Default fallback for unknown protocol version
    let init = client
        .request("initialize", json!({ "protocolVersion": "1999-01-01" }))
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

    // ACU_APP_HTML override works
    let res_read = client
        .request(
            "resources/read",
            json!({ "uri": "ui://acu/control-center.html" }),
        )
        .await;
    assert_eq!(
        res_read["result"]["contents"][0]["text"],
        "<html><title>Custom</title></html>"
    );

    // Graceful dashboard error snapshot for both acu_open_panel and acu_app_poll_state
    for tool in ["acu_open_panel", "acu_app_poll_state"] {
        let res = client.call_tool(tool, json!({})).await;
        assert_eq!(res["isError"], false);
        let sc = &res["structuredContent"];
        assert_eq!(sc["status"], json!({}));
        assert_eq!(sc["displays"], json!([]));
        assert_eq!(sc["active_window"], json!({}));
        assert!(sc["preview"].is_null());
        assert_eq!(sc["recent_audit"], json!([]));
        assert!(sc["error"].as_str().is_some_and(|s| !s.is_empty()));
    }

    client.shutdown().await;
}


async fn send_raw_http(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).await.unwrap();

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp).to_string();
    let (head, body_part) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body_part.to_string())
}

#[tokio::test]
async fn streamable_http_auth_origin_and_roundtrip() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = acu_mcp::http::HttpServerConfig {
        bind: addr,
        token: Some("tok-256-bit-test".to_string()),
        allowed_origins: vec!["https://trusted.ts.net".to_string()],
    };
    let app = acu_mcp::http::build_http_router(&cfg);
    let srv = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // 1. Healthz works without auth
    let (st, _, body) = send_raw_http(addr, "GET", "/healthz", &[], "").await;
    assert_eq!(st, 200);
    assert!(body.contains("\"ok\":true"));

    // 2. Missing/invalid bearer -> 401
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-03-26", "capabilities": {} }
    })
    .to_string();
    let (st, _, _) = send_raw_http(
        addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        &init_body,
    )
    .await;
    assert_eq!(st, 401);

    let (st, _, _) = send_raw_http(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer wrong"),
        ],
        &init_body,
    )
    .await;
    assert_eq!(st, 401);

    // 3. Disallowed Origin -> 403
    let (st, _, _) = send_raw_http(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer tok-256-bit-test"),
            ("Origin", "https://evil.example"),
        ],
        &init_body,
    )
    .await;
    assert_eq!(st, 403);

    // 4. Allowed Origin + valid Bearer -> 200 initialize & tools/list
    let (st, head, body) = send_raw_http(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer tok-256-bit-test"),
            ("Origin", "https://trusted.ts.net"),
        ],
        &init_body,
    )
    .await;
    assert_eq!(st, 200);
    assert!(head.to_ascii_lowercase().contains("mcp-session-id:"));
    assert!(body.contains("2025-03-26"));

    let list_body = json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string();
    let (st, _, body) = send_raw_http(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer tok-256-bit-test"),
        ],
        &list_body,
    )
    .await;
    assert_eq!(st, 200);
    let parsed: Value = serde_json::from_str(&body).unwrap();
    let tools = parsed["result"]["tools"].as_array().unwrap();
    let exec_tool = tools.iter().find(|t| t["name"] == "acu_execute_task").unwrap();
    assert!(exec_tool["inputSchema"]["properties"].get("target").is_some());

    srv.abort();
}
