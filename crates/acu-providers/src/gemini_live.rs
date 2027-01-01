//! Gemini 4 Live (`gemini-4-live`) WebSocket session supervisor, echo squelch, and tool router.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::Message;

use acu_proto::config::resolve_api_key;
use acu_proto::safety::{SafetyGatekeeper, LIVE_VOICE_SYSTEM_INSTRUCTION};
use acu_proto::schemas::build_live_tools;
use acu_proto::url_guard::validate_secret_no_control_chars;
use acu_proto::{AudioBackend, LiveStateSnapshot, PlatformBackend};

use crate::video_stream::AdaptiveFrameEncoder;

pub const DEFAULT_LIVE_WS_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub const DEFAULT_IDLE_HIBERNATE_S: f64 = 90.0;
pub const MIC_SAMPLE_RATE: u32 = 16_000;
pub const SILENCE_PCM_BYTES: usize = 3200;

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Clone, Default)]
pub struct LiveCallbacks {
    pub on_dispatch_goal:
        Option<Arc<dyn Fn(String, String, String) -> BoxFut<Value> + Send + Sync>>,
    pub on_annotate: Option<Arc<dyn Fn(Value) -> BoxFut<Value> + Send + Sync>>,
    pub on_stop_goal: Option<Arc<dyn Fn(String) -> BoxFut<Value> + Send + Sync>>,
    pub on_quick_action: Option<Arc<dyn Fn(String, Value) -> BoxFut<Value> + Send + Sync>>,
    pub on_barge_in: Option<Arc<dyn Fn() -> BoxFut<()> + Send + Sync>>,
    pub on_live_state: Option<Arc<dyn Fn(LiveStateSnapshot) -> BoxFut<()> + Send + Sync>>,
    pub is_task_running: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

/// Normalize model name to have the `models/` prefix required by Gemini Live WS setup.
pub fn normalize_live_model(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.starts_with("models/") {
        trimmed.to_string()
    } else {
        format!("models/{trimmed}")
    }
}

/// Map a Live tool name to its `tool_response.functionResponses[].scheduling` policy.
pub fn scheduling_for_tool(name: &str) -> &'static str {
    match name {
        "stop_desktop_goal" => "INTERRUPT",
        "annotate_screen" => "SILENT",
        "dispatch_desktop_goal"
        | "quick_hotkey"
        | "quick_click"
        | "quick_type"
        | "quick_press_key"
        | "quick_scroll" => "WHEN_IDLE",
        _ => "WHEN_IDLE",
    }
}

/// Compute normalized RMS `[0.0, 1.0]` of mono signed 16-bit little-endian PCM bytes.
pub fn pcm_s16le_rms(pcm: &[u8]) -> f64 {
    let samples = pcm.len() / 2;
    if samples == 0 {
        return 0.0;
    }
    let mut sum_sq = 0.0_f64;
    for chunk in pcm.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
        sum_sq += s * s;
    }
    (sum_sq / samples as f64).sqrt()
}

/// Parse UTF-8 JSON from either a WebSocket `Text` or `Binary` frame.
pub fn parse_ws_json(msg: &Message) -> Option<Value> {
    match msg {
        Message::Text(txt) => serde_json::from_str(txt.as_str()).ok(),
        Message::Binary(bytes) => {
            let txt = std::str::from_utf8(bytes).ok()?;
            serde_json::from_str(txt).ok()
        }
        _ => None,
    }
}

/// Build the initial Gemini 4 Live `setup` JSON payload.
pub fn build_setup_payload(model: &str, resumption_handle: Option<&str>) -> Value {
    let resumption = match resumption_handle.filter(|s| !s.is_empty()) {
        Some(h) => json!({ "handle": h }),
        None => json!({}),
    };
    json!({
        "setup": {
            "model": normalize_live_model(model),
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "thinkingConfig": {
                    "thinking_level": "MINIMAL"
                }
            },
            "systemInstruction": {
                "role": "user",
                "parts": [{ "text": LIVE_VOICE_SYSTEM_INSTRUCTION }]
            },
            "tools": build_live_tools(),
            "sessionResumption": resumption,
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "realtimeInputConfig": {
                "turn_coverage": "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
            },
            "contextWindowCompression": {
                "sliding_window": {}
            },
            "proactivity": {
                "proactive_video": true
            }
        }
    })
}

fn is_setup_complete(val: &Value) -> bool {
    val.get("setupComplete").is_some() || val.get("setup_complete").is_some()
}

