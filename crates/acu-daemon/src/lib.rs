//! Cross-platform `acu-daemon` JSON-RPC 2.0 server over UNIX domain sockets and Windows Named Pipes.

pub mod approval;
pub mod workers;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use acu_proto::audit::AuditLogger;
use acu_proto::config::{
    ensure_private_dir, get_lock_dir, get_socket_path, resolve_api_key, FileLock,
    MAX_IPC_LINE_BYTES,
};
use acu_proto::ipc::read_bounded_line;
use acu_proto::models::{
    ActiveWindowInfo, ConfirmationRequest, DisplayInfo, LiveStateSnapshot, SessionState,
    TaskResult,
};
use acu_proto::safety::SafetyGatekeeper;
use acu_proto::settings::{SettingsManager, GEMINI_AVAILABLE_MODELS};
use acu_proto::traits::{BackendHooks, PlatformBackend};
use acu_proto::AudioBackend;
use acu_providers::gemini_interactions::{
    ping_gemini_interactions, prewarm_gemini_tls, DEFAULT_INTERACTIONS_BASE_URL,
};
use acu_providers::gemini_live::{GeminiLiveSessionManager, LiveCallbacks};
use acu_providers::openai_compat::probe_openai_endpoint;
use acu_providers::runner::{ComputerUseRunner, ConfirmCallback, RunOptions, RunnerEventCallback};
use acu_providers::video_stream::{luma_thumb_64x36, mean_abs_delta};
use approval::{dispatch_approval_channels, ApprovalSigner};
use workers::{call_remote_mcp_tool, list_workers_json, resolve_worker, ResolvedWorker};

/// Compute display-global pixel hit boxes `(ann_idx, x1, y1, x2, y2)` for clickable guide annotations.
pub fn annotation_hit_boxes(
    annotations: &[Value],
    display: &DisplayInfo,
) -> Vec<(usize, f64, f64, f64, f64)> {
    let w = display.logical_width.max(1) as f64;
    let h = display.logical_height.max(1) as f64;
    let ox = display.x as f64;
    let oy = display.y as f64;
    let mut boxes = Vec::new();

    for (idx, ann) in annotations.iter().enumerate() {
        let kind = ann.get("kind").and_then(Value::as_str).unwrap_or("");
        let nx = ann.get("x").and_then(Value::as_f64).unwrap_or(500.0);
        let ny = ann.get("y").and_then(Value::as_f64).unwrap_or(500.0);
        let nw = ann.get("width").and_then(Value::as_f64).unwrap_or(120.0);
        let nh = ann.get("height").and_then(Value::as_f64).unwrap_or(56.0);

        match kind {
            "highlight_box" => {
                let cx = ox + (nx / 1000.0) * w;
                let cy = oy + (ny / 1000.0) * h;
                let bw = ((nw / 1000.0) * w).max(24.0) + 48.0;
                let bh = ((nh / 1000.0) * h).max(24.0) + 48.0;
                boxes.push((idx, cx - bw / 2.0, cy - bh / 2.0, cx + bw / 2.0, cy + bh / 2.0));
            }
            "pulse_ring" => {
                let cx = ox + (nx / 1000.0) * w;
                let cy = oy + (ny / 1000.0) * h;
                let diam = ((nw / 1000.0) * w)
                    .min((nh / 1000.0) * h)
                    .max(48.0)
                    + 40.0;
                boxes.push((
                    idx,
                    cx - diam / 2.0,
                    cy - diam / 2.0,
                    cx + diam / 2.0,
                    cy + diam / 2.0,
                ));
            }
            "arrow" => {
                let tx = ann.get("to_x").or_else(|| ann.get("toX")).and_then(Value::as_f64).unwrap_or(nx);
                let ty = ann.get("to_y").or_else(|| ann.get("toY")).and_then(Value::as_f64).unwrap_or(ny);
                let cx = ox + (tx / 1000.0) * w;
                let cy = oy + (ty / 1000.0) * h;
                boxes.push((idx, cx - 28.0, cy - 28.0, cx + 28.0, cy + 28.0));
            }
            "step_badge" => {
                let cx = ox + (nx / 1000.0) * w;
                let cy = oy + (ny / 1000.0) * h;
                boxes.push((idx, cx - 24.0, cy - 24.0, cx + 24.0, cy + 24.0));
            }
            _ => {}
        }
    }
    boxes
}

#[derive(Debug, Clone, Default)]
struct GuideSession {
    active: bool,
    goal: String,
    display_id: String,
    model_tier: String,
    ttl_ms: u64,
    step: u32,
    summary: String,
    done: bool,
    auto_advance: bool,
    history: Vec<String>,
    active_annotations: Vec<Value>,
    watcher_gen: u64,
}

/// Timeout for the bidirectional `hud.prepareCleanCapture` clean-capture handshake.
pub const CLEAN_CAPTURE_HUD_TIMEOUT: Duration = Duration::from_millis(600);

/// Process-local lock serializing `umask(0o177)` around `UnixListener::bind`.
static UMASK_LOCK: Mutex<()> = Mutex::new(());

type ClientTx = mpsc::UnboundedSender<String>;
type HudRpcResult = std::result::Result<Value, String>;

struct PendingConfirmation {
    tx: oneshot::Sender<bool>,
    info: Value,
}

struct ActiveTask {
    runner: Arc<ComputerUseRunner>,
    handle: JoinHandle<TaskResult>,
    running: Arc<AtomicBool>,
}

struct DaemonInner {
    backend: Arc<dyn PlatformBackend>,
    socket_path: PathBuf,
    audit: Arc<AuditLogger>,
    audio: Arc<dyn AudioBackend>,
    settings: Arc<SettingsManager>,
    gatekeeper: SafetyGatekeeper,

    state: Mutex<SessionState>,
    last_reason: Mutex<String>,

    live_manager: Mutex<Option<Arc<GeminiLiveSessionManager>>>,

    clients: Mutex<HashMap<u64, ClientTx>>,
    hud_clients: Mutex<HashMap<u64, ClientTx>>,
    event_subscribers: Mutex<HashMap<u64, ClientTx>>,
    next_client_id: AtomicU64,

    hud_rpc_seq: AtomicU64,
    hud_rpc_waiters: Mutex<HashMap<String, oneshot::Sender<HudRpcResult>>>,

    active_task: Mutex<Option<ActiveTask>>,
    task_dispatch_lock: AsyncMutex<()>,

    guide_session: Mutex<GuideSession>,
    guide_watcher_task: Mutex<Option<JoinHandle<()>>>,

    pending_confirmations: Mutex<HashMap<String, PendingConfirmation>>,
    approval_signer: ApprovalSigner,

    lock_file: Mutex<Option<FileLock>>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

/// Manages desktop automation sessions, Live voice sessions, and bidirectional HUD JSON-RPC.
#[derive(Clone)]
pub struct AcuDaemon {
    inner: Arc<DaemonInner>,
}

impl AcuDaemon {
    pub fn new(
        backend: Arc<dyn PlatformBackend>,
        socket_path: PathBuf,
        audit: AuditLogger,
        audio: Arc<dyn AudioBackend>,
        settings: SettingsManager,
    ) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let inner = Arc::new(DaemonInner {
            backend,
            socket_path,
            audit: Arc::new(audit),
            audio,
            settings: Arc::new(settings),
            gatekeeper: SafetyGatekeeper::new(),
            state: Mutex::new(SessionState::Idle),
            last_reason: Mutex::new(String::new()),
            live_manager: Mutex::new(None),
            clients: Mutex::new(HashMap::new()),
            hud_clients: Mutex::new(HashMap::new()),
            event_subscribers: Mutex::new(HashMap::new()),
            next_client_id: AtomicU64::new(1),
            hud_rpc_seq: AtomicU64::new(0),
            hud_rpc_waiters: Mutex::new(HashMap::new()),
            active_task: Mutex::new(None),
            task_dispatch_lock: AsyncMutex::new(()),
            guide_session: Mutex::new(GuideSession::default()),
            guide_watcher_task: Mutex::new(None),
            pending_confirmations: Mutex::new(HashMap::new()),
            approval_signer: ApprovalSigner::new(),
            lock_file: Mutex::new(None),
            accept_task: Mutex::new(None),
            shutdown_tx,
            shutdown_rx,
        });

