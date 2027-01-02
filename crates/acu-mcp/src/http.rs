//! Streamable HTTP MCP (`2025-03-26`) server with Bearer Auth, Origin validation,
//! SSE notification streaming, and signed one-time approval callbacks.

use std::collections::HashSet;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acu_proto::config::MAX_IPC_LINE_BYTES;
use acu_proto::ipc::{read_bounded_line, send_ipc_request};
use anyhow::{bail, Result};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::Stream;
use ring::digest;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{handle_message, target_socket_path, SERVER_NAME, SERVER_VERSION};

const MCP_SESSION_HEADER: &str = "mcp-session-id";

#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    pub bind: SocketAddr,
    pub token: Option<String>,
    pub allowed_origins: Vec<String>,
}

struct HttpState {
    token: Option<Vec<u8>>,
    allowed_origins: HashSet<String>,
    sessions: Mutex<HashSet<String>>,
    event_tx: broadcast::Sender<String>,
}

#[derive(Debug, Deserialize)]
pub struct ApprovalCallbackQuery {
    pub decision: String,
    pub exp: u64,
    pub sig: String,
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn is_origin_allowed(headers: &HeaderMap, allowed: &HashSet<String>) -> bool {
    let Some(raw_origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        // Non-browser clients (ADK, curl, Antigravity, Copilot Studio) normally omit Origin.
        return true;
    };
    let origin = raw_origin.trim().trim_end_matches('/').to_ascii_lowercase();
    if origin.is_empty() {
        return true;
    }
    if allowed.contains(&origin) {
        return true;
    }
    // Always permit loopback origins by default (safe against external DNS rebinding).
    if origin.starts_with("http://127.0.0.1")
        || origin.starts_with("https://127.0.0.1")
        || origin.starts_with("http://localhost")
        || origin.starts_with("https://localhost")
        || origin.starts_with("http://[::1]")
        || origin.starts_with("https://[::1]")
    {
        return true;
    }
    false
}

fn is_authorized(headers: &HeaderMap, expected: Option<&[u8]>) -> bool {
    let Some(secret) = expected else {
        return true;
    };
    let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(provided) = auth.strip_prefix("Bearer ").map(str::trim) else {
        return false;
    };
    let provided_hash = digest::digest(&digest::SHA256, provided.as_bytes());
    let expected_hash = digest::digest(&digest::SHA256, secret);
    let mut diff: u8 = 0;
    for (&a, &b) in provided_hash.as_ref().iter().zip(expected_hash.as_ref().iter()) {
        diff |= a ^ b;
    }
    diff == 0 && provided.len() == secret.len()
}

fn error_response(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

async fn healthz() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "server": SERVER_NAME,
        "version": SERVER_VERSION,
    }))
}

async fn mcp_post(
    State(state): State<Arc<HttpState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_origin_allowed(&headers, &state.allowed_origins) {
        return error_response(StatusCode::FORBIDDEN, "Origin not allowed");
    }
    if !is_authorized(&headers, state.token.as_deref()) {
        return error_response(StatusCode::UNAUTHORIZED, "Missing or invalid bearer token");
    }
    if body.len() > MAX_IPC_LINE_BYTES {
        return error_response(StatusCode::PAYLOAD_TOO_LARGE, "Request body exceeds 8 MiB limit");
    }

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            )
                .into_response();
        }
    };

    let session_id = headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    state.sessions.lock().unwrap().insert(session_id.clone());

    let mut resp = match handle_message(parsed).await {
        Some(payload) => (StatusCode::OK, Json(payload)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    };
    if let Ok(hv) = HeaderValue::from_str(&session_id) {
        resp.headers_mut().insert(MCP_SESSION_HEADER, hv);
    }
    resp
}

async fn mcp_get_sse(
    State(state): State<Arc<HttpState>>,
    headers: HeaderMap,
) -> Response {
    if !is_origin_allowed(&headers, &state.allowed_origins) {
        return error_response(StatusCode::FORBIDDEN, "Origin not allowed");
    }
    if !is_authorized(&headers, state.token.as_deref()) {
        return error_response(StatusCode::UNAUTHORIZED, "Missing or invalid bearer token");
    }

    let rx = state.event_tx.subscribe();
    let stream = async_stream_sse(rx);
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
        .into_response()
}

