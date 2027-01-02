//! Integration tests for `acu-daemon` JSON-RPC 2.0 server, permissions, safety, and HUD RPC.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use acu_daemon::{annotation_hit_boxes, AcuDaemon};
use acu_proto::audit::AuditLogger;
use acu_proto::config::MAX_IPC_LINE_BYTES;
use acu_proto::ipc::{read_bounded_line, send_ipc_request};
use acu_proto::models::{ActiveWindowInfo, DisplayInfo};
use acu_proto::settings::SettingsManager;
use acu_proto::testing::{FakeDesktopBackend, MemoryAudioBackend};
use acu_proto::PlatformBackend;

fn make_daemon(
    dir: &TempDir,
) -> (
    AcuDaemon,
    Arc<FakeDesktopBackend>,
    Arc<MemoryAudioBackend>,
    std::path::PathBuf,
) {
    let sock_dir = dir.path().join("run");
    let sock_path = sock_dir.join("daemon.sock");
    let audit = AuditLogger::new(Some(dir.path().join("audit"))).unwrap();
    let settings = SettingsManager::new(Some(dir.path().join("settings.json")));
    let backend = Arc::new(FakeDesktopBackend::new());
    let audio = Arc::new(MemoryAudioBackend::new());
    let daemon = AcuDaemon::new(
        backend.clone(),
        sock_path.clone(),
        audit,
        audio.clone(),
        settings,
    );
    (daemon, backend, audio, sock_path)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b): (u32, u32) = (1, 0);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let c = crc32(&out[start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

fn make_noisy_png(width: u32, height: u32) -> Vec<u8> {
    // Deterministic LCG RGB noise wrapped in uncompressed zlib PNG so JPEG > 64 KiB.
    let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
    let row_bytes = (width as usize) * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for _y in 0..height {
        raw.push(0); // filter type None
        for _x in 0..width {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            raw.push((seed >> 24) as u8);
            raw.push((seed >> 32) as u8);
            raw.push((seed >> 40) as u8);
        }
    }
    let mut zlib = Vec::with_capacity(raw.len() + 32);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, ch) in chunks.iter().enumerate() {
        let is_last = i + 1 == chunks.len();
        zlib.push(if is_last { 0x01 } else { 0x00 });
        let len = ch.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(ch);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

#[tokio::test]
async fn socket_dir_0700_and_socket_0600_and_single_instance_lock() {
    let dir = TempDir::new().unwrap();
    let (daemon, _, _, sock_path) = make_daemon(&dir);
    daemon.start().await.unwrap();

    let dir_mode = std::fs::metadata(sock_path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "runtime dir must be 0700");

    let sock_mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(sock_mode, 0o600, "unix socket must be 0600");

    // Second daemon on the same socket path must fail due to flock.
    let audit2 = AuditLogger::new(Some(dir.path().join("audit2"))).unwrap();
    let settings2 = SettingsManager::new(Some(dir.path().join("settings2.json")));
    let daemon2 = AcuDaemon::new(
        Arc::new(FakeDesktopBackend::new()),
        sock_path.clone(),
        audit2,
        Arc::new(MemoryAudioBackend::new()),
        settings2,
    );
    assert!(daemon2.start().await.is_err());

    let pong = send_ipc_request("core.ping", None, Some(&sock_path), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(pong["pong"], true);

    daemon.stop().await.unwrap();
    assert!(!sock_path.exists());
}

#[tokio::test]
async fn dashboard_snapshot_exceeds_64kib_and_round_trips() {
    let dir = TempDir::new().unwrap();
    let (daemon, backend, _, sock_path) = make_daemon(&dir);
    backend.set_frame_png(make_noisy_png(800, 500));
    daemon.start().await.unwrap();

    let snap = send_ipc_request(
        "core.dashboardSnapshot",
        Some(json!({
            "include_screenshot": true,
            "max_long_edge": 800,
            "jpeg_quality": 90,
        })),
        Some(&sock_path),
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let serialized = serde_json::to_string(&snap).unwrap();
    assert!(
        serialized.len() > 64 * 1024,
        "expected dashboardSnapshot > 64 KiB, got {} bytes",
        serialized.len()
    );
    assert_eq!(snap["preview"]["mime_type"], "image/jpeg");
    assert!(snap["displays"].as_array().unwrap().len() == 1);
    assert!(snap["settings"].is_object());

    daemon.stop().await.unwrap();
}

#[tokio::test]
async fn escape_pressed_double_tap_triggers_emergency_stop() {
    let dir = TempDir::new().unwrap();
    let (daemon, backend, _, sock_path) = make_daemon(&dir);
    daemon.start().await.unwrap();

    let first = send_ipc_request(
        "core.escapePressed",
        None,
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(first["escape_override_triggered"], false);

    let second = send_ipc_request(
        "core.escapePressed",
        None,
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(second["escape_override_triggered"], true);
    assert_eq!(second["state"], "PAUSED_BY_USER");
    assert!(backend.released_count() >= 1);

    daemon.stop().await.unwrap();
}

#[tokio::test]
async fn update_settings_broadcasts_hud_set_settings() {
    let dir = TempDir::new().unwrap();
    let (daemon, _, _, sock_path) = make_daemon(&dir);
    daemon.start().await.unwrap();

    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);

    // Register as HUD client.
    wh.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"core.registerHud\",\"params\":{}}\n")
        .await
        .unwrap();
    wh.flush().await.unwrap();

    let mut saw_initial_settings = false;
    let mut saw_reg_response = false;
    while !(saw_initial_settings && saw_reg_response) {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        if msg.get("method").and_then(Value::as_str) == Some("hud.setSettings") {
            saw_initial_settings = true;
        }
        if msg.get("id").and_then(Value::as_i64) == Some(1) {
            assert_eq!(msg["result"]["registered"], true);
            saw_reg_response = true;
        }
    }

    // Trigger core.updateSettings from another IPC client.
    let updated = send_ipc_request(
        "core.updateSettings",
        Some(json!({ "theme": { "preset": "tokyo_night" } })),
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(updated["theme"]["preset"], "tokyo_night");

    // HUD client must receive hud.setSettings broadcast with the updated preset.
    let mut got_broadcast = false;
    for _ in 0..5 {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        if msg.get("method").and_then(Value::as_str) == Some("hud.setSettings") {
            assert_eq!(msg["params"]["settings"]["theme"]["preset"], "tokyo_night");
            got_broadcast = true;
            break;
        }
    }
    assert!(got_broadcast, "expected hud.setSettings broadcast");

    daemon.stop().await.unwrap();
}

#[tokio::test]
async fn step_action_yields_on_sensitive_window_without_actuating() {
    let dir = TempDir::new().unwrap();
    let (daemon, backend, _, sock_path) = make_daemon(&dir);
    backend.set_active_window(ActiveWindowInfo {
        title: "Vault - 1Password".to_string(),
        app_class: "1password".to_string(),
        ..Default::default()
    });
    daemon.start().await.unwrap();

    let res = send_ipc_request(
        "core.stepAction",
        Some(json!({
            "action": "click",
            "args": { "x": 500, "y": 500, "intent": "click vault" },
            "display": "focused",
        })),
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    assert_eq!(res["executed"], false);
    assert_eq!(res["verdict"], "yield");
    assert_eq!(res["category"], "credential");
    assert!(
        backend.recorded_actions().is_empty(),
        "must not actuate on sensitive window"
    );

    daemon.stop().await.unwrap();
}

#[tokio::test]
async fn clean_capture_bidirectional_hud_handshake() {
    let dir = TempDir::new().unwrap();
    let (daemon, backend, _, sock_path) = make_daemon(&dir);
    daemon.start().await.unwrap();

    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);

    wh.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"core.registerHud\",\"params\":{}}\n")
        .await
        .unwrap();
    wh.flush().await.unwrap();

    // Drain initial registration messages.
    loop {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        if msg.get("id").and_then(Value::as_i64) == Some(10) {
            break;
        }
    }

    let cap_task = tokio::spawn({
        let backend = backend.clone();
        async move { backend.capture_frame("focused", 0, "png", 90, true).await }
    });

    let mut saw_prepare = false;
    let mut saw_restore = false;
    for _ in 0..5 {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        match msg.get("method").and_then(Value::as_str) {
            Some("hud.prepareCleanCapture") => {
                saw_prepare = true;
                let id = msg["id"].clone();
                let reply = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "hidden": true },
                });
                let mut s = serde_json::to_string(&reply).unwrap();
                s.push('\n');
                wh.write_all(s.as_bytes()).await.unwrap();
                wh.flush().await.unwrap();
            }
            Some("hud.restoreAfterCapture") => {
                saw_restore = true;
                break;
            }
            _ => {}
        }
    }

    assert!(saw_prepare, "expected hud.prepareCleanCapture request");
    assert!(saw_restore, "expected hud.restoreAfterCapture notification");
    assert!(cap_task.await.unwrap().is_ok());

    daemon.stop().await.unwrap();
}

#[tokio::test]
async fn guide_hit_boxes_auto_advance_and_clear_annotations() {
    let display = DisplayInfo {
        id: "eDP-1".to_string(),
        name: "eDP-1".to_string(),
        x: 100,
        y: 50,
        logical_width: 1000,
        logical_height: 800,
        physical_width: 1000,
        physical_height: 800,
        scale: 1.0,
        is_focused: true,
        is_virtual: false,
    };
    let anns = vec![
        json!({"kind": "highlight_box", "x": 500, "y": 500, "width": 100, "height": 50}),
        json!({"kind": "pulse_ring", "x": 200, "y": 300, "width": 40, "height": 40}),
        json!({"kind": "arrow", "x": 100, "y": 100, "to_x": 300, "to_y": 200}),
        json!({"kind": "step_badge", "x": 700, "y": 400}),
        json!({"kind": "callout", "x": 800, "y": 100, "label": "Info only"}),
    ];
    let boxes = annotation_hit_boxes(&anns, &display);
    // callout must be skipped; remaining 4 clickable primitives produce hit boxes
    assert_eq!(boxes.len(), 4);
    assert_eq!(boxes[0].0, 0);
    // highlight_box center = (100+500, 50+400) = (600, 450); width = 100+48=148; height = 40+48=88
    assert!((boxes[0].1 - 526.0).abs() < 1.0 && (boxes[0].3 - 674.0).abs() < 1.0);
    assert!((boxes[0].2 - 406.0).abs() < 1.0 && (boxes[0].4 - 494.0).abs() < 1.0);
    // arrow uses tip (to_x=300 -> 400, to_y=200 -> 210)
    assert_eq!(boxes[2].0, 2);
    assert!((boxes[2].1 - 372.0).abs() < 1.0 && (boxes[2].3 - 428.0).abs() < 1.0);

    let dir = TempDir::new().unwrap();
    let (daemon, _, _, sock_path) = make_daemon(&dir);
    daemon.start().await.unwrap();

    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);
    wh.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"core.registerHud\",\"params\":{}}\n")
        .await
        .unwrap();
    wh.flush().await.unwrap();

    let mut saw_initial_guide = false;
    let mut saw_reg = false;
    while !(saw_initial_guide && saw_reg) {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        if msg.get("method").and_then(Value::as_str) == Some("hud.setGuideState") {
            assert_eq!(msg["params"]["active"], false);
            saw_initial_guide = true;
        }
        if msg.get("id").and_then(Value::as_i64) == Some(1) {
            saw_reg = true;
        }
    }

    // Enable auto-advance and verify broadcast
    let aa = send_ipc_request(
        "core.setGuideAutoAdvance",
        Some(json!({ "enabled": true })),
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(aa["auto_advance"], true);

    let mut saw_aa_broadcast = false;
    for _ in 0..4 {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        if msg.get("method").and_then(Value::as_str) == Some("hud.setGuideState") {
            assert_eq!(msg["params"]["auto_advance"], true);
            saw_aa_broadcast = true;
            break;
        }
    }
    assert!(saw_aa_broadcast);

    // core.clearAnnotations resets guide session and broadcasts both notifications
    let clr = send_ipc_request(
        "core.clearAnnotations",
        None,
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(clr["ok"], true);

    let mut saw_clr_guide = false;
    let mut saw_clr_ann = false;
    for _ in 0..6 {
        let line = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        match msg.get("method").and_then(Value::as_str) {
            Some("hud.setGuideState") => {
                assert_eq!(msg["params"]["active"], false);
                saw_clr_guide = true;
            }
            Some("hud.clearAnnotations") => {
                saw_clr_ann = true;
            }
            _ => {}
        }
        if saw_clr_guide && saw_clr_ann {
            break;
        }
    }
    assert!(saw_clr_guide && saw_clr_ann);

    // core.guideNextStep errors cleanly when no Guide session is active
    let next_err = send_ipc_request(
        "core.guideNextStep",
        Some(json!({ "wait": false })),
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await;
    assert!(next_err.is_err());

    daemon.stop().await.unwrap();
}


#[test]
fn approval_signer_cards_and_stubs() {
    use acu_daemon::approval::{
        build_generic_webhook_stub_payload, build_google_chat_card, build_ms_teams_stub_payload,
        build_ntfy_stub_payload, ApprovalSigner,
    };
    use acu_proto::models::ConfirmationRequest;
    use std::time::{SystemTime, UNIX_EPOCH};

    let signer = ApprovalSigner::new();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let exp = now + 60;
    let sig = signer.sign("req-42", "approve", exp);

    assert!(signer.verify("req-42", "approve", exp, &sig));
    assert!(!signer.verify("req-42", "deny", exp, &sig));
    assert!(!signer.verify("req-99", "approve", exp, &sig));
    assert!(!signer.verify("req-42", "approve", now.saturating_sub(1), &sig));
    assert!(!signer.verify("req-42", "maybe", exp, &sig));

    let req = ConfirmationRequest {
        request_id: "req-42".to_string(),
        action: "run_shell".to_string(),
        intent: "Delete temp folder".to_string(),
        reason: "Destructive command detected".to_string(),
        category: "destructive".to_string(),
        arguments: json!({"cmd": "rm -rf /tmp/x"}),
    };
    let card = build_google_chat_card(
        &req,
        "https://omarchy.ts.net",
        exp,
        &sig,
        "denysig",
        60,
    );
    assert!(card["cardsV2"][0]["card"]["sections"][0]["widgets"].as_array().unwrap().len() >= 5);
    assert!(card.to_string().contains("decision=approve"));
    assert!(card.to_string().contains("acu approvals approve req-42"));

    let teams = build_ms_teams_stub_payload(&req, 60);
    assert_eq!(teams["attachments"][0]["content"]["type"], "AdaptiveCard");
    let ntfy = build_ntfy_stub_payload(&req, 60);
    assert_eq!(ntfy["priority"], 4);
    let (env_body, env_sig) = build_generic_webhook_stub_payload(&req, &signer, "wh-secret", exp);
    assert_eq!(env_body["event"], "acu.approval_required");
    assert!(env_sig.starts_with("sha256="));
}

#[tokio::test]
async fn worker_router_resolution_and_remote_mcp_mock() {
    use acu_daemon::workers::{call_remote_mcp_tool, list_workers_json, resolve_worker, ResolvedWorker};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp = tempfile::tempdir().unwrap();
    let mgr = SettingsManager::new(Some(tmp.path().join("settings.json")));
    mgr.apply_update(&json!({
        "workers": [{
            "id": "devkit-hv",
            "name": "Dev Kit Hyper-V",
            "kind": "hyperv_vm",
            "url": "http://127.0.0.1:9999/mcp",
            "token": "worker-tok",
            "is_default_virtual": true,
            "enabled": true
        }]
    }))
    .unwrap();

    assert!(matches!(
        resolve_worker(&mgr, Some("local"), false, "Hyprland").unwrap(),
        ResolvedWorker::Local
    ));
    assert!(matches!(
        resolve_worker(&mgr, None, true, "Hyprland").unwrap(),
        ResolvedWorker::HyprlandVirtual
    ));
    assert!(matches!(
        resolve_worker(&mgr, None, true, "Windows").unwrap(),
        ResolvedWorker::RemoteMcp(ref w) if w.id == "devkit-hv"
    ));
    assert!(matches!(
        resolve_worker(&mgr, Some("windows_sandbox"), false, "Windows").unwrap(),
        ResolvedWorker::WindowsSandbox(_)
    ));
    assert!(resolve_worker(&mgr, Some("missing"), false, "Hyprland").is_err());

    let listed = list_workers_json(&mgr, "Hyprland");
    assert!(listed["workers"].as_array().unwrap().len() >= 3);

    // Mock HTTP MCP worker
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = sock.read(&mut buf).await.unwrap();
        let req_txt = String::from_utf8_lossy(&buf[..n]);
        assert!(req_txt
            .to_ascii_lowercase()
            .contains("authorization: bearer worker-tok"));
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "structuredContent": { "status": "completed", "worker": "mock" } }
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let out = call_remote_mcp_tool(
        &format!("http://127.0.0.1:{}", addr.port()),
        "worker-tok",
        "acu_execute_task",
        &json!({ "goal": "hello" }),
        10.0,
    )
    .await
    .unwrap();
    assert_eq!(out["status"], "completed");
    assert_eq!(out["worker"], "mock");
    srv.await.unwrap();
}

#[tokio::test]
async fn daemon_pending_confirmations_and_token_resolution() {
    let dir = TempDir::new().unwrap();
    let (daemon, _, _, sock_path) = make_daemon(&dir);
    daemon.start().await.unwrap();

    let pend = send_ipc_request(
        "core.pendingConfirmations",
        None,
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(pend["pending"].as_array().unwrap().len(), 0);

    let workers = send_ipc_request(
        "core.listWorkers",
        None,
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert!(!workers["workers"].as_array().unwrap().is_empty());

    let bad_tok = send_ipc_request(
        "core.resolveApprovalToken",
        Some(json!({
            "request_id": "nonexistent",
            "decision": "approve",
            "exp": 9999999999u64,
            "sig": "deadbeef"
        })),
        Some(&sock_path),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(bad_tok["ok"], false);

    daemon.stop().await.unwrap();
}