        let daemon = Self { inner };
        daemon.install_backend_hooks();
        daemon
    }

    pub fn with_live_manager(self, mgr: Arc<GeminiLiveSessionManager>) -> Self {
        *self.inner.live_manager.lock().unwrap() = Some(mgr);
        self
    }

    pub fn socket_path(&self) -> &Path {
        &self.inner.socket_path
    }

    pub fn state(&self) -> SessionState {
        *self.inner.state.lock().unwrap()
    }

    fn install_backend_hooks(&self) {
        let before_inner = self.inner.clone();
        let after_inner = self.inner.clone();
        let cursor_inner = self.inner.clone();
        let override_inner = self.inner.clone();

        let hooks = BackendHooks {
            before_clean_capture: Some(Arc::new(move || {
                let inner = before_inner.clone();
                Box::pin(async move {
                    inner.before_clean_capture().await;
                    Ok(())
                })
            })),
            after_clean_capture: Some(Arc::new(move || {
                let inner = after_inner.clone();
                Box::pin(async move {
                    inner.after_clean_capture().await;
                    Ok(())
                })
            })),
            on_cursor_event: Some(Arc::new(move |kind, x, y, intent| {
                let inner = cursor_inner.clone();
                Box::pin(async move {
                    let payload = json!({
                        "kind": kind,
                        "x": x,
                        "y": y,
                        "intent": intent,
                    });
                    inner.broadcast("hud.moveAgentCursor", &payload);
                    if kind == "click" || kind == "scroll" {
                        inner.broadcast("hud.showClickRipple", &payload);
                    }
                })
            })),
            on_override: Some(Arc::new(move |reason| {
                let inner = override_inner.clone();
                Box::pin(async move {
                    let _ = inner.emergency_stop(&reason).await;
                })
            })),
        };
        self.inner.backend.set_hooks(hooks);
    }

    // ------------------------------------------------------------------
    // Server Lifecycle & Transport
    // ------------------------------------------------------------------

    #[cfg(unix)]
    pub async fn start(&self) -> Result<()> {
        let lock_dir = self
            .inner
            .socket_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(get_lock_dir);
        ensure_private_dir(&lock_dir)?;

        let lock_name = format!(
            "{}.lock",
            self.inner
                .socket_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("daemon.sock")
        );
        let lock_path = lock_dir.join(lock_name);
        let lock = FileLock::acquire(&lock_path, true).with_context(|| {
            format!(
                "Another acu-daemon instance is already running on {}",
                self.inner.socket_path.display()
            )
        })?;
        *self.inner.lock_file.lock().unwrap() = Some(lock);

        if let Ok(_meta) = std::fs::symlink_metadata(&self.inner.socket_path) {
            let _ = std::fs::remove_file(&self.inner.socket_path);
        }

        // Set restrictive umask before bind() so the UNIX socket is created 0600
        // atomically with zero TOCTOU window between bind() and chmod().
        let listener = {
            let _umask_guard = UMASK_LOCK.lock().unwrap();
            let old_umask = unsafe { libc::umask(0o177) };
            let bind_res = tokio::net::UnixListener::bind(&self.inner.socket_path);
            unsafe { libc::umask(old_umask) };
            bind_res.with_context(|| {
                format!(
                    "binding UNIX socket {}",
                    self.inner.socket_path.display()
                )
            })?
        };
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                &self.inner.socket_path,
                std::fs::Permissions::from_mode(0o600),
            )?;
        }

        let _ = self.inner.shutdown_tx.send(false);
        let inner = self.inner.clone();
        let mut shutdown_rx = self.inner.shutdown_rx.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _addr)) => {
                                let c_inner = inner.clone();
                                tokio::spawn(async move {
                                    let (read_half, write_half) = stream.into_split();
                                    c_inner.handle_client_stream(read_half, write_half).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                        }
                    }
                }
            }
        });
        *self.inner.accept_task.lock().unwrap() = Some(handle);
        if !self.inner.settings.get_gemini_api_key().is_empty()
            || resolve_api_key(None, None, true).0.is_some()
        {
            tokio::spawn(async move {
                prewarm_gemini_tls(DEFAULT_INTERACTIONS_BASE_URL).await;
            });
        }
        Ok(())
    }

    #[cfg(windows)]
    pub async fn start(&self) -> Result<()> {
        use tokio::net::windows::named_pipe::ServerOptions;

        let lock_dir = get_lock_dir();
        ensure_private_dir(&lock_dir)?;
        let lock_path = lock_dir.join("daemon.lock");
        let lock = FileLock::acquire(&lock_path, true).with_context(|| {
            format!(
                "Another acu-daemon instance is already running on {}",
                self.inner.socket_path.display()
            )
        })?;
        *self.inner.lock_file.lock().unwrap() = Some(lock);

        let pipe_name = acu_proto::config::normalize_windows_pipe_name(&self.inner.socket_path);
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
            .with_context(|| format!("creating Windows named pipe {pipe_name}"))?;

        let _ = self.inner.shutdown_tx.send(false);
        let inner = self.inner.clone();
        let mut shutdown_rx = self.inner.shutdown_rx.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    connected = server.connect() => {
                        match connected {
                            Ok(()) => {
                                let connected_server = server;
                                server = match ServerOptions::new().create(&pipe_name) {
                                    Ok(next) => next,
                                    Err(_) => {
                                        tokio::time::sleep(Duration::from_millis(20)).await;
                                        match ServerOptions::new().create(&pipe_name) {
                                            Ok(next) => next,
                                            Err(_) => break,
                                        }
                                    }
                                };
                                let c_inner = inner.clone();
                                tokio::spawn(async move {
                                    let (read_half, write_half) = tokio::io::split(connected_server);
                                    c_inner.handle_client_stream(read_half, write_half).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                        }
                    }
                }
            }
        });
        *self.inner.accept_task.lock().unwrap() = Some(handle);
        if !self.inner.settings.get_gemini_api_key().is_empty()
            || resolve_api_key(None, None, true).0.is_some()
        {
            tokio::spawn(async move {
                prewarm_gemini_tls(DEFAULT_INTERACTIONS_BASE_URL).await;
            });
        }
        Ok(())
    }

    pub async fn stop(&self) -> Result<()> {
        let live_opt = self.inner.live_manager.lock().unwrap().clone();
        if let Some(mgr) = live_opt {
            if mgr.is_active() {
                let _ = mgr.stop().await;
            }
        }

        let _ = self.inner.emergency_stop("DAEMON_SHUTDOWN").await;
        self.inner.abort_guide_watcher();
        let _ = self.inner.shutdown_tx.send(true);

        let accept = self.inner.accept_task.lock().unwrap().take();
        if let Some(h) = accept {
            h.abort();
            let _ = h.await;
        }

        self.inner.clients.lock().unwrap().clear();
        self.inner.hud_clients.lock().unwrap().clear();
        self.inner.hud_rpc_waiters.lock().unwrap().clear();

        #[cfg(unix)]
        if self.inner.socket_path.exists() {
            let _ = std::fs::remove_file(&self.inner.socket_path);
        }

        self.inner.lock_file.lock().unwrap().take();
        Ok(())
    }

    pub async fn serve_forever(&self) -> Result<()> {
        self.start().await?;
        println!("[acu-daemon] Listening on {}", self.inner.socket_path.display());

        let mut shutdown_rx = self.inner.shutdown_rx.clone();
        wait_for_shutdown_signal(&mut shutdown_rx).await;

        self.stop().await
    }
}