fn async_stream_sse(
    owned_rx: broadcast::Receiver<String>,
) -> impl Stream<Item = Result<Event, Infallible>> + Send + 'static {
    futures_util::stream::unfold(owned_rx, |mut r| async move {
        loop {
            match r.recv().await {
                Ok(data) => {
                    return Some((Ok(Event::default().event("message").data(data)), r));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

async fn mcp_delete(
    State(state): State<Arc<HttpState>>,
    headers: HeaderMap,
) -> Response {
    if !is_origin_allowed(&headers, &state.allowed_origins) {
        return error_response(StatusCode::FORBIDDEN, "Origin not allowed");
    }
    if !is_authorized(&headers, state.token.as_deref()) {
        return error_response(StatusCode::UNAUTHORIZED, "Missing or invalid bearer token");
    }
    if let Some(sid) = headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        state.sessions.lock().unwrap().remove(sid);
    }
    StatusCode::OK.into_response()
}

async fn approval_callback(
    AxumPath(request_id): AxumPath<String>,
    Query(q): Query<ApprovalCallbackQuery>,
) -> impl IntoResponse {
    let (sock_path, _) = target_socket_path();
    let res = send_ipc_request(
        "core.resolveApprovalToken",
        Some(json!({
            "request_id": request_id,
            "decision": q.decision,
            "exp": q.exp,
            "sig": q.sig,
        })),
        Some(&sock_path),
        Duration::from_secs(5),
    )
    .await;

    let (status, title, detail): (StatusCode, &str, String) = match res {
        Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
            let approved = val.get("approved").and_then(Value::as_bool).unwrap_or(false);
            if approved {
                (
                    StatusCode::OK,
                    "Action Approved",
                    "The pending ACU action has been approved.".to_string(),
                )
            } else {
                (
                    StatusCode::OK,
                    "Action Denied",
                    "The pending ACU action has been denied.".to_string(),
                )
            }
        }
        Ok(val) => {
            let msg = val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Approval token invalid or expired.")
                .to_string();
            (StatusCode::FORBIDDEN, "Approval Rejected", msg)
        }
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            "Daemon Unavailable",
            "Could not reach acu-daemon to resolve this approval.".to_string(),
        ),
    };

    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
<style>body{{font-family:system-ui,sans-serif;background:#16161b;color:#f3f3f6;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}}\
.card{{background:#1c1c24;border:1px solid #2e2e38;border-radius:14px;padding:28px 32px;max-width:440px;text-align:center}}\
h1{{margin:0 0 10px;font-size:20px;color:#ffd60a}}p{{margin:0;color:#b8b8c4;line-height:1.5}}</style></head>\
<body><div class=\"card\"><h1>{}</h1><p>{}</p></div></body></html>",
        html_escape(title),
        html_escape(title),
        html_escape(&detail),
    );
    (status, Html(html))
}

#[cfg(unix)]
async fn spawn_daemon_event_bridge(event_tx: broadcast::Sender<String>) {
    tokio::spawn(async move {
        loop {
            let (sock_path, _) = target_socket_path();
            if let Ok(stream) = tokio::net::UnixStream::connect(&sock_path).await {
                let (rh, mut wh) = stream.into_split();
                let reg = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"core.registerEventSubscriber\",\"params\":{}}\n";
                if wh.write_all(reg).await.is_ok() && wh.flush().await.is_ok() {
                    let mut reader = BufReader::new(rh);
                    while let Ok(Some(line)) = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES).await {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                            if let Some(method) = msg.get("method").and_then(Value::as_str) {
                                let notification = json!({
                                    "jsonrpc": "2.0",
                                    "method": format!("notifications/acu/{}", method.trim_start_matches("event.")),
                                    "params": msg.get("params").cloned().unwrap_or_else(|| json!({})),
                                });
                                let _ = event_tx.send(notification.to_string());
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

#[cfg(not(unix))]
async fn spawn_daemon_event_bridge(_event_tx: broadcast::Sender<String>) {}

/// Build the Axum router (also exposed for integration tests).
pub fn build_http_router(cfg: &HttpServerConfig) -> Router {
    let (event_tx, _) = broadcast::channel::<String>(64);
    let state = Arc::new(HttpState {
        token: cfg
            .token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().as_bytes().to_vec()),
        allowed_origins: cfg
            .allowed_origins
            .iter()
            .map(|s| s.trim().trim_end_matches('/').to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        sessions: Mutex::new(HashSet::new()),
        event_tx,
    });
    router_from_state(state)
}

fn router_from_state(state: Arc<HttpState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/mcp", post(mcp_post).get(mcp_get_sse).delete(mcp_delete))
        .route("/approvals/{request_id}", get(approval_callback))
        .with_state(state)
}

/// Run the Streamable HTTP MCP server until shutdown.
pub async fn run_http(cfg: HttpServerConfig) -> Result<()> {
    let has_token = cfg
        .token
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !cfg.bind.ip().is_loopback() && !has_token {
        bail!(
            "Refusing to bind acu-mcp HTTP server to non-loopback address {} without a bearer token (--token-env / --token-file).",
            cfg.bind
        );
    }

    let (event_tx, _) = broadcast::channel::<String>(64);
    spawn_daemon_event_bridge(event_tx.clone()).await;

    let state = Arc::new(HttpState {
        token: cfg
            .token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().as_bytes().to_vec()),
        allowed_origins: cfg
            .allowed_origins
            .iter()
            .map(|s| s.trim().trim_end_matches('/').to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        sessions: Mutex::new(HashSet::new()),
        event_tx,
    });

    let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
    eprintln!(
        "[acu-mcp] Streamable HTTP listening on http://{}/mcp (auth={})",
        cfg.bind,
        if has_token { "bearer" } else { "loopback-only" }
    );
    axum::serve(listener, router_from_state(state)).await?;
    Ok(())
}