async fn connect_live_ws(
    ws_url: &str,
    api_key: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
> {
    let mut request = ws_url.into_client_request()?;
    if !api_key.is_empty() {
        let clean = validate_secret_no_control_chars(api_key)?;
        request.headers_mut().insert(
            HeaderName::from_static("x-goog-api-key"),
            HeaderValue::from_str(&clean)
                .map_err(|_| anyhow::anyhow!("Invalid API key header value"))?,
        );
    }
    let (stream, _resp) = connect_async(request).await?;
    Ok(stream)
}

/// Probe a Gemini Live WebSocket endpoint: connect, send minimal `setup`, await `setupComplete`, close cleanly.
pub async fn probe_live_ws_with_url(ws_url: &str, api_key: &str, model: &str) -> Result<Value> {
    let t0 = Instant::now();
    let mut ws = connect_live_ws(ws_url, api_key).await?;
    let setup = json!({
        "setup": {
            "model": normalize_live_model(model),
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "thinkingConfig": {
                    "thinking_level": "MINIMAL"
                }
            }
        }
    });
    ws.send(Message::Text(setup.to_string().into())).await?;

    let ready = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(frame) = ws.next().await {
            let msg = frame?;
            if let Some(val) = parse_ws_json(&msg) {
                if is_setup_complete(&val) {
                    return Ok::<(), anyhow::Error>(());
                }
            }
        }
        anyhow::bail!("WebSocket closed before setupComplete")
    })
    .await
    .map_err(|_| anyhow::anyhow!("Timed out waiting for setupComplete"))?;
    ready?;

    let _ = ws.close(None).await;
    let latency_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    Ok(json!({
        "model": model,
        "latency_ms": latency_ms,
    }))
}

/// Probe the default Gemini Live WebSocket endpoint.
pub async fn probe_live_ws(api_key: &str, model: &str) -> Result<Value> {
    probe_live_ws_with_url(DEFAULT_LIVE_WS_URL, api_key, model).await
}

struct LiveInner {
    live_active: bool,
    connection_state: String,
    interaction_status: String,
    mic_level: f64,
    user_transcript: String,
    agent_transcript: String,
    privacy_blackout: bool,
    last_error: String,
    resumption_handle: Option<String>,
    display_id: String,
    video_enabled: bool,
    last_activity: Instant,
    user_turn_parts: Vec<String>,
    user_turn_closed: bool,
    agent_turn_parts: Vec<String>,
    agent_turn_closed: bool,
    cancelled_tool_ids: HashSet<String>,
    outbound_tx: Option<mpsc::UnboundedSender<Value>>,
    session_connect_count: usize,
    session_gen: u64,
    in_flight_tools: usize,
    ready: bool,
}

impl LiveInner {
    fn snapshot(&self, mic_muted: bool) -> LiveStateSnapshot {
        LiveStateSnapshot {
            live_active: self.live_active,
            connection_state: self.connection_state.clone(),
            live_status: self.connection_state.clone(),
            mic_muted,
            mic_level: (self.mic_level * 1000.0).round() / 1000.0,
            interaction_status: self.interaction_status.clone(),
            user_transcript: self.user_transcript.clone(),
            agent_transcript: self.agent_transcript.clone(),
            privacy_blackout: self.privacy_blackout,
            has_resumption_handle: self
                .resumption_handle
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            last_error: self.last_error.clone(),
        }
    }
}

/// Manages a resilient `gemini-4-live` WebSocket voice, video, and `NON_BLOCKING` tool session.
#[derive(Clone)]
pub struct GeminiLiveSessionManager {
    backend: Arc<dyn PlatformBackend>,
    audio: Arc<dyn AudioBackend>,
    gatekeeper: SafetyGatekeeper,
    model: String,
    callbacks: LiveCallbacks,
    ws_url: String,
    explicit_api_key: Option<String>,
    idle_hibernate_s: f64,
    playback_barge_in_rms: f64,
    playback_barge_in_chunks: usize,
    inner: Arc<Mutex<LiveInner>>,
    ready_notify: Arc<Notify>,
    wake_notify: Arc<Notify>,
    video_wake_notify: Arc<Notify>,
    supervisor_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
    live_flag: Arc<AtomicBool>,
}