#[cfg(unix)]
async fn wait_for_shutdown_signal(shutdown_rx: &mut watch::Receiver<bool>) {
    use tokio::signal::unix::{signal, SignalKind};
    let mut sigint = signal(SignalKind::interrupt()).ok();
    let mut sigterm = signal(SignalKind::terminate()).ok();

    tokio::select! {
        _ = async {
            if let Some(ref mut s) = sigint {
                s.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
        _ = async {
            if let Some(ref mut s) = sigterm {
                s.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
        _ = async {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        } => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal(shutdown_rx: &mut watch::Receiver<bool>) {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        } => {}
    }
}

/// Convenience entrypoint used by both `acu-daemon` binary and `acu daemon`.
pub async fn serve_forever() -> Result<()> {
    let backend = acu_hal::create_backend();
    let audio = acu_hal::create_audio_backend();
    let audit = AuditLogger::new(None)?;
    let settings = SettingsManager::new(None);
    let socket_path = get_socket_path();
    let daemon = AcuDaemon::new(backend, socket_path, audit, audio, settings);
    daemon.serve_forever().await
}

impl DaemonInner {
    fn set_state(&self, st: SessionState, reason: &str) {
        *self.state.lock().unwrap() = st;
        *self.last_reason.lock().unwrap() = reason.to_string();
    }

    fn current_state_pair(&self) -> (SessionState, String) {
        (
            *self.state.lock().unwrap(),
            self.last_reason.lock().unwrap().clone(),
        )
    }

    fn is_task_running(&self) -> bool {
        self.active_task
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| t.running.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    fn hud_client_count(&self) -> usize {
        self.hud_clients.lock().unwrap().len()
    }

    fn live_state_snapshot(&self) -> LiveStateSnapshot {
        self.live_manager
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| m.get_state())
            .unwrap_or_default()
    }

    fn status_dict(&self) -> Value {
        let (st, reason) = self.current_state_pair();
        let (pending_ids, details): (Vec<String>, Vec<Value>) = {
            let map = self.pending_confirmations.lock().unwrap();
            (
                map.keys().cloned().collect(),
                map.values().map(|p| p.info.clone()).collect(),
            )
        };
        json!({
            "state": st.as_str(),
            "reason": reason,
            "task_running": self.is_task_running(),
            "pending_confirmations": pending_ids,
            "confirmation_details": details,
            "hud_clients": self.hud_client_count(),
            "live": self.live_state_snapshot(),
        })
    }

    fn broadcast(&self, method: &str, params: &Value) {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let Ok(encoded) = serde_json::to_string(&msg) else {
            return;
        };
        let mut dead = Vec::new();
        {
            let huds = self.hud_clients.lock().unwrap();
            for (cid, tx) in huds.iter() {
                if tx.send(encoded.clone()).is_err() {
                    dead.push(*cid);
                }
            }
        }
        if !dead.is_empty() {
            let mut huds = self.hud_clients.lock().unwrap();
            let mut clients = self.clients.lock().unwrap();
            for cid in dead {
                huds.remove(&cid);
                clients.remove(&cid);
            }
        }
    }

    fn send_to_client(tx: &ClientTx, msg: &Value) -> bool {
        if let Ok(encoded) = serde_json::to_string(msg) {
            tx.send(encoded).is_ok()
        } else {
            false
        }
    }

    async fn send_hud_request(
        &self,
        tx: ClientTx,
        method: &str,
        params: Value,
        timeout_dur: Duration,
    ) -> Result<Value> {
        let seq = self.hud_rpc_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let req_id = format!("srv-{seq}");
        let (resp_tx, resp_rx) = oneshot::channel();
        self.hud_rpc_waiters
            .lock()
            .unwrap()
            .insert(req_id.clone(), resp_tx);

        let req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        if !Self::send_to_client(&tx, &req) {
            self.hud_rpc_waiters.lock().unwrap().remove(&req_id);
            bail!("HUD client channel closed");
        }

        let res = tokio::time::timeout(timeout_dur, resp_rx).await;
        self.hud_rpc_waiters.lock().unwrap().remove(&req_id);

        match res {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(emsg))) => bail!("{emsg}"),
            Ok(Err(_)) => bail!("HUD RPC waiter cancelled"),
            Err(_) => bail!("Timed out waiting for HUD response to {method}"),
        }
    }

    async fn before_clean_capture(self: &Arc<Self>) {
        let targets: Vec<ClientTx> = self.hud_clients.lock().unwrap().values().cloned().collect();
        if targets.is_empty() {
            return;
        }
        let mut set = JoinSet::new();
        for tx in targets {
            let inner = self.clone();
            set.spawn(async move {
                let _ = inner
                    .send_hud_request(tx, "hud.prepareCleanCapture", json!({}), CLEAN_CAPTURE_HUD_TIMEOUT)
                    .await;
            });
        }
        while set.join_next().await.is_some() {}
    }

    async fn after_clean_capture(&self) {
        if self.hud_client_count() > 0 {
            self.broadcast("hud.restoreAfterCapture", &json!({}));
        }
    }

    fn get_live_manager(self: &Arc<Self>) -> Arc<GeminiLiveSessionManager> {
        let mut guard = self.live_manager.lock().unwrap();
        if let Some(mgr) = guard.as_ref() {
            return mgr.clone();
        }
        let d_inner = self.clone();
        let a_inner = self.clone();
        let s_inner = self.clone();
        let q_inner = self.clone();
        let st_inner = self.clone();
        let r_inner = self.clone();

        let callbacks = LiveCallbacks {
            on_dispatch_goal: Some(Arc::new(move |goal, mode, model_tier| {
                let inner = d_inner.clone();
                Box::pin(async move { inner.live_dispatch_goal(goal, mode, model_tier).await })
            })),
            on_annotate: Some(Arc::new(move |params| {
                let inner = a_inner.clone();
                Box::pin(async move {
                    let annotations = params
                        .get("annotations")
                        .cloned()
                        .unwrap_or_else(|| json!([]));
                    let count = annotations.as_array().map(|a| a.len()).unwrap_or(0);
                    let payload = json!({
                        "annotations": annotations,
                        "clear_existing": params.get("clear_existing").and_then(Value::as_bool).unwrap_or(true),
                        "ttl_ms": params.get("ttl_ms").and_then(Value::as_u64).unwrap_or(15000),
                    });
                    inner.broadcast("hud.setAnnotations", &payload);
                    json!({ "status": "ok", "count": count })
                })
            })),
            on_stop_goal: Some(Arc::new(move |reason| {
                let inner = s_inner.clone();
                Box::pin(async move { inner.emergency_stop(&reason).await })
            })),
            on_quick_action: Some(Arc::new(move |action, args| {
                let inner = q_inner.clone();
                Box::pin(async move {
                    inner
                        .rpc_step_action(&json!({
                            "action": action,
                            "args": args,
                            "display": "focused",
                        }))
                        .await
                        .unwrap_or_else(|e| json!({ "executed": false, "error": e.to_string() }))
                })
            })),
            on_barge_in: Some(Arc::new(|| Box::pin(async {}))),
            on_live_state: Some(Arc::new(move |state| {
                let inner = st_inner.clone();
                Box::pin(async move {
                    if let Ok(v) = serde_json::to_value(state) {
                        inner.broadcast("hud.setLiveState", &v);
                    }
                })
            })),
            is_task_running: Some(Arc::new(move || r_inner.is_task_running())),
        };

        let mgr = Arc::new(GeminiLiveSessionManager::new(
            self.backend.clone(),
            self.audio.clone(),
            self.settings.get_live_model(),
            callbacks,
        ));
        *guard = Some(mgr.clone());
        mgr
    }

    async fn abort_active_task(&self, reason: &str) {
        let taken = self.active_task.lock().unwrap().take();
        if let Some(ref task) = taken {
            task.runner.request_abort(reason);
        }
        let _ = self.backend.release_all_inputs().await;
        if let Some(task) = taken {
            let _ = tokio::time::timeout(Duration::from_millis(1500), task.handle).await;
        }
    }

    fn guide_state_payload(&self) -> Value {
        let g = self.guide_session.lock().unwrap();
        json!({
            "active": g.active,
            "goal": g.goal,
            "step": g.step,
            "summary": g.summary,
            "done": g.done,
            "auto_advance": g.auto_advance,
        })
    }

    fn broadcast_guide_state(&self) {
        let payload = self.guide_state_payload();
        self.broadcast("hud.setGuideState", &payload);
    }

    fn abort_guide_watcher(&self) {
        if let Some(h) = self.guide_watcher_task.lock().unwrap().take() {
            h.abort();
        }
    }

    fn clear_guide_session(&self, clear_hud_annotations: bool) {
        {
            let mut g = self.guide_session.lock().unwrap();
            g.active = false;
            g.summary.clear();
            g.done = false;
            g.history.clear();
            g.active_annotations.clear();
            g.watcher_gen = g.watcher_gen.wrapping_add(1);
        }
        self.abort_guide_watcher();
        self.broadcast_guide_state();
        if clear_hud_annotations {
            self.broadcast("hud.clearAnnotations", &json!({}));
        }
    }

    fn spawn_guide_target_watcher(self: &Arc<Self>, display_name: String) {
        let (watcher_gen, ttl_ms) = {
            let mut g = self.guide_session.lock().unwrap();
            if !g.active || g.active_annotations.is_empty() {
                return;
            }
            g.watcher_gen = g.watcher_gen.wrapping_add(1);
            (g.watcher_gen, g.ttl_ms)
        };
        self.abort_guide_watcher();

        let inner = self.clone();
        let handle = tokio::spawn(async move {
            let Ok(display) = inner.backend.resolve_display(&display_name).await else {
                return;
            };
            let mut engaged: Option<(usize, ActiveWindowInfo, Option<Vec<u8>>, Instant)> = None;
            let mut last_frame_check = Instant::now();

            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;

                let (still_active, annotations) = {
                    let g = inner.guide_session.lock().unwrap();
                    if !g.active || g.watcher_gen != watcher_gen {
                        return;
                    }
                    (g.active, g.active_annotations.clone())
                };
                if !still_active || annotations.is_empty() || inner.is_task_running() {
                    continue;
                }

                let boxes = annotation_hit_boxes(&annotations, &display);
                if boxes.is_empty() {
                    return;
                }

                let Ok((cx, cy)) = inner.backend.get_cursor_pos().await else {
                    continue;
                };
                let cur_win = inner.backend.get_active_window().await.unwrap_or_default();

                let hovered = boxes
                    .iter()
                    .find(|&&(_, x1, y1, x2, y2)| cx >= x1 && cx <= x2 && cy >= y1 && cy <= y2)
                    .map(|&(idx, _, _, _, _)| idx);

                if let Some(ann_idx) = hovered {
                    if engaged.as_ref().map(|e| e.0) != Some(ann_idx) {
                        let base_thumb = inner
                            .backend
                            .capture_frame(&display.name, 320, "jpeg", 60, false)
                            .await
                            .ok()
                            .and_then(|f| luma_thumb_64x36(&f.data));
                        engaged = Some((ann_idx, cur_win.clone(), base_thumb, Instant::now()));
                        last_frame_check = Instant::now();
                        continue;
                    }
                }

                if let Some((eng_idx, ref eng_win, ref base_thumb, eng_at)) = engaged {
                    if hovered.is_none() && eng_at.elapsed() > Duration::from_millis(1500) {
                        engaged = None;
                        continue;
                    }

                    let win_changed = (!eng_win.address.is_empty() && cur_win.address != eng_win.address)
                        || (!eng_win.title.is_empty() && cur_win.title != eng_win.title);

                    let mut screen_changed = false;
                    if !win_changed && last_frame_check.elapsed() >= Duration::from_millis(350) {
                        last_frame_check = Instant::now();
                        if let Some(base) = base_thumb {
                            if let Ok(frame) = inner
                                .backend
                                .capture_frame(&display.name, 320, "jpeg", 60, false)
                                .await
                            {
                                if let Some(now_thumb) = luma_thumb_64x36(&frame.data) {
                                    if mean_abs_delta(base, &now_thumb) >= 5.0 {
                                        screen_changed = true;
                                    }
                                }
                            }
                        }
                    }

                    if win_changed || screen_changed {
                        engaged = None;
                        let (next_anns, should_auto_advance) = {
                            let mut g = inner.guide_session.lock().unwrap();
                            if !g.active || g.watcher_gen != watcher_gen {
                                return;
                            }
                            if win_changed {
                                g.active_annotations.clear();
                            } else if eng_idx < g.active_annotations.len() {
                                g.active_annotations.remove(eng_idx);
                            }
                            let remaining_clickable =
                                annotation_hit_boxes(&g.active_annotations, &display).len();
                            if remaining_clickable == 0 {
                                g.active_annotations.clear();
                            }
                            let advance = g.auto_advance
                                && !g.done
                                && (win_changed || remaining_clickable == 0);
                            (g.active_annotations.clone(), advance)
                        };

                        if next_anns.is_empty() {
                            inner.broadcast("hud.clearAnnotations", &json!({}));
                        } else {
                            inner.broadcast(
                                "hud.setAnnotations",
                                &json!({
                                    "annotations": next_anns,
                                    "clear_existing": true,
                                    "ttl_ms": ttl_ms,
                                }),
                            );
                        }

                        if should_auto_advance {
                            tokio::time::sleep(Duration::from_millis(350)).await;
                            let _ = inner.run_guide_next_step(false).await;
                            return;
                        }
                        if next_anns.is_empty() {
                            return;
                        }
                    }
                }
            }
        });
        *self.guide_watcher_task.lock().unwrap() = Some(handle);
    }

    async fn run_guide_next_step(self: &Arc<Self>, wait: bool) -> Result<Value> {
        let (goal, step, history, display_id, model_tier, ttl_ms) = {
            let mut g = self.guide_session.lock().unwrap();
            if !g.active || g.goal.trim().is_empty() {
                bail!("No active Guide session.");
            }
            g.step += 1;
            g.done = false;
            g.summary = "Checking next step...".to_string();
            g.active_annotations.clear();
            g.watcher_gen = g.watcher_gen.wrapping_add(1);
            (
                g.goal.clone(),
                g.step,
                g.history.clone(),
                if g.display_id.is_empty() {
                    "focused".to_string()
                } else {
                    g.display_id.clone()
                },
                if g.model_tier.is_empty() {
                    "fast".to_string()
                } else {
                    g.model_tier.clone()
                },
                if g.ttl_ms == 0 { 20000 } else { g.ttl_ms },
            )
        };
        self.abort_guide_watcher();
        self.broadcast("hud.clearAnnotations", &json!({}));
        self.broadcast_guide_state();

        let prompt = if history.is_empty() {
            goal
        } else {
            format!(
                "Overall goal: {goal}\nPrevious steps completed:\n{}\nNow inspect the current screen and highlight ONLY the next immediate step (step {step}). Set done=true if the goal is now complete.",
                history.join("\n")
            )
        };

        let opts = RunOptions {
            mode: "guide".to_string(),
            model_tier_or_id: model_tier,
            display_id,
            virtual_desktop: false,
            max_steps: 25,
            ttl_ms,
            allow_fallback: true,
            enable_prompt_injection_detection: true,
            record_session: None,
        };

        let runner = self.build_runner();
        if wait {
            let res = runner.execute(&prompt, opts).await;
            return Ok(serde_json::to_value(res)?);
        }

        let running = Arc::new(AtomicBool::new(true));
        let r_flag = running.clone();
        let r_clone = runner.clone();
        let handle = tokio::spawn(async move {
            let res = r_clone.execute(&prompt, opts).await;
            r_flag.store(false, Ordering::SeqCst);
            res
        });
        *self.active_task.lock().unwrap() = Some(ActiveTask {
            runner,
            handle,
            running,
        });
        Ok(json!({ "started": true, "mode": "guide", "step": step }))
    }

    async fn emergency_stop(&self, reason: &str) -> Value {
        self.set_state(SessionState::PausedByUser, reason);
        self.abort_guide_watcher();
        let confirmations: Vec<PendingConfirmation> = self
            .pending_confirmations
            .lock()
            .unwrap()
            .drain()
            .map(|(_, v)| v)
            .collect();
        for pending in confirmations {
            let _ = pending.tx.send(false);
        }

        let taken = self.active_task.lock().unwrap().take();
        if let Some(ref task) = taken {
            task.runner.request_abort(reason);
        }
        let _ = self.backend.release_all_inputs().await;
        if let Some(task) = taken {
            let _ = tokio::time::timeout(Duration::from_millis(1000), task.handle).await;
        }

        self.broadcast(
            "hud.setState",
            &json!({ "state": SessionState::PausedByUser.as_str(), "reason": reason }),
        );
        json!({
            "stopped": true,
            "state": SessionState::PausedByUser.as_str(),
            "reason": reason,
        })
    }

    fn broadcast_event(&self, method: &str, params: &Value) {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let Ok(encoded) = serde_json::to_string(&msg) else {
            return;
        };
        let mut dead = Vec::new();
        {
            let subs = self.event_subscribers.lock().unwrap();
            for (cid, tx) in subs.iter() {
                if tx.send(encoded.clone()).is_err() {
                    dead.push(*cid);
                }
            }
        }
        if !dead.is_empty() {
            let mut subs = self.event_subscribers.lock().unwrap();
            for cid in dead {
                subs.remove(&cid);
            }
        }
    }

    fn has_approval_sink(&self) -> bool {
        if self.hud_client_count() > 0 {
            return true;
        }
        if !self.event_subscribers.lock().unwrap().is_empty() {
            return true;
        }
        self.settings
            .get_approvals_config()
            .channels
            .iter()
            .any(|c| c.enabled)
    }

    fn resolve_pending_confirmation(&self, req_id: &str, approved: bool) -> bool {
        let pending = self.pending_confirmations.lock().unwrap().remove(req_id);
        if let Some(p) = pending {
            let _ = p.tx.send(approved);
            true
        } else {
            false
        }
    }

    async fn request_confirmation(self: &Arc<Self>, req: ConfirmationRequest) -> bool {
        let (tx, rx) = oneshot::channel();
        let approvals_cfg = self.settings.get_approvals_config();
        let timeout_dur = Duration::from_secs(approvals_cfg.timeout_s.clamp(10, 600));
        let info = json!({
            "request_id": req.request_id,
            "action": req.action,
            "intent": req.intent,
            "reason": req.reason,
            "category": req.category,
            "timeout_s": approvals_cfg.timeout_s,
        });
        let req_id = req.request_id.clone();
        self.pending_confirmations
            .lock()
            .unwrap()
            .insert(req_id.clone(), PendingConfirmation { tx, info: info.clone() });

        // Fan out simultaneously to local HUD, remote MCP SSE subscribers, and webhooks.
        self.broadcast("hud.requestConfirmation", &info);
        self.broadcast_event("event.confirmationRequired", &info);
        if approvals_cfg.channels.iter().any(|c| c.enabled) {
            let inner = self.clone();
            let req_c = req.clone();
            tokio::spawn(async move {
                let _ = dispatch_approval_channels(
                    &req_c,
                    &approvals_cfg,
                    &inner.approval_signer,
                    &inner.audit,
                )
                .await;
            });
        }

        // Fail closed (deny) if nobody responds before timeout.
        let approved = match tokio::time::timeout(timeout_dur, rx).await {
            Ok(Ok(val)) => val,
            _ => false,
        };
        self.pending_confirmations.lock().unwrap().remove(&req_id);
        let _ = self.audit.log(
            "confirmation_resolved",
            &json!({ "request_id": req_id, "approved": approved }),
            false,
        );
        approved
    }

    fn build_runner(self: &Arc<Self>) -> Arc<ComputerUseRunner> {
        let c_inner = self.clone();
        let confirm_cb: ConfirmCallback = Arc::new(move |req: ConfirmationRequest| {
            let inner = c_inner.clone();
            Box::pin(async move { inner.request_confirmation(req).await })
        });
        let e_inner = self.clone();
        let on_event: RunnerEventCallback = Arc::new(move |event: String, payload: Value| {
            let inner = e_inner.clone();
            Box::pin(async move {
                match event.as_str() {
                    "state" => {
                        if let Some(st_str) = payload.get("state").and_then(Value::as_str) {
                            if let Ok(st) = serde_json::from_value::<SessionState>(Value::String(
                                st_str.to_string(),
                            )) {
                                let reason = payload
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                inner.set_state(st, reason);
                            }
                        }
                        inner.broadcast("hud.setState", &payload);
                    }
                    "guide_state" => {
                        let summary = payload
                            .get("summary")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let done = payload
                            .get("done")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let anns = payload
                            .get("annotations")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let disp = payload
                            .get("display")
                            .and_then(Value::as_str)
                            .unwrap_or("focused")
                            .to_string();
                        let should_watch = {
                            let mut g = inner.guide_session.lock().unwrap();
                            if g.active {
                                g.summary = summary.clone();
                                g.done = done;
                                g.active_annotations = anns;
                                if !summary.is_empty() {
                                    let step = g.step;
                                    g.history.push(format!("Step {step}: {summary}"));
                                    if g.history.len() > 8 {
                                        let drop_n = g.history.len() - 8;
                                        g.history.drain(0..drop_n);
                                    }
                                }
                                !g.active_annotations.is_empty()
                            } else {
                                false
                            }
                        };
                        inner.broadcast_guide_state();
                        if should_watch {
                            inner.spawn_guide_target_watcher(disp);
                        }
                    }
                    "intent" => inner.broadcast("hud.intent", &payload),
                    "annotations" => inner.broadcast("hud.setAnnotations", &payload),
                    "fallback" => inner.broadcast("hud.fallback", &payload),
                    _ => {}
                }
            })
        });
        Arc::new(ComputerUseRunner::new(
            self.backend.clone(),
            self.audit.clone(),
            self.settings.clone(),
            Some(confirm_cb),
            Some(on_event),
        ))
    }

    async fn live_dispatch_goal(
        self: &Arc<Self>,
        goal: String,
        mode: String,
        model_tier: String,
    ) -> Value {
        let trimmed = goal.trim().to_string();
        if trimmed.is_empty() {
            return json!({ "status": "error", "error": "Empty goal" });
        }
        let handle = {
            let _guard = self.task_dispatch_lock.lock().await;
            if self.is_task_running() {
                self.abort_active_task("VOICE_REDIRECT").await;
            }
            let runner = self.build_runner();
            let running = Arc::new(AtomicBool::new(true));
            let r_flag = running.clone();
            let r_clone = runner.clone();
            let opts = RunOptions {
                mode: if mode.trim().eq_ignore_ascii_case("guide") {
                    "guide".to_string()
                } else {
                    "execute".to_string()
                },
                model_tier_or_id: if model_tier.is_empty() {
                    "fast".to_string()
                } else {
                    model_tier
                },
                display_id: "focused".to_string(),
                virtual_desktop: false,
                max_steps: 25,
                ttl_ms: 20000,
                allow_fallback: true,
                enable_prompt_injection_detection: true,
                record_session: None,
            };
            let (tx, rx) = oneshot::channel();
            let h = tokio::spawn(async move {
                let res = r_clone.execute(&trimmed, opts).await;
                r_flag.store(false, Ordering::SeqCst);
                let _ = tx.send(res.clone());
                res
            });
            *self.active_task.lock().unwrap() = Some(ActiveTask {
                runner,
                handle: h,
                running,
            });
            rx
        };

        match handle.await {
            Ok(res) => {
                self.active_task.lock().unwrap().take();
                serde_json::to_value(res).unwrap_or_else(|_| json!({ "status": "error" }))
            }
            Err(_) => {
                self.active_task.lock().unwrap().take();
                json!({ "status": "paused_by_user", "summary": "Task interrupted." })
            }
        }
    }

    // ------------------------------------------------------------------
    // RPC Handlers (All 29 core.* methods)
    // ------------------------------------------------------------------

    async fn encode_preview(&self, params: &Value) -> Result<Value> {
        let display_id = params
            .get("display")
            .and_then(Value::as_str)
            .unwrap_or("focused");
        let max_long_edge = params
            .get("max_long_edge")
            .and_then(Value::as_i64)
            .unwrap_or(960)
            .clamp(160, 2560) as u32;
        let jpeg_quality = params
            .get("jpeg_quality")
            .and_then(Value::as_i64)
            .unwrap_or(72)
            .clamp(30, 95) as u8;
        let clean = params
            .get("clean")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let frame = self
            .backend
            .capture_frame(display_id, max_long_edge, "jpeg", jpeg_quality, clean)
            .await?;
        let mime = if frame.mime_type.is_empty() {
            "image/jpeg".to_string()
        } else {
            frame.mime_type
        };
        Ok(json!({
            "display": frame.display,
            "width": frame.width,
            "height": frame.height,
            "mime_type": mime,
            "data_base64": BASE64.encode(&frame.data),
        }))
    }

    async fn rpc_step_action(self: &Arc<Self>, params: &Value) -> Result<Value> {
        let action = params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if action.is_empty() {
            bail!("Missing required 'action'.");
        }
        let args = params
            .get("args")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let display_id = params
            .get("display")
            .and_then(Value::as_str)
            .unwrap_or("focused");

        let active_window = self.backend.get_active_window().await.ok();
        let (is_sensitive, _) = self.gatekeeper.is_sensitive_window(active_window.as_ref());
        let verdict = self
            .gatekeeper
            .evaluate(&action, &args, active_window.as_ref());
        let intent = args
            .get("intent")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&action)
            .to_string();

        if verdict.action == "yield" || verdict.action == "block" {
            let _ = self.audit.log(
                "step_action_blocked",
                &json!({
                    "action": action,
                    "intent": intent,
                    "args": args,
                    "verdict": verdict.action,
                    "category": verdict.category,
                    "reason": verdict.reason,
                }),
                is_sensitive,
            );
            return Ok(json!({
                "executed": false,
                "verdict": verdict.action,
                "category": verdict.category,
                "reason": verdict.reason,
            }));
        }

        if verdict.action == "confirm" {
            if !self.has_approval_sink() {
                return Ok(json!({
                    "executed": false,
                    "verdict": "confirm_required",
                    "category": verdict.category,
                    "reason": verdict.reason,
                }));
            }
            let req = ConfirmationRequest {
                request_id: Uuid::new_v4().to_string(),
                action: action.clone(),
                intent: intent.clone(),
                reason: verdict.reason.clone(),
                category: verdict.category.clone(),
                arguments: args.clone(),
            };
            if !self.request_confirmation(req).await {
                return Ok(json!({
                    "executed": false,
                    "verdict": "denied",
                    "category": verdict.category,
                    "reason": verdict.reason,
                }));
            }
        }

        let disp = self.backend.resolve_display(display_id).await?;
        let receipt = self.backend.actuate(&action, &args, &disp).await?;
        let _ = self.audit.log(
            "step_action",
            &json!({
                "action": action,
                "intent": intent,
                "args": args,
                "executed": receipt.executed,
                "display": disp.name,
            }),
            is_sensitive,
        );
        Ok(json!({
            "executed": receipt.executed,
            "verdict": "allow",
            "receipt": receipt,
        }))
    }

    async fn run_or_submit_prompt(
        self: &Arc<Self>,
        params: &Value,
        allow_live_route: bool,
    ) -> Result<Value> {
        let goal = params
            .get("goal")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if goal.is_empty() {
            bail!("Missing required 'goal'.");
        }
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("execute")
            .trim()
            .to_ascii_lowercase();
        let wait = params.get("wait").and_then(Value::as_bool).unwrap_or(true);
        let route_live = params
            .get("route_live")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        if allow_live_route && route_live && !wait {
            let live_opt = self.live_manager.lock().unwrap().clone();
            if let Some(mgr) = live_opt {
                if mgr.is_active() {
                    let routed_text = if mode == "guide" {
                        format!("[Guide mode — annotate visually, do not move or click] {goal}")
                    } else {
                        goal
                    };
                    let live_state = mgr.send_text(&routed_text).await?;
                    return Ok(json!({
                        "routed_to_live": true,
                        "mode": mode,
                        "live": live_state,
                    }));
                }
            }
        }

        if self.is_task_running() {
            if params
                .get("replace_existing")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                self.abort_active_task("TASK_REPLACED").await;
            } else {
                bail!("A task is already running; pause or stop it first.");
            }
        }

        let target_opt = params
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let virtual_req = params
            .get("virtual_desktop")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if mode != "guide" && (target_opt.is_some() || (virtual_req && self.backend.platform_name() != "Hyprland")) {
            let resolved = resolve_worker(
                &self.settings,
                target_opt,
                virtual_req,
                self.backend.platform_name(),
            )?;
            match resolved {
                ResolvedWorker::RemoteMcp(cfg) => {
                    let remote_args = json!({
                        "goal": goal,
                        "model_tier": params.get("model").and_then(Value::as_str).unwrap_or("fast"),
                        "display_id": params.get("display").and_then(Value::as_str).unwrap_or("focused"),
                        "max_steps": params.get("max_steps").and_then(Value::as_u64).unwrap_or(25),
                        "wait": true,
                    });
                    return call_remote_mcp_tool(
                        &cfg.url,
                        &cfg.token,
                        "acu_execute_task",
                        &remote_args,
                        120.0,
                    )
                    .await;
                }
                ResolvedWorker::WindowsSandbox(cfg_opt) => {
                    if let Some(cfg) = cfg_opt {
                        if !cfg.url.is_empty() {
                            let remote_args = json!({
                                "goal": goal,
                                "model_tier": params.get("model").and_then(Value::as_str).unwrap_or("fast"),
                                "max_steps": params.get("max_steps").and_then(Value::as_u64).unwrap_or(25),
                                "wait": true,
                            });
                            return call_remote_mcp_tool(
                                &cfg.url,
                                &cfg.token,
                                "acu_execute_task",
                                &remote_args,
                                120.0,
                            )
                            .await;
                        }
                    }
                    bail!("Windows Sandbox worker requires a running `.wsb` sandbox URL in settings.workers (use `acu_hal::windows_sandbox::build_wsb_manifest` or `packaging/windows/setup-hyperv-worker.ps1`).");
                }
                ResolvedWorker::HyprlandVirtual | ResolvedWorker::Local => {}
            }
        }

        let default_tier = "fast";
        let opts = RunOptions {
            mode: mode.clone(),
            model_tier_or_id: params
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(default_tier)
                .to_string(),
            display_id: params
                .get("display")
                .and_then(Value::as_str)
                .unwrap_or("focused")
                .to_string(),
            virtual_desktop: params
                .get("virtual_desktop")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            max_steps: params
                .get("max_steps")
                .and_then(Value::as_u64)
                .unwrap_or(25) as usize,
            ttl_ms: params
                .get("ttl_ms")
                .and_then(Value::as_u64)
                .unwrap_or(20000),
            allow_fallback: params
                .get("allow_fallback")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            enable_prompt_injection_detection: params
                .get("enable_prompt_injection_detection")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            record_session: params
                .get("record_session")
                .and_then(Value::as_str)
                .map(ToString::to_string),
        };

        if mode == "guide" {
            {
                let mut g = self.guide_session.lock().unwrap();
                let keep_auto = g.auto_advance;
                g.active = true;
                g.goal = goal.clone();
                g.display_id = opts.display_id.clone();
                g.model_tier = opts.model_tier_or_id.clone();
                g.ttl_ms = opts.ttl_ms;
                g.step = 1;
                g.summary = "Analyzing screen...".to_string();
                g.done = false;
                g.auto_advance = keep_auto;
                g.history.clear();
                g.active_annotations.clear();
                g.watcher_gen = g.watcher_gen.wrapping_add(1);
            }
            self.abort_guide_watcher();
            self.broadcast_guide_state();
        } else {
            self.clear_guide_session(false);
        }

        let runner = self.build_runner();
        if wait {
            let res = runner.execute(&goal, opts).await;
            return Ok(serde_json::to_value(res)?);
        }

        let running = Arc::new(AtomicBool::new(true));
        let r_flag = running.clone();
        let r_clone = runner.clone();
        let handle = tokio::spawn(async move {
            let res = r_clone.execute(&goal, opts).await;
            r_flag.store(false, Ordering::SeqCst);
            res
        });
        *self.active_task.lock().unwrap() = Some(ActiveTask {
            runner,
            handle,
            running,
        });
        Ok(json!({ "started": true, "mode": mode }))
    }

    async fn rpc_test_endpoint(&self, params: &Value) -> Value {
        let provider = params
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("openai")
            .trim()
            .to_ascii_lowercase();

        if provider == "gemini" {
            let supplied_key = params
                .get("api_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let stored_key = self.settings.get_gemini_api_key();
            let explicit = if !supplied_key.is_empty() {
                Some(supplied_key)
            } else if !stored_key.is_empty() {
                Some(stored_key.as_str())
            } else {
                None
            };
            let (key_opt, source) = resolve_api_key(explicit, None, true);
            let Some(key) = key_opt else {
                return json!({
                    "ok": false,
                    "provider": "gemini",
                    "models": [],
                    "error": "No Gemini API key configured.",
                });
            };
            let t0 = Instant::now();
            match tokio::time::timeout(
                Duration::from_secs(10),
                ping_gemini_interactions(&key, "gemini-3.5-flash-lite"),
            )
            .await
            {
                Ok(Ok(_)) => json!({
                    "ok": true,
                    "provider": "gemini",
                    "key_source": source,
                    "latency_ms": (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0,
                    "models": GEMINI_AVAILABLE_MODELS,
                }),
                Ok(Err(err)) => json!({
                    "ok": false,
                    "provider": "gemini",
                    "latency_ms": (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0,
                    "models": [],
                    "error": err.to_string(),
                }),
                Err(_) => json!({
                    "ok": false,
                    "provider": "gemini",
                    "latency_ms": (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0,
                    "models": [],
                    "error": "Timed out contacting Gemini API.",
                }),
            }
        } else {
            let endpoint_id = params
                .get("endpoint_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let stored = if !endpoint_id.is_empty() {
                self.settings.get_endpoint(&endpoint_id)
            } else {
                None
            };
            let base_url = params
                .get("base_url")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::trim)
                .or_else(|| stored.as_ref().map(|e| e.base_url.as_str()))
                .unwrap_or("")
                .trim()
                .to_string();
            let api_key = params
                .get("api_key")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::trim)
                .or_else(|| stored.as_ref().map(|e| e.api_key.as_str()))
                .unwrap_or("")
                .trim()
                .to_string();

            let mut res = probe_openai_endpoint(&base_url, &api_key, 8.0).await;
            if let Some(obj) = res.as_object_mut() {
                obj.insert("endpoint_id".to_string(), Value::String(endpoint_id.clone()));
                obj.insert(
                    "provider".to_string(),
                    Value::String(if endpoint_id.is_empty() {
                        "openai".to_string()
                    } else {
                        endpoint_id
                    }),
                );
            }
            res
        }
    }

    async fn dispatch(
        self: &Arc<Self>,
        method: &str,
        params: &Value,
        client_id: u64,
        client_tx: &ClientTx,
    ) -> Result<Value> {
        match method {
            "core.ping" => {
                let (st, _) = self.current_state_pair();
                Ok(json!({
                    "pong": true,
                    "state": st.as_str(),
                    "hud_clients": self.hud_client_count(),
                }))
            }
            "core.status" => Ok(self.status_dict()),
            "core.dashboardSnapshot" => {
                let include_screenshot = params
                    .get("include_screenshot")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let display_id = params
                    .get("display")
                    .and_then(Value::as_str)
                    .unwrap_or("focused");
                let audit_limit = params
                    .get("audit_limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(25) as usize;
                let displays = self.backend.list_displays().await?;
                let active_window = self.backend.get_active_window().await?;
                let preview = if include_screenshot {
                    let preview_params = json!({
                        "display": display_id,
                        "max_long_edge": params.get("max_long_edge").and_then(Value::as_i64).unwrap_or(800),
                        "jpeg_quality": params.get("jpeg_quality").and_then(Value::as_i64).unwrap_or(70),
                        "clean": false,
                    });
                    Some(self.encode_preview(&preview_params).await?)
                } else {
                    None
                };
                Ok(json!({
                    "status": self.status_dict(),
                    "displays": displays,
                    "active_window": active_window,
                    "recent_audit": self.audit.recent_events(audit_limit),
                    "preview": preview,
                    "settings": self.settings.to_public_dict(),
                }))
            }
            "core.activeWindow" => Ok(serde_json::to_value(self.backend.get_active_window().await?)?),
            "core.capturePreview" => self.encode_preview(params).await,
            "core.recentAudit" => {
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(25) as usize;
                Ok(json!({ "events": self.audit.recent_events(limit) }))
            }
            "core.stepAction" => self.rpc_step_action(params).await,
            "core.registerHud" => {
                self.hud_clients
                    .lock()
                    .unwrap()
                    .insert(client_id, client_tx.clone());
                let (st, reason) = self.current_state_pair();
                let live_snap = self.live_state_snapshot();
                Self::send_to_client(
                    client_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "hud.setState",
                        "params": { "state": st.as_str(), "reason": reason },
                    }),
                );
                Self::send_to_client(
                    client_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "hud.setLiveState",
                        "params": live_snap,
                    }),
                );
                Self::send_to_client(
                    client_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "hud.setSettings",
                        "params": { "settings": self.settings.to_public_dict() },
                    }),
                );
                Self::send_to_client(
                    client_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "hud.setGuideState",
                        "params": self.guide_state_payload(),
                    }),
                );
                Ok(json!({
                    "registered": true,
                    "state": st.as_str(),
                    "live": live_snap,
                }))
            }
            "core.startLive" => {
                let mgr = self.get_live_manager();
                let muted = params.get("muted").and_then(Value::as_bool).unwrap_or(false);
                let display = params
                    .get("display")
                    .and_then(Value::as_str)
                    .unwrap_or("focused");
                let video = params.get("video").and_then(Value::as_bool).unwrap_or(true);
                Ok(serde_json::to_value(mgr.start(muted, display, video).await?)?)
            }
            "core.stopLive" => {
                let live_opt = self.live_manager.lock().unwrap().clone();
                match live_opt {
                    None => Ok(serde_json::to_value(self.live_state_snapshot())?),
                    Some(mgr) => Ok(serde_json::to_value(mgr.stop().await?)?),
                }
            }
            "core.toggleLive" => {
                let mgr = self.get_live_manager();
                if mgr.is_active() {
                    Ok(serde_json::to_value(mgr.stop().await?)?)
                } else {
                    let muted = params.get("muted").and_then(Value::as_bool).unwrap_or(false);
                    let display = params
                        .get("display")
                        .and_then(Value::as_str)
                        .unwrap_or("focused");
                    let video = params.get("video").and_then(Value::as_bool).unwrap_or(true);
                    Ok(serde_json::to_value(mgr.start(muted, display, video).await?)?)
                }
            }
            "core.setMicMuted" => {
                let muted = params.get("muted").and_then(Value::as_bool).unwrap_or(true);
                let mgr = self.get_live_manager();
                if !mgr.is_active() && !muted {
                    Ok(serde_json::to_value(mgr.start(false, "focused", true).await?)?)
                } else {
                    Ok(serde_json::to_value(mgr.set_muted(muted).await?)?)
                }
            }
            "core.toggleMic" => {
                let mgr = self.get_live_manager();
                if !mgr.is_active() {
                    Ok(serde_json::to_value(mgr.start(false, "focused", true).await?)?)
                } else {
                    Ok(serde_json::to_value(mgr.set_muted(!mgr.mic_muted()).await?)?)
                }
            }
            "core.sendLiveText" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() {
                    bail!("Missing required 'text'.");
                }
                let mgr = self.get_live_manager();
                Ok(serde_json::to_value(mgr.send_text(text).await?)?)
            }
            "core.shutdown" => {
                let tx = self.shutdown_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let _ = tx.send(true);
                });
                Ok(json!({ "shutting_down": true }))
            }
            "core.togglePill" => {
                self.broadcast("hud.togglePill", &json!({}));
                Ok(json!({ "ok": true, "hud_clients": self.hud_client_count() }))
            }
            "core.setPillVisible" => {
                let visible = params
                    .get("visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.broadcast("hud.setPillVisible", &json!({ "visible": visible }));
                Ok(json!({
                    "ok": true,
                    "visible": visible,
                    "hud_clients": self.hud_client_count(),
                }))
            }
            "core.setAnnotations" => {
                self.broadcast("hud.setAnnotations", params);
                let count = params
                    .get("annotations")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                Ok(json!({ "ok": true, "count": count }))
            }
            "core.clearAnnotations" => {
                self.clear_guide_session(true);
                Ok(json!({ "ok": true }))
            }
            "core.guideNextStep" => {
                let wait = params.get("wait").and_then(Value::as_bool).unwrap_or(false);
                self.run_guide_next_step(wait).await
            }
            "core.setGuideAutoAdvance" => {
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.guide_session.lock().unwrap().auto_advance = enabled;
                self.broadcast_guide_state();
                Ok(json!({ "ok": true, "auto_advance": enabled }))
            }
            "core.pendingConfirmations" => {
                let details: Vec<Value> = self
                    .pending_confirmations
                    .lock()
                    .unwrap()
                    .values()
                    .map(|p| p.info.clone())
                    .collect();
                Ok(json!({ "pending": details }))
            }
            "core.resolveApprovalToken" => {
                let req_id = params.get("request_id").and_then(Value::as_str).unwrap_or("");
                let decision = params.get("decision").and_then(Value::as_str).unwrap_or("");
                let exp = params.get("exp").and_then(Value::as_u64).unwrap_or(0);
                let sig = params.get("sig").and_then(Value::as_str).unwrap_or("");
                if !self.approval_signer.verify(req_id, decision, exp, sig) {
                    return Ok(json!({
                        "ok": false,
                        "error": "Approval token is invalid or expired.",
                    }));
                }
                let approved = decision == "approve";
                let found = self.resolve_pending_confirmation(req_id, approved);
                if found {
                    Ok(json!({ "ok": true, "request_id": req_id, "approved": approved }))
                } else {
                    Ok(json!({ "ok": false, "error": "Approval request already resolved or unknown." }))
                }
            }
            "core.registerEventSubscriber" => {
                self.event_subscribers
                    .lock()
                    .unwrap()
                    .insert(client_id, client_tx.clone());
                Ok(json!({ "subscribed": true }))
            }
            "core.listWorkers" => Ok(list_workers_json(&self.settings, self.backend.platform_name())),
            "core.listDisplays" => Ok(serde_json::to_value(self.backend.list_displays().await?)?),
            "core.confirmAction" => {
                let req_id = params
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let approved = params
                    .get("approved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let pending = self.pending_confirmations.lock().unwrap().remove(req_id);
                match pending {
                    None => Ok(json!({
                        "ok": false,
                        "error": format!("Unknown confirmation {req_id:?}"),
                    })),
                    Some(p) => {
                        let _ = p.tx.send(approved);
                        Ok(json!({
                            "ok": true,
                            "request_id": req_id,
                            "approved": approved,
                        }))
                    }
                }
            }
            "core.pause" => Ok(self.emergency_stop("USER_PAUSED").await),
            "core.emergencyStop" => {
                let reason = params
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("USER_EMERGENCY_STOP");
                Ok(self.emergency_stop(reason).await)
            }
            "core.escapePressed" => {
                let triggered = self.backend.notify_escape_pressed();
                if triggered {
                    let _ = self.emergency_stop("USER_ESCAPE_OVERRIDE").await;
                }
                let (st, _) = self.current_state_pair();
                Ok(json!({
                    "escape_override_triggered": triggered,
                    "state": st.as_str(),
                }))
            }
            "core.runTask" => self.run_or_submit_prompt(params, false).await,
            "core.submitPrompt" => self.run_or_submit_prompt(params, true).await,
            "core.getSettings" => Ok(self.settings.to_public_dict()),
            "core.updateSettings" => {
                let pub_val = self.settings.apply_update(params)?;
                // Drop idle live manager so new model/key settings apply on next start.
                {
                    let mut guard = self.live_manager.lock().unwrap();
                    if let Some(mgr) = guard.as_ref() {
                        if !mgr.is_active() {
                            *guard = None;
                        }
                    }
                }
                self.broadcast("hud.setSettings", &json!({ "settings": pub_val }));
                Ok(pub_val)
            }
            "core.testEndpoint" => Ok(self.rpc_test_endpoint(params).await),
            other => bail!("Method not found: {other}"),
        }
    }

    async fn handle_client_stream<R, W>(self: Arc<Self>, read_half: R, mut write_half: W)
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let client_id = self.next_client_id.fetch_add(1, Ordering::SeqCst);
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        self.clients.lock().unwrap().insert(client_id, tx.clone());

        let writer_task = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if write_half.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if write_half.write_all(b"\n").await.is_err() {
                    break;
                }
                if write_half.flush().await.is_err() {
                    break;
                }
            }
        });

        let mut reader = BufReader::new(read_half);
        loop {
            let line = match read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES).await {
                Ok(Some(l)) => l,
                Ok(None) | Err(_) => break,
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let req: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(err) => {
                    Self::send_to_client(
                        &tx,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": { "code": -32700, "message": format!("Parse error: {err}") },
                        }),
                    );
                    continue;
                }
            };

            // Bidirectional response to a daemon -> HUD request.
            if req.get("method").is_none() && req.get("id").is_some() {
                let id_key = match &req["id"] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if let Some(waiter) = self.hud_rpc_waiters.lock().unwrap().remove(&id_key) {
                    if let Some(err) = req.get("error") {
                        let _ = waiter.send(Err(err.to_string()));
                    } else {
                        let res = req.get("result").cloned().unwrap_or(Value::Null);
                        let _ = waiter.send(Ok(res));
                    }
                }
                continue;
            }

            let req_id = req.get("id").cloned();
            let method = req
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let params = req
                .get("params")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));

            match self.dispatch(&method, &params, client_id, &tx).await {
                Ok(result) => {
                    if let Some(id) = req_id {
                        if !id.is_null() {
                            Self::send_to_client(
                                &tx,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": result,
                                }),
                            );
                        }
                    }
                }
                Err(err) => {
                    if let Some(id) = req_id {
                        if !id.is_null() {
                            Self::send_to_client(
                                &tx,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32000, "message": err.to_string() },
                                }),
                            );
                        }
                    }
                }
            }
        }

        self.clients.lock().unwrap().remove(&client_id);
        self.hud_clients.lock().unwrap().remove(&client_id);
        drop(tx);
        let _ = writer_task.await;
    }
}