impl GeminiLiveSessionManager {
    pub fn new(
        backend: Arc<dyn PlatformBackend>,
        audio: Arc<dyn AudioBackend>,
        model: impl Into<String>,
        callbacks: LiveCallbacks,
    ) -> Self {
        Self {
            backend,
            audio,
            gatekeeper: SafetyGatekeeper::new(),
            model: model.into(),
            callbacks,
            ws_url: DEFAULT_LIVE_WS_URL.to_string(),
            explicit_api_key: None,
            idle_hibernate_s: DEFAULT_IDLE_HIBERNATE_S,
            playback_barge_in_rms: 0.14,
            playback_barge_in_chunks: 2,
            inner: Arc::new(Mutex::new(LiveInner {
                live_active: false,
                connection_state: "off".to_string(),
                interaction_status: "IDLE".to_string(),
                mic_level: 0.0,
                user_transcript: String::new(),
                agent_transcript: String::new(),
                privacy_blackout: false,
                last_error: String::new(),
                resumption_handle: None,
                display_id: "focused".to_string(),
                video_enabled: true,
                last_activity: Instant::now(),
                user_turn_parts: Vec::new(),
                user_turn_closed: false,
                agent_turn_parts: Vec::new(),
                agent_turn_closed: false,
                cancelled_tool_ids: HashSet::new(),
                outbound_tx: None,
                session_connect_count: 0,
                session_gen: 0,
                in_flight_tools: 0,
                ready: false,
            })),
            ready_notify: Arc::new(Notify::new()),
            wake_notify: Arc::new(Notify::new()),
            video_wake_notify: Arc::new(Notify::new()),
            supervisor_handle: Arc::new(Mutex::new(None)),
            live_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_ws_url_and_key(
        mut self,
        ws_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        self.ws_url = ws_url.into();
        self.explicit_api_key = Some(api_key.into());
        self
    }

    pub fn with_idle_hibernate_s(mut self, secs: f64) -> Self {
        self.idle_hibernate_s = secs.max(0.05);
        self
    }

    pub fn session_connect_count(&self) -> usize {
        self.inner.lock().unwrap().session_connect_count
    }

    pub fn is_active(&self) -> bool {
        self.inner.lock().unwrap().live_active
    }

    pub fn mic_muted(&self) -> bool {
        self.audio.muted()
    }

    pub fn get_state(&self) -> LiveStateSnapshot {
        self.inner.lock().unwrap().snapshot(self.audio.muted())
    }

    fn resolve_key(&self) -> Result<String> {
        if let Some(k) = &self.explicit_api_key {
            return Ok(k.clone());
        }
        let (key, _src) = resolve_api_key(None, None, true);
        key.ok_or_else(|| anyhow::anyhow!("No GEMINI_API_KEY configured for Gemini Live."))
    }

    async fn emit_state(&self) {
        if let Some(cb) = &self.callbacks.on_live_state {
            let snap = self.get_state();
            cb(snap).await;
        }
    }

    pub async fn start(
        &self,
        muted: bool,
        display_id: &str,
        video_enabled: bool,
    ) -> Result<LiveStateSnapshot> {
        let already_active = {
            let mut inner = self.inner.lock().unwrap();
            inner.display_id = display_id.to_string();
            inner.video_enabled = video_enabled;
            inner.live_active
        };
        if already_active {
            self.set_muted(muted).await?;
            return Ok(self.get_state());
        }

        let api_key = self.resolve_key()?;
        self.live_flag.store(true, Ordering::SeqCst);
        {
            let mut inner = self.inner.lock().unwrap();
            inner.live_active = true;
            inner.connection_state = "connecting".to_string();
            inner.interaction_status = "IDLE".to_string();
            inner.last_error.clear();
            inner.last_activity = Instant::now();
            inner.ready = false;
        }

        self.audio.set_muted(muted).await?;
        self.audio.start().await?;
        self.emit_state().await;

        let mgr = self.clone();
        let handle = tokio::spawn(async move {
            mgr.supervisor_loop(api_key).await;
        });
        *self.supervisor_handle.lock().unwrap() = Some(handle);

        let wait_res = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let notified = self.ready_notify.notified();
                {
                    let inner = self.inner.lock().unwrap();
                    if inner.ready {
                        return Ok(());
                    }
                    if !inner.live_active {
                        let err = if inner.last_error.is_empty() {
                            "Live session failed to start.".to_string()
                        } else {
                            inner.last_error.clone()
                        };
                        return Err(anyhow::anyhow!(err));
                    }
                }
                notified.await;
            }
        })
        .await;

        match wait_res {
            Ok(Ok(())) => Ok(self.get_state()),
            Ok(Err(e)) => {
                let _ = self.stop().await;
                Err(e)
            }
            Err(_) => {
                let err = {
                    let s = self.inner.lock().unwrap().last_error.clone();
                    if s.is_empty() {
                        "Timed out connecting to gemini-4-live.".to_string()
                    } else {
                        s
                    }
                };
                let _ = self.stop().await;
                Err(anyhow::anyhow!(err))
            }
        }
    }

    pub async fn stop(&self) -> Result<LiveStateSnapshot> {
        self.live_flag.store(false, Ordering::SeqCst);
        let tx = {
            let mut inner = self.inner.lock().unwrap();
            inner.live_active = false;
            inner.ready = false;
            inner.cancelled_tool_ids.clear();
            inner.outbound_tx.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(json!({ "realtime_input": { "audioStreamEnd": true } }));
        }
        self.wake_notify.notify_waiters();
        self.ready_notify.notify_waiters();

        let handle = self.supervisor_handle.lock().unwrap().take();
        if let Some(h) = handle {
            h.abort();
            let _ = h.await;
        }

        let _ = self.audio.stop().await;
        {
            let mut inner = self.inner.lock().unwrap();
            inner.mic_level = 0.0;
            inner.interaction_status = "IDLE".to_string();
            inner.privacy_blackout = false;
            inner.connection_state = "off".to_string();
        }
        self.emit_state().await;
        Ok(self.get_state())
    }

    pub async fn set_muted(&self, muted: bool) -> Result<LiveStateSnapshot> {
        let was_muted = self.audio.muted();
        self.audio.set_muted(muted).await?;
        let tx_opt = {
            let mut inner = self.inner.lock().unwrap();
            if muted {
                inner.mic_level = 0.0;
                if !was_muted {
                    inner.outbound_tx.clone()
                } else {
                    None
                }
            } else {
                inner.last_activity = Instant::now();
                None
            }
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send(json!({ "realtime_input": { "audioStreamEnd": true } }));
        }
        if !muted {
            self.wake_notify.notify_waiters();
            self.video_wake_notify.notify_waiters();
        }
        self.emit_state().await;
        Ok(self.get_state())
    }

    pub async fn send_text(&self, text: &str) -> Result<LiveStateSnapshot> {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return Ok(self.get_state());
        }
        if !self.is_active() {
            let (disp, vid) = {
                let inner = self.inner.lock().unwrap();
                (inner.display_id.clone(), inner.video_enabled)
            };
            self.start(true, &disp, vid).await?;
        }

        let need_wake = {
            let mut inner = self.inner.lock().unwrap();
            inner.last_activity = Instant::now();
            inner.user_transcript = cleaned.to_string();
            inner.user_turn_parts = vec![cleaned.to_string()];
            inner.user_turn_closed = true;
            inner.outbound_tx.is_none() || inner.connection_state == "standby"
        };

        if need_wake {
            {
                self.inner.lock().unwrap().ready = false;
            }
            self.wake_notify.notify_waiters();
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let notified = self.ready_notify.notified();
                    {
                        let inner = self.inner.lock().unwrap();
                        if inner.outbound_tx.is_some() && inner.connection_state != "standby" {
                            return Ok(());
                        }
                        if !inner.live_active {
                            return Err(anyhow::anyhow!("Live session is not active."));
                        }
                    }
                    notified.await;
                }
            })
            .await
            .map_err(|_| anyhow::anyhow!("Timed out waking live session."))??;
        }

        let tx = self
            .inner
            .lock()
            .unwrap()
            .outbound_tx
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Live session is not connected."))?;
        let _ = tx.send(json!({ "realtime_input": { "text": cleaned } }));
        self.video_wake_notify.notify_waiters();
        self.emit_state().await;
        Ok(self.get_state())
    }

    pub async fn notify_system_update(&self, msg: &str) -> Result<()> {
        let cleaned = msg.trim();
        if cleaned.is_empty() {
            return Ok(());
        }
        let tx = self.inner.lock().unwrap().outbound_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(json!({ "realtime_input": { "text": cleaned } }));
        }
        Ok(())
    }

    async fn supervisor_loop(&self, api_key: String) {
        let mut backoff_ms: u64 = 300;
        let mut failures: u32 = 0;

        while self.live_flag.load(Ordering::SeqCst) {
            let handle = self.inner.lock().unwrap().resumption_handle.clone();
            let reason = match self.run_single_session(&api_key, handle).await {
                Ok(r) => {
                    failures = 0;
                    backoff_ms = 300;
                    r
                }
                Err(err) => {
                    failures += 1;
                    self.inner.lock().unwrap().last_error = err.to_string();
                    "error"
                }
            };

            {
                let mut inner = self.inner.lock().unwrap();
                inner.outbound_tx = None;
                inner.cancelled_tool_ids.clear();
                inner.ready = false;
            }

            if !self.live_flag.load(Ordering::SeqCst) {
                break;
            }

            if reason == "hibernate" {
                {
                    let mut inner = self.inner.lock().unwrap();
                    inner.connection_state = "standby".to_string();
                    inner.mic_level = 0.0;
                }
                self.emit_state().await;
                self.ready_notify.notify_waiters();

                while self.live_flag.load(Ordering::SeqCst) {
                    let notified = self.wake_notify.notified();
                    {
                        let inner = self.inner.lock().unwrap();
                        if !self.audio.muted()
                            || inner.last_activity.elapsed().as_secs_f64() < self.idle_hibernate_s
                        {
                            break;
                        }
                    }
                    notified.await;
                }
                continue;
            }

            if reason == "error" && failures >= 3 {
                {
                    let mut inner = self.inner.lock().unwrap();
                    inner.connection_state = "error".to_string();
                    inner.live_active = false;
                }
                self.live_flag.store(false, Ordering::SeqCst);
                self.emit_state().await;
                self.ready_notify.notify_waiters();
                return;
            }

            {
                self.inner.lock().unwrap().connection_state = "connecting".to_string();
            }
            self.emit_state().await;
            let delay = if reason == "go_away" {
                150
            } else {
                backoff_ms
            };
            tokio::time::sleep(Duration::from_millis(delay)).await;
            backoff_ms = (backoff_ms * 2).min(2000);
        }
    }

    async fn run_single_session(
        &self,
        api_key: &str,
        resumption_handle: Option<String>,
    ) -> Result<&'static str> {
        let mut ws = connect_live_ws(&self.ws_url, api_key).await?;
        let setup = build_setup_payload(&self.model, resumption_handle.as_deref());
        ws.send(Message::Text(setup.to_string().into())).await?;

        // Wait for setupComplete (accepting both Text and Binary UTF-8 JSON frames).
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(frame) = ws.next().await {
                let msg = frame?;
                if let Some(val) = parse_ws_json(&msg) {
                    if is_setup_complete(&val) {
                        return Ok::<(), anyhow::Error>(());
                    }
                }
            }
            anyhow::bail!("WebSocket closed before setupComplete")
        })
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for setupComplete"))??;

        let (mut ws_write, mut ws_read) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let gen = {
            let mut inner = self.inner.lock().unwrap();
            inner.session_gen += 1;
            inner.session_connect_count += 1;
            inner.outbound_tx = Some(tx.clone());
            inner.last_activity = Instant::now();
            inner.connection_state = "listening".to_string();
            inner.last_error.clear();
            inner.ready = true;
            inner.session_gen
        };
        self.ready_notify.notify_waiters();
        self.emit_state().await;

        let (exit_tx, mut exit_rx) = mpsc::unbounded_channel::<&'static str>();

        // Writer task
        let writer_stop = Arc::new(Notify::new());
        let writer_stop_c = writer_stop.clone();
        let writer_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = writer_stop_c.notified() => break,
                    maybe_val = rx.recv() => {
                        match maybe_val {
                            Some(val) => {
                                if ws_write
                                    .send(Message::Text(val.to_string().into()))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
            let _ = ws_write.close().await;
        });

        // Mic send task with echo squelch + barge-in
        let mgr_mic = self.clone();
        let tx_mic = tx.clone();
        let mic_handle = tokio::spawn(async move {
            mgr_mic.mic_send_loop(tx_mic).await;
        });

        // Video send task with delta gating + privacy blackout
        let mgr_vid = self.clone();
        let tx_vid = tx.clone();
        let vid_handle = tokio::spawn(async move {
            mgr_vid.video_send_loop(tx_vid).await;
        });

        // Idle hibernation watchdog task
        let mgr_idle = self.clone();
        let tx_idle = tx.clone();
        let exit_idle = exit_tx.clone();
        let idle_handle = tokio::spawn(async move {
            mgr_idle.idle_watchdog_loop(tx_idle, exit_idle).await;
        });

        // Reader task
        let mgr_rx = self.clone();
        let tx_rx = tx.clone();
        let exit_reader = exit_tx.clone();
        let reader_handle = tokio::spawn(async move {
            while let Some(frame) = ws_read.next().await {
                if !mgr_rx.live_flag.load(Ordering::SeqCst) {
                    let _ = exit_reader.send("closed");
                    return;
                }
                let Ok(msg) = frame else {
                    let _ = exit_reader.send("error");
                    return;
                };
                if matches!(msg, Message::Close(_)) {
                    let _ = exit_reader.send("closed");
                    return;
                }
                let Some(val) = parse_ws_json(&msg) else {
                    continue;
                };

                if let Some(res) = val
                    .get("sessionResumptionUpdate")
                    .or_else(|| val.get("session_resumption_update"))
                {
                    let new_handle = res
                        .get("newHandle")
                        .or_else(|| res.get("new_handle"))
                        .and_then(Value::as_str);
                    if let Some(h) = new_handle.filter(|s| !s.is_empty()) {
                        mgr_rx.inner.lock().unwrap().resumption_handle = Some(h.to_string());
                    }
                }

                if val.get("goAway").is_some() || val.get("go_away").is_some() {
                    let _ = exit_reader.send("go_away");
                    return;
                }

                if let Some(canc) = val
                    .get("toolCallCancellation")
                    .or_else(|| val.get("tool_call_cancellation"))
                {
                    if let Some(ids) = canc.get("ids").and_then(Value::as_array) {
                        let mut inner = mgr_rx.inner.lock().unwrap();
                        for cid in ids {
                            if let Some(s) = cid.as_str() {
                                inner.cancelled_tool_ids.insert(s.to_string());
                            }
                        }
                    }
                }

                if let Some(tc) = val.get("toolCall").or_else(|| val.get("tool_call")) {
                    let calls = tc
                        .get("functionCalls")
                        .or_else(|| tc.get("function_calls"))
                        .and_then(Value::as_array);
                    if let Some(list) = calls {
                        mgr_rx.inner.lock().unwrap().last_activity = Instant::now();
                        for fc in list {
                            mgr_rx.spawn_tool_call(tx_rx.clone(), gen, fc.clone());
                        }
                    }
                }

                if let Some(sc) = val
                    .get("serverContent")
                    .or_else(|| val.get("server_content"))
                {
                    mgr_rx.handle_server_content(sc).await;
                }
            }
            let _ = exit_reader.send("closed");
        });

        let exit_reason = exit_rx.recv().await.unwrap_or("closed");

        mic_handle.abort();
        vid_handle.abort();
        idle_handle.abort();
        reader_handle.abort();
        let _ = mic_handle.await;
        let _ = vid_handle.await;
        let _ = idle_handle.await;
        let _ = reader_handle.await;
        writer_stop.notify_one();
        drop(tx);
        let _ = tokio::time::timeout(Duration::from_millis(500), writer_handle).await;

        Ok(exit_reason)
    }

    async fn idle_watchdog_loop(
        &self,
        tx: mpsc::UnboundedSender<Value>,
        exit_tx: mpsc::UnboundedSender<&'static str>,
    ) {
        let poll_s = (self.idle_hibernate_s / 4.0).clamp(0.03, 0.5);
        loop {
            tokio::time::sleep(Duration::from_secs_f64(poll_s)).await;
            if !self.live_flag.load(Ordering::SeqCst) {
                return;
            }
            let busy_task = self
                .callbacks
                .is_task_running
                .as_ref()
                .map(|f| f())
                .unwrap_or(false);
            let should_hibernate = {
                let inner = self.inner.lock().unwrap();
                self.audio.muted()
                    && inner.interaction_status == "IDLE"
                    && !busy_task
                    && inner.in_flight_tools == 0
                    && inner.last_activity.elapsed().as_secs_f64() >= self.idle_hibernate_s
            };
            if should_hibernate {
                let _ = tx.send(json!({ "realtime_input": { "audioStreamEnd": true } }));
                let _ = exit_tx.send("hibernate");
                return;
            }
        }
    }

    async fn mic_send_loop(&self, tx: mpsc::UnboundedSender<Value>) {
        let mut loud_streak: usize = 0;
        let mut last_emit = Instant::now();
        let mut last_emitted_level: f64 = 0.0;

        while self.live_flag.load(Ordering::SeqCst) {
            let chunk = match self.audio.read_mic_chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };

            let rms = pcm_s16le_rms(&chunk);
            let (payload_bytes, effective_rms, barge_in_triggered) =
                if self.audio.is_playing_output() {
                    if rms >= self.playback_barge_in_rms {
                        loud_streak += 1;
                    } else {
                        loud_streak = 0;
                    }
                    if loud_streak >= self.playback_barge_in_chunks {
                        loud_streak = 0;
                        let _ = self.audio.flush_output().await;
                        self.inner.lock().unwrap().last_activity = Instant::now();
                        (chunk, rms, true)
                    } else {
                        (vec![0u8; SILENCE_PCM_BYTES], 0.0, false)
                    }
                } else {
                    loud_streak = 0;
                    self.inner.lock().unwrap().last_activity = Instant::now();
                    (chunk, rms, false)
                };

            if barge_in_triggered {
                if let Some(cb) = &self.callbacks.on_barge_in {
                    cb().await;
                }
            }

            self.inner.lock().unwrap().mic_level = effective_rms;
            let b64 = BASE64.encode(&payload_bytes);
            if tx
                .send(json!({
                    "realtime_input": {
                        "audio": {
                            "mime_type": format!("audio/pcm;rate={MIC_SAMPLE_RATE}"),
                            "data": b64,
                        }
                    }
                }))
                .is_err()
            {
                break;
            }

            if (effective_rms - last_emitted_level).abs() >= 0.06
                || last_emit.elapsed() >= Duration::from_millis(120)
            {
                last_emit = Instant::now();
                last_emitted_level = effective_rms;
                self.emit_state().await;
            }
        }
    }

    async fn video_send_loop(&self, tx: mpsc::UnboundedSender<Value>) {
        let mut encoder = AdaptiveFrameEncoder::new();
        let mut last_blackout_sent: Option<Instant> = None;

        while self.live_flag.load(Ordering::SeqCst) {
            let (enabled, display_id) = {
                let inner = self.inner.lock().unwrap();
                (inner.video_enabled, inner.display_id.clone())
            };
            if !enabled {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }

            if let Ok(win) = self.backend.get_active_window().await {
                let (is_sensitive, reason) = self.gatekeeper.is_sensitive_window(Some(&win));
                if is_sensitive {
                    let was_blackout = {
                        let mut inner = self.inner.lock().unwrap();
                        let prev = inner.privacy_blackout;
                        inner.privacy_blackout = true;
                        prev
                    };
                    let need_send = !was_blackout
                        || last_blackout_sent
                            .map(|t| t.elapsed() >= Duration::from_secs(2))
                            .unwrap_or(true);
                    if need_send {
                        let jpeg = encoder.build_privacy_blackout_jpeg(&reason);
                        let b64 = BASE64.encode(&jpeg);
                        let _ = tx.send(json!({
                            "realtime_input": {
                                "video": {
                                    "mime_type": "image/jpeg",
                                    "data": b64,
                                }
                            }
                        }));
                        last_blackout_sent = Some(Instant::now());
                    }
                    if !was_blackout {
                        self.emit_state().await;
                    }
                } else {
                    let cleared_blackout = {
                        let mut inner = self.inner.lock().unwrap();
                        let prev = inner.privacy_blackout;
                        inner.privacy_blackout = false;
                        prev
                    };
                    if cleared_blackout {
                        self.emit_state().await;
                    }
                    if let Ok(frame) = self
                        .backend
                        .capture_frame(&display_id, 1024, "jpeg", 72, false)
                        .await
                    {
                        let busy = !self.audio.muted()
                            || self
                                .callbacks
                                .is_task_running
                                .as_ref()
                                .map(|f| f())
                                .unwrap_or(false);
                        if let Ok((Some(jpeg), _)) = encoder.encode_frame(&frame.data, busy, None) {
                            let b64 = BASE64.encode(&jpeg);
                            let _ = tx.send(json!({
                                "realtime_input": {
                                    "video": {
                                        "mime_type": "image/jpeg",
                                        "data": b64,
                                    }
                                }
                            }));
                        }
                    }
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                _ = self.video_wake_notify.notified() => {}
            }
        }
    }

    fn spawn_tool_call(&self, tx: mpsc::UnboundedSender<Value>, gen: u64, fc: Value) {
        let call_id = fc
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("tc-{}", Instant::now().elapsed().as_nanos()));
        let name = fc
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));

        {
            self.inner.lock().unwrap().in_flight_tools += 1;
        }

        let mgr = self.clone();
        tokio::spawn(async move {
            let result = mgr.execute_tool_call(&name, &args).await;
            let (same_gen, was_cancelled) = {
                let mut inner = mgr.inner.lock().unwrap();
                inner.in_flight_tools = inner.in_flight_tools.saturating_sub(1);
                let cancelled = inner.cancelled_tool_ids.remove(&call_id);
                (inner.session_gen == gen && inner.live_active, cancelled)
            };

            if !same_gen {
                return;
            }

            if was_cancelled {
                if name == "dispatch_desktop_goal" {
                    let summary = result
                        .get("summary")
                        .or_else(|| result.get("error"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let status = result
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("done");
                    let note = format!(
                        "[System update — desktop task finished: status={status}, summary={summary}]"
                    );
                    let _ = tx.send(json!({ "realtime_input": { "text": note } }));
                }
            } else {
                let scheduling = scheduling_for_tool(&name);
                let _ = tx.send(json!({
                    "tool_response": {
                        "functionResponses": [{
                            "id": call_id,
                            "name": name,
                            "response": result,
                            "scheduling": scheduling,
                        }]
                    }
                }));
            }
        });
    }

    async fn execute_tool_call(&self, name: &str, args: &Value) -> Value {
        self.inner.lock().unwrap().last_activity = Instant::now();
        match name {
            "dispatch_desktop_goal" => {
                let goal = args
                    .get("goal")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let mode = args
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("execute")
                    .trim()
                    .to_ascii_lowercase();
                let tier = args
                    .get("model_tier")
                    .and_then(Value::as_str)
                    .unwrap_or("fast")
                    .trim()
                    .to_ascii_lowercase();
                if let Some(cb) = &self.callbacks.on_dispatch_goal {
                    cb(goal, mode, tier).await
                } else {
                    json!({"status": "error", "error": "Desktop dispatcher unavailable"})
                }
            }
            "annotate_screen" => {
                if let Some(cb) = &self.callbacks.on_annotate {
                    cb(args.clone()).await
                } else {
                    let count = args
                        .get("annotations")
                        .and_then(Value::as_array)
                        .map(|a| a.len())
                        .unwrap_or(0);
                    json!({"status": "ok", "count": count})
                }
            }
            "stop_desktop_goal" => {
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("VOICE_STOP")
                    .to_string();
                if let Some(cb) = &self.callbacks.on_stop_goal {
                    cb(reason).await
                } else {
                    json!({"status": "stopped", "reason": reason})
                }
            }
            "quick_hotkey" => {
                let keys: Vec<String> = args
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if keys.is_empty() {
                    return json!({"status": "error", "error": "Empty keys"});
                }
                let intent = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("Hotkey {}", keys.join("+")));
                if let Some(cb) = &self.callbacks.on_quick_action {
                    cb("hotkey".to_string(), json!({"keys": keys, "intent": intent})).await
                } else {
                    json!({"status": "error", "error": "Quick action handler unavailable"})
                }
            }
            "quick_click" => {
                let Some(x) = args.get("x").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64))) else {
                    return json!({"status": "error", "error": "Missing x"});
                };
                let Some(y) = args.get("y").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64))) else {
                    return json!({"status": "error", "error": "Missing y"});
                };
                let button = args
                    .get("button")
                    .and_then(Value::as_str)
                    .unwrap_or("left")
                    .trim()
                    .to_ascii_lowercase();
                let action = match button.as_str() {
                    "right" => "right_click",
                    "middle" => "middle_click",
                    "double" => "double_click",
                    _ => "click",
                };
                let intent = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{action} ({x}, {y})"));
                if let Some(cb) = &self.callbacks.on_quick_action {
                    cb(action.to_string(), json!({"x": x.clamp(0, 999), "y": y.clamp(0, 999), "intent": intent})).await
                } else {
                    json!({"status": "error", "error": "Quick action handler unavailable"})
                }
            }
            "quick_type" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return json!({"status": "error", "error": "Empty text"});
                }
                let press_enter = args.get("press_enter").and_then(Value::as_bool).unwrap_or(false);
                let clear_before_typing = args
                    .get("clear_before_typing")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let intent = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Type text");
                if let Some(cb) = &self.callbacks.on_quick_action {
                    cb(
                        "type".to_string(),
                        json!({
                            "text": text,
                            "press_enter": press_enter,
                            "clear_before_typing": clear_before_typing,
                            "intent": intent,
                        }),
                    )
                    .await
                } else {
                    json!({"status": "error", "error": "Quick action handler unavailable"})
                }
            }
            "quick_press_key" => {
                let key = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if key.is_empty() {
                    return json!({"status": "error", "error": "Empty key"});
                }
                let intent = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("Press {key}"));
                if let Some(cb) = &self.callbacks.on_quick_action {
                    cb("press_key".to_string(), json!({"key": key, "intent": intent})).await
                } else {
                    json!({"status": "error", "error": "Quick action handler unavailable"})
                }
            }
            "quick_scroll" => {
                let direction = args
                    .get("direction")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("down")
                    .to_ascii_lowercase();
                let x = args.get("x").and_then(Value::as_i64).unwrap_or(500).clamp(0, 999);
                let y = args.get("y").and_then(Value::as_i64).unwrap_or(500).clamp(0, 999);
                let mag = args
                    .get("magnitude_in_pixels")
                    .and_then(Value::as_i64)
                    .unwrap_or(360)
                    .clamp(50, 2400);
                let intent = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("Scroll {direction}"));
                if let Some(cb) = &self.callbacks.on_quick_action {
                    cb(
                        "scroll".to_string(),
                        json!({
                            "x": x,
                            "y": y,
                            "direction": direction,
                            "magnitude_in_pixels": mag,
                            "intent": intent,
                        }),
                    )
                    .await
                } else {
                    json!({"status": "error", "error": "Quick action handler unavailable"})
                }
            }
            other => json!({"status": "error", "error": format!("Unknown tool: {other}")}),
        }
    }

    async fn handle_server_content(&self, sc: &Value) {
        let mut dirty = false;
        let mut interrupted = false;
        let mut pcm_chunks: Vec<Vec<u8>> = Vec::new();

        {
            let mut inner = self.inner.lock().unwrap();
            inner.last_activity = Instant::now();

            if sc.get("interrupted").and_then(Value::as_bool).unwrap_or(false) {
                interrupted = true;
                inner.agent_turn_parts.clear();
                inner.agent_turn_closed = false;
                inner.connection_state = "listening".to_string();
                dirty = true;
            }

            if let Some(txt) = sc
                .get("interimInputTranscription")
                .or_else(|| sc.get("interim_input_transcription"))
                .and_then(|v| v.get("text"))
                .and_then(Value::as_str)
            {
                if !txt.is_empty() {
                    inner.user_transcript = txt.trim().to_string();
                    dirty = true;
                }
            }

            if let Some(txt) = sc
                .get("inputTranscription")
                .or_else(|| sc.get("input_transcription"))
                .and_then(|v| v.get("text"))
                .and_then(Value::as_str)
            {
                if !txt.is_empty() {
                    if inner.user_turn_closed {
                        inner.user_turn_parts.clear();
                        inner.user_turn_closed = false;
                    }
                    inner.user_turn_parts.push(txt.to_string());
                    inner.user_transcript = inner.user_turn_parts.join("").trim().to_string();
                    dirty = true;
                }
            }

            if let Some(parts) = sc
                .get("modelTurn")
                .or_else(|| sc.get("model_turn"))
                .and_then(|mt| mt.get("parts"))
                .and_then(Value::as_array)
            {
                inner.user_turn_closed = true;
                for part in parts {
                    if let Some(inline) =
                        part.get("inlineData").or_else(|| part.get("inline_data"))
                    {
                        if let Some(b64) = inline.get("data").and_then(Value::as_str) {
                            if let Ok(bytes) = BASE64.decode(b64) {
                                if !bytes.is_empty() {
                                    if inner.connection_state != "speaking" {
                                        inner.connection_state = "speaking".to_string();
                                        dirty = true;
                                    }
                                    pcm_chunks.push(bytes);
                                }
                            }
                        }
                    }
                }
            }

            if let Some(txt) = sc
                .get("outputTranscription")
                .or_else(|| sc.get("output_transcription"))
                .and_then(|v| v.get("text"))
                .and_then(Value::as_str)
            {
                if !txt.is_empty() {
                    inner.user_turn_closed = true;
                    if inner.agent_turn_closed {
                        inner.agent_turn_parts.clear();
                        inner.agent_turn_closed = false;
                    }
                    inner.agent_turn_parts.push(txt.to_string());
                    inner.agent_transcript = inner.agent_turn_parts.join("").trim().to_string();
                    dirty = true;
                }
            }

            if let Some(status) = sc
                .get("interactionStatus")
                .or_else(|| sc.get("interaction_status"))
                .and_then(Value::as_str)
            {
                let status_str = if status.ends_with("IDLE") {
                    "IDLE"
                } else {
                    "IN_PROGRESS"
                };
                if status_str != inner.interaction_status {
                    inner.interaction_status = status_str.to_string();
                    dirty = true;
                }
                if status_str == "IDLE" {
                    inner.agent_turn_closed = true;
                    inner.connection_state = "listening".to_string();
                    dirty = true;
                } else if inner.connection_state == "listening" {
                    inner.connection_state = "thinking".to_string();
                    dirty = true;
                }
            }

            if sc
                .get("turnComplete")
                .or_else(|| sc.get("turn_complete"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && inner.interaction_status == "IDLE"
            {
                inner.agent_turn_closed = true;
                if inner.connection_state == "speaking" {
                    inner.connection_state = "listening".to_string();
                    dirty = true;
                }
            }
        }

        if interrupted {
            let _ = self.audio.flush_output().await;
            if let Some(cb) = &self.callbacks.on_barge_in {
                cb().await;
            }
        }
        for chunk in pcm_chunks {
            let _ = self.audio.write_speaker_pcm(&chunk).await;
        }
        if dirty {
            self.emit_state().await;
        }
    }
}
