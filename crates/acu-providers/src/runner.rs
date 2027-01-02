//! Grounded desktop Computer Use actuation and visual Guidance Mode runner.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::{json, Value};
use tokio::sync::Notify;
use uuid::Uuid;

use acu_proto::audit::AuditLogger;
use acu_proto::config::resolve_api_key;
use acu_proto::safety::{
    SafetyGatekeeper, COMPUTER_USE_SYSTEM_INSTRUCTION, GUIDANCE_SYSTEM_INSTRUCTION,
};
use acu_proto::schemas::{annotate_screen_tool, build_computer_use_tools};
use acu_proto::{
    ConfirmationRequest, DisplayInfo, PlatformBackend, SessionState, SettingsManager, TaskResult,
    FALLBACK_CHAIN,
};

use crate::fast_intent::match_fast_intent;
use crate::gemini_fast::GeminiFastGenerateAdapter;
use crate::gemini_interactions::{
    GeminiInteractionsClient, InteractionResponse, InteractionsError,
    DEFAULT_INTERACTIONS_BASE_URL,
};
use crate::openai_compat::OpenAIChatInteractionAdapter;
use crate::recorder::SessionRecorder;

pub const DEFAULT_CAPTURE_LONG_EDGE: u32 = 1024;
pub const DEFAULT_CAPTURE_JPEG_QUALITY: u8 = 72;
pub const VIRTUAL_DISPLAY_NAME: &str = "ACU-Virtual";
pub const VIRTUAL_DISPLAY_MODE: &str = "1920x1080@60";

pub const PROMPT_INJECTION_SUMMARY: &str =
    "Halted: Gemini prompt-injection detector flagged instruction-like text on screen \
(minimize untrusted text or pass --no-injection-scan if expected).";

pub type ConfirmCallback = Arc<
    dyn Fn(ConfirmationRequest) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync,
>;

pub type RunnerEventCallback =
    Arc<dyn Fn(String, Value) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub mode: String,
    pub model_tier_or_id: String,
    pub display_id: String,
    pub virtual_desktop: bool,
    pub max_steps: usize,
    pub ttl_ms: u64,
    pub allow_fallback: bool,
    pub enable_prompt_injection_detection: bool,
    pub record_session: Option<String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            mode: "execute".to_string(),
            model_tier_or_id: "fast".to_string(),
            display_id: "focused".to_string(),
            virtual_desktop: false,
            max_steps: 25,
            ttl_ms: 20_000,
            allow_fallback: true,
            enable_prompt_injection_detection: true,
            record_session: None,
        }
    }
}

/// Return action-appropriate post-actuation settle delay in milliseconds before verification capture.
pub fn settle_delay_ms_for_action(action: &str) -> u64 {
    match action {
        "wait" | "take_screenshot" => 0,
        "move" | "type" | "press_key" | "hotkey" | "key_down" | "key_up" | "mouse_down"
        | "mouse_up" => 12,
        _ => 40,
    }
}

fn candidate_models(requested: &str, allow_fallback: bool) -> Vec<String> {
    if !allow_fallback {
        return vec![requested.to_string()];
    }
    let mut out = vec![requested.to_string()];
    for &m in FALLBACK_CHAIN {
        if m != requested {
            out.push(m.to_string());
        }
    }
    out
}

enum TurnBackend {
    Gemini(GeminiInteractionsClient),
    GeminiFast(GeminiFastGenerateAdapter),
    OpenAI(OpenAIChatInteractionAdapter),
}

/// Executes grounded desktop goals (`mode = "execute"`) and visual Guidance Mode passes (`mode = "guide"`).
pub struct ComputerUseRunner {
    backend: Arc<dyn PlatformBackend>,
    gatekeeper: SafetyGatekeeper,
    audit: Arc<AuditLogger>,
    settings: Arc<SettingsManager>,
    confirm_cb: Option<ConfirmCallback>,
    on_event: Option<RunnerEventCallback>,
    interactions_base_url: String,
    fast_generate_base_url: Option<String>,
    explicit_api_key: Option<String>,
    request_timeout_s: f64,
    abort_flag: Arc<AtomicBool>,
    abort_reason: Arc<Mutex<String>>,
    abort_notify: Arc<Notify>,
}

impl ComputerUseRunner {
    pub fn new(
        backend: Arc<dyn PlatformBackend>,
        audit: Arc<AuditLogger>,
        settings: Arc<SettingsManager>,
        confirm_cb: Option<ConfirmCallback>,
        on_event: Option<RunnerEventCallback>,
    ) -> Self {
        Self {
            backend,
            gatekeeper: SafetyGatekeeper::new(),
            audit,
            settings,
            confirm_cb,
            on_event,
            interactions_base_url: DEFAULT_INTERACTIONS_BASE_URL.to_string(),
            fast_generate_base_url: None,
            explicit_api_key: None,
            request_timeout_s: 20.0,
            abort_flag: Arc::new(AtomicBool::new(false)),
            abort_reason: Arc::new(Mutex::new(String::new())),
            abort_notify: Arc::new(Notify::new()),
        }
    }

    pub fn with_interactions_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.interactions_base_url = base_url.into().trim().trim_end_matches('/').to_string();
        self
    }

    pub fn with_fast_generate_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.fast_generate_base_url = Some(base_url.into().trim().trim_end_matches('/').to_string());
        self
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.explicit_api_key = Some(key.into());
        self
    }

    pub fn request_abort(&self, reason: &str) {
        if !self.abort_flag.swap(true, Ordering::SeqCst) {
            *self.abort_reason.lock().unwrap() = reason.to_string();
            self.abort_notify.notify_waiters();
        }
    }

    fn clear_abort(&self) {
        self.abort_flag.store(false, Ordering::SeqCst);
        self.abort_reason.lock().unwrap().clear();
    }

    fn abort_reason_str(&self) -> String {
        self.abort_reason.lock().unwrap().clone()
    }

    async fn emit(&self, event: &str, payload: Value) {
        if let Some(cb) = &self.on_event {
            cb(event.to_string(), payload).await;
        }
    }

    async fn sleep_interruptible(&self, duration: Duration) -> bool {
        if duration.is_zero() {
            return self.abort_flag.load(Ordering::SeqCst);
        }
        if self.abort_flag.load(Ordering::SeqCst) {
            return true;
        }
        tokio::select! {
            _ = tokio::time::sleep(duration) => self.abort_flag.load(Ordering::SeqCst),
            _ = self.abort_notify.notified() => true,
        }
    }

    fn aborted_result(
        &self,
        steps_executed: usize,
        interaction_id: Option<String>,
        active_model: Option<String>,
        prefix: &str,
    ) -> TaskResult {
        TaskResult {
            status: "paused_by_user".to_string(),
            summary: format!("{prefix}: {}", self.abort_reason_str()),
            steps_executed,
            interaction_id,
            yield_category: None,
            error: None,
            active_model,
        }
    }

    fn build_turn_backend(
        &self,
        tier_or_model: &str,
        allow_fallback: bool,
    ) -> anyhow::Result<(TurnBackend, String, Vec<String>)> {
        let (provider, resolved_model, endpoint) = self.settings.resolve_tier(Some(tier_or_model));
        if provider != "gemini" {
            if let Some(ep) = endpoint {
                let adapter = OpenAIChatInteractionAdapter::new(
                    &ep.base_url,
                    &resolved_model,
                    &ep.api_key,
                    self.request_timeout_s.max(60.0),
                    2,
                )?;
                let req_model = format!("{}:{}", ep.name, resolved_model);
                return Ok((
                    TurnBackend::OpenAI(adapter),
                    req_model.clone(),
                    vec![req_model],
                ));
            }
        }

        let stored_key = self.settings.get_gemini_api_key();
        let explicit = self
            .explicit_api_key
            .as_deref()
            .or_else(|| (!stored_key.is_empty()).then_some(stored_key.as_str()));
        let (key_opt, source) = resolve_api_key(explicit, None, true);
        let Some(api_key) = key_opt else {
            anyhow::bail!(
                "Gemini API key not found. Set GEMINI_API_KEY, create .env, \
or configure ~/.config/gemini-api/config.yaml."
            );
        };
        let _ = self
            .audit
            .log("api_client_init", &json!({ "key_source": source }), false);
        let candidates = candidate_models(&resolved_model, allow_fallback);
        if let Some(fast_base) = &self.fast_generate_base_url {
            let adapter = GeminiFastGenerateAdapter::new(
                api_key,
                Some(fast_base.as_str()),
                self.request_timeout_s,
                2,
            )?;
            return Ok((TurnBackend::GeminiFast(adapter), resolved_model, candidates));
        }
        if self.interactions_base_url == DEFAULT_INTERACTIONS_BASE_URL {
            let adapter = GeminiFastGenerateAdapter::new(
                api_key,
                Some(DEFAULT_INTERACTIONS_BASE_URL),
                self.request_timeout_s,
                2,
            )?;
            return Ok((TurnBackend::GeminiFast(adapter), resolved_model, candidates));
        }
        let client = GeminiInteractionsClient::new(
            api_key,
            Some(&self.interactions_base_url),
            self.request_timeout_s,
        )?;
        Ok((TurnBackend::Gemini(client), resolved_model, candidates))
    }

    #[allow(clippy::too_many_arguments)]
    async fn call_turn(
        turn_backend: &mut TurnBackend,
        model: &str,
        tools: &[Value],
        input_payload: Value,
        system_instruction: Option<&str>,
        previous_interaction_id: Option<&str>,
        guide_only: bool,
    ) -> Result<InteractionResponse, InteractionsError> {
        match turn_backend {
            TurnBackend::Gemini(client) => {
                client
                    .create_interaction(
                        model,
                        tools,
                        input_payload,
                        system_instruction,
                        previous_interaction_id,
                    )
                    .await
            }
            TurnBackend::GeminiFast(adapter) => {
                adapter
                    .create_turn(model, system_instruction, &input_payload, guide_only)
                    .await
            }
            TurnBackend::OpenAI(adapter) => adapter
                .create_turn(system_instruction, &input_payload, guide_only)
                .await
                .map_err(|e| InteractionsError::Transport(e.to_string())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_initial_with_fallback(
        &self,
        turn_backend: &mut TurnBackend,
        candidates: &[String],
        tools: &[Value],
        system_instruction: &str,
        input_payload: Value,
        check_abort: bool,
        guide_only: bool,
    ) -> anyhow::Result<(Option<InteractionResponse>, String, Option<TaskResult>)> {
        let mut last_err: Option<String> = None;

        for (idx, candidate) in candidates.iter().enumerate() {
            if check_abort && self.abort_flag.load(Ordering::SeqCst) {
                let _ = self.backend.release_all_inputs().await;
                return Ok((
                    None,
                    candidate.clone(),
                    Some(self.aborted_result(
                        0,
                        None,
                        Some(candidate.clone()),
                        "Aborted by user override",
                    )),
                ));
            }

            match Self::call_turn(
                turn_backend,
                candidate,
                tools,
                input_payload.clone(),
                Some(system_instruction),
                None,
                guide_only,
            )
            .await
            {
                Ok(resp) => return Ok((Some(resp), candidate.clone(), None)),
                Err(err) => {
                    let err_str = err.to_string();
                    last_err = Some(err_str.clone());
                    if err.is_prompt_injection() {
                        let _ = self.backend.release_all_inputs().await;
                        let _ = self.audit.log(
                            "prompt_injection_blocked",
                            &json!({ "model": candidate, "error": err_str }),
                            false,
                        );
                        self.emit(
                            "state",
                            json!({
                                "state": SessionState::Stopped.as_str(),
                                "reason": PROMPT_INJECTION_SUMMARY,
                            }),
                        )
                        .await;
                        return Ok((
                            None,
                            candidate.clone(),
                            Some(TaskResult {
                                status: "blocked".to_string(),
                                summary: PROMPT_INJECTION_SUMMARY.to_string(),
                                steps_executed: 0,
                                interaction_id: None,
                                yield_category: None,
                                error: Some(err_str),
                                active_model: Some(candidate.clone()),
                            }),
                        ));
                    }

                    if idx + 1 < candidates.len() && err.is_retryable() {
                        let next_candidate = &candidates[idx + 1];
                        let reason_short: String = err_str
                            .lines()
                            .next()
                            .unwrap_or(&err_str)
                            .chars()
                            .take(160)
                            .collect();
                        let _ = self.audit.log(
                            "model_fallback",
                            &json!({
                                "from": candidate,
                                "to": next_candidate,
                                "reason": reason_short,
                            }),
                            false,
                        );
                        self.emit(
                            "fallback",
                            json!({
                                "from": candidate,
                                "to": next_candidate,
                                "reason": reason_short,
                            }),
                        )
                        .await;
                        continue;
                    }

                    return Err(anyhow::anyhow!(err_str));
                }
            }
        }

        anyhow::bail!(
            "All candidate models failed: {}",
            last_err.unwrap_or_else(|| "unknown error".to_string())
        )
    }

    pub async fn execute(&self, goal: &str, opts: RunOptions) -> TaskResult {
        if opts.mode.eq_ignore_ascii_case("guide") {
            self.run_guide(goal, opts).await
        } else {
            self.run_execute(goal, opts).await
        }
    }

    async fn try_fast_intent(&self, goal: &str, opts: &RunOptions) -> Option<TaskResult> {
        if opts.virtual_desktop {
            return None;
        }
        let fi = match_fast_intent(goal, self.backend.platform_name())?;
        let (disp_res, win_res) = tokio::join!(
            self.backend.resolve_display(&opts.display_id),
            self.backend.get_active_window(),
        );
        let target_display = match disp_res {
            Ok(d) => d,
            Err(_) => return None,
        };
        let active_window = win_res.ok();
        let (is_sensitive, _) = self
            .gatekeeper
            .is_sensitive_window(active_window.as_ref());
        let verdict = self
            .gatekeeper
            .evaluate(&fi.action, &fi.args, active_window.as_ref());
        let intent = fi
            .args
            .get("intent")
            .and_then(Value::as_str)
            .unwrap_or(&fi.summary)
            .to_string();

        self.emit(
            "intent",
            json!({
                "turn": 1,
                "action": fi.action,
                "intent": intent,
                "args": fi.args,
                "fast_path": true,
            }),
        )
        .await;
        let _ = self.audit.log(
            "action_eval",
            &json!({
                "turn": 1,
                "action": fi.action,
                "intent": intent,
                "args": fi.args,
                "verdict": verdict.action,
                "category": verdict.category,
                "fast_path": true,
                "window": active_window.as_ref().map(|w| w.app_class.as_str()).unwrap_or(""),
            }),
            is_sensitive,
        );

        match verdict.action.as_str() {
            "yield" => {
                let _ = self.backend.release_all_inputs().await;
                self.emit(
                    "state",
                    json!({
                        "state": SessionState::PausedByUser.as_str(),
                        "reason": verdict.reason,
                        "category": verdict.category,
                    }),
                )
                .await;
                return Some(TaskResult {
                    status: "yielded".to_string(),
                    summary: verdict.reason,
                    steps_executed: 0,
                    interaction_id: None,
                    yield_category: Some(verdict.category),
                    error: None,
                    active_model: Some("local-fast-intent".to_string()),
                });
            }
            "block" => {
                let _ = self.backend.release_all_inputs().await;
                self.emit(
                    "state",
                    json!({
                        "state": SessionState::Stopped.as_str(),
                        "reason": verdict.reason,
                    }),
                )
                .await;
                return Some(TaskResult {
                    status: "blocked".to_string(),
                    summary: verdict.reason,
                    steps_executed: 0,
                    interaction_id: None,
                    yield_category: None,
                    error: None,
                    active_model: Some("local-fast-intent".to_string()),
                });
            }
            "confirm" => {
                let req = ConfirmationRequest {
                    request_id: Uuid::new_v4().to_string(),
                    action: fi.action.clone(),
                    intent: intent.clone(),
                    reason: verdict.reason.clone(),
                    category: verdict.category.clone(),
                    arguments: fi.args.clone(),
                };
                self.emit(
                    "state",
                    json!({
                        "state": SessionState::AwaitingConfirmation.as_str(),
                        "confirmation": {
                            "request_id": req.request_id,
                            "action": req.action,
                            "intent": req.intent,
                            "reason": req.reason,
                            "category": req.category,
                        },
                    }),
                )
                .await;
                let approved = match &self.confirm_cb {
                    Some(cb) => cb(req).await,
                    None => false,
                };
                if !approved || self.abort_flag.load(Ordering::SeqCst) {
                    let _ = self.backend.release_all_inputs().await;
                    return Some(TaskResult {
                        status: "paused_by_user".to_string(),
                        summary: format!("Confirmation denied for {}: {}", fi.action, verdict.reason),
                        steps_executed: 0,
                        interaction_id: None,
                        yield_category: None,
                        error: None,
                        active_model: Some("local-fast-intent".to_string()),
                    });
                }
            }
            _ => {}
        }

        if let Err(err) = self
            .backend
            .actuate(&fi.action, &fi.args, &target_display)
            .await
        {
            let _ = self.audit.log(
                "fast_intent_error",
                &json!({ "action": fi.action, "error": err.to_string() }),
                false,
            );
            return None;
        }

        self.emit(
            "state",
            json!({
                "state": SessionState::Idle.as_str(),
                "summary": fi.summary,
            }),
        )
        .await;
        let _ = self.audit.log(
            "task_complete",
            &json!({
                "summary": fi.summary,
                "steps_executed": 1,
                "model": "local-fast-intent",
                "fast_path": true,
            }),
            false,
        );
        Some(TaskResult {
            status: "completed".to_string(),
            summary: fi.summary,
            steps_executed: 1,
            interaction_id: None,
            yield_category: None,
            error: None,
            active_model: Some("local-fast-intent".to_string()),
        })
    }

    async fn run_execute(&self, goal: &str, opts: RunOptions) -> TaskResult {
        self.clear_abort();

        if let Some(fast_res) = self.try_fast_intent(goal, &opts).await {
            return fast_res;
        }

        let (mut turn_backend, requested_model, candidates) =
            match self.build_turn_backend(&opts.model_tier_or_id, opts.allow_fallback) {
                Ok(v) => v,
                Err(err) => {
                    return TaskResult {
                        status: "error".to_string(),
                        summary: format!("Desktop task error: {err}"),
                        steps_executed: 0,
                        interaction_id: None,
                        yield_category: None,
                        error: Some(err.to_string()),
                        active_model: None,
                    };
                }
            };

        let mut active_model = requested_model.clone();
        let mut created_virtual: Option<DisplayInfo> = None;
        let mut steps_executed: usize = 0;
        let mut last_interaction_id: Option<String> = None;

        // Wire hardware/escape override watchdog.
        let abort_flag = self.abort_flag.clone();
        let abort_reason = self.abort_reason.clone();
        let abort_notify = self.abort_notify.clone();
        let on_event_ov = self.on_event.clone();
        let _ = self
            .backend
            .start_interrupt_watchdog(Arc::new(move |reason: String| {
                let flag = abort_flag.clone();
                let r = abort_reason.clone();
                let n = abort_notify.clone();
                let ev = on_event_ov.clone();
                Box::pin(async move {
                    if !flag.swap(true, Ordering::SeqCst) {
                        *r.lock().unwrap() = reason.clone();
                        n.notify_waiters();
                    }
                    if let Some(cb) = ev {
                        cb(
                            "state".to_string(),
                            json!({
                                "state": SessionState::PausedByUser.as_str(),
                                "reason": reason,
                            }),
                        )
                        .await;
                    }
                })
            }))
            .await;

        let result = self
            .run_execute_inner(
                goal,
                &opts,
                &mut turn_backend,
                &requested_model,
                &candidates,
                &mut active_model,
                &mut created_virtual,
                &mut steps_executed,
                &mut last_interaction_id,
            )
            .await;

        self.backend.set_monitoring_active(false, false);
        let _ = self.backend.release_all_inputs().await;
        let _ = self.backend.stop_interrupt_watchdog().await;
        if let Some(vdisp) = created_virtual {
            let _ = self.backend.remove_virtual_display(&vdisp.name).await;
        }

        match result {
            Ok(res) => res,
            Err(err) => {
                let _ = self.audit.log(
                    "task_error",
                    &json!({
                        "error": err.to_string(),
                        "steps_executed": steps_executed,
                        "model": active_model,
                    }),
                    false,
                );
                self.emit(
                    "state",
                    json!({
                        "state": SessionState::Stopped.as_str(),
                        "reason": format!("Task error: {err}"),
                    }),
                )
                .await;
                TaskResult {
                    status: "error".to_string(),
                    summary: format!("Desktop task error: {err}"),
                    steps_executed,
                    interaction_id: last_interaction_id,
                    yield_category: None,
                    error: Some(err.to_string()),
                    active_model: Some(active_model),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_execute_inner(
        &self,
        goal: &str,
        opts: &RunOptions,
        turn_backend: &mut TurnBackend,
        requested_model: &str,
        candidates: &[String],
        active_model: &mut String,
        created_virtual: &mut Option<DisplayInfo>,
        steps_executed: &mut usize,
        last_interaction_id: &mut Option<String>,
    ) -> anyhow::Result<TaskResult> {
        let tools = build_computer_use_tools(opts.enable_prompt_injection_detection);

        let target_display = if opts.virtual_desktop {
            let vdisp = self
                .backend
                .create_virtual_display(VIRTUAL_DISPLAY_NAME, VIRTUAL_DISPLAY_MODE)
                .await?;
            *created_virtual = Some(vdisp.clone());
            vdisp
        } else {
            self.backend.resolve_display(&opts.display_id).await?
        };

        self.backend
            .set_monitoring_active(true, target_display.is_virtual);
        self.emit(
            "state",
            json!({
                "state": SessionState::Actuating.as_str(),
                "model": requested_model,
                "display": target_display.name,
                "goal": goal,
            }),
        )
        .await;
        let _ = self.audit.log(
            "task_start",
            &json!({
                "goal": goal,
                "model": requested_model,
                "display": target_display.name,
                "virtual_desktop": opts.virtual_desktop,
                "prompt_injection_detection": opts.enable_prompt_injection_detection,
            }),
            false,
        );

        let initial_frame = self
            .backend
            .capture_frame(
                &target_display.name,
                DEFAULT_CAPTURE_LONG_EDGE,
                "jpeg",
                DEFAULT_CAPTURE_JPEG_QUALITY,
                true,
            )
            .await?;
        let recorder = opts
            .record_session
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| SessionRecorder::open(s).ok());
        let mut last_frame_bytes = initial_frame.data.clone();
        let init_b64 = BASE64.encode(&initial_frame.data);
        let init_input = json!([
            { "type": "text", "text": goal },
            { "type": "image", "mime_type": initial_frame.mime_type, "data": init_b64 },
        ]);

        let (interaction_opt, chosen_model, early_result) = self
            .create_initial_with_fallback(
                turn_backend,
                candidates,
                &tools,
                COMPUTER_USE_SYSTEM_INSTRUCTION,
                init_input,
                true,
                false,
            )
            .await?;
        *active_model = chosen_model;
        if let Some(res) = early_result {
            return Ok(res);
        }

        let mut interaction = interaction_opt.expect("interaction present without early result");
        if !interaction.id.is_empty() {
            *last_interaction_id = Some(interaction.id.clone());
        }

        for turn in 0..opts.max_steps {
            if self.abort_flag.load(Ordering::SeqCst) {
                let _ = self.backend.release_all_inputs().await;
                return Ok(self.aborted_result(
                    *steps_executed,
                    last_interaction_id.clone(),
                    Some(active_model.clone()),
                    "Aborted by user override",
                ));
            }

            let function_calls: Vec<_> = interaction.function_calls().into_iter().cloned().collect();
            if function_calls.is_empty() {
                let text = interaction.model_output_text();
                let summary = if text.is_empty() {
                    "Task completed.".to_string()
                } else {
                    text
                };
                self.emit(
                    "state",
                    json!({
                        "state": SessionState::Idle.as_str(),
                        "summary": summary,
                    }),
                )
                .await;
                let _ = self.audit.log(
                    "task_complete",
                    &json!({
                        "summary": summary,
                        "steps_executed": *steps_executed,
                        "interaction_id": last_interaction_id.clone(),
                        "model": active_model.clone(),
                    }),
                    false,
                );
                return Ok(TaskResult {
                    status: "completed".to_string(),
                    summary,
                    steps_executed: *steps_executed,
                    interaction_id: last_interaction_id.clone(),
                    yield_category: None,
                    error: None,
                    active_model: Some(active_model.clone()),
                });
            }

            let mut function_responses: Vec<Value> = Vec::with_capacity(function_calls.len());
            let last_call_idx = function_calls.len() - 1;

            for (call_idx, fc) in function_calls.iter().enumerate() {
                let is_last_call = call_idx == last_call_idx;
                if self.abort_flag.load(Ordering::SeqCst) {
                    let _ = self.backend.release_all_inputs().await;
                    return Ok(self.aborted_result(
                        *steps_executed,
                        last_interaction_id.clone(),
                        Some(active_model.clone()),
                        "Aborted by user override",
                    ));
                }

                let fname = fc.name.as_str();
                let call_id = fc.id.as_str();
                let args = &fc.arguments;
                let intent = args
                    .get("intent")
                    .or_else(|| args.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or(fname)
                    .to_string();

                self.emit(
                    "intent",
                    json!({
                        "turn": turn + 1,
                        "action": fname,
                        "intent": intent,
                        "args": args,
                    }),
                )
                .await;

                if fname == "yield_to_user" {
                    let category = args
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or("blocked")
                        .to_string();
                    let reason = args
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("User intervention required.")
                        .to_string();
                    let _ = self.backend.release_all_inputs().await;
                    self.emit(
                        "state",
                        json!({
                            "state": SessionState::PausedByUser.as_str(),
                            "reason": reason,
                            "category": category,
                        }),
                    )
                    .await;
                    let _ = self.audit.log(
                        "yield_to_user",
                        &json!({
                            "category": category,
                            "reason": reason,
                            "interaction_id": last_interaction_id.clone(),
                        }),
                        false,
                    );
                    return Ok(TaskResult {
                        status: "yielded".to_string(),
                        summary: reason,
                        steps_executed: *steps_executed,
                        interaction_id: last_interaction_id.clone(),
                        yield_category: Some(category),
                        error: None,
                        active_model: Some(active_model.clone()),
                    });
                }

                if fname == "annotate_screen" {
                    let anns = args
                        .get("annotations")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let clear_existing = args
                        .get("clear_existing")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let ttl_ms = args.get("ttl_ms").and_then(Value::as_u64).unwrap_or(15_000);
                    self.emit(
                        "annotations",
                        json!({
                            "annotations": anns,
                            "clear_existing": clear_existing,
                            "ttl_ms": ttl_ms,
                        }),
                    )
                    .await;
                    let _ = self.audit.log(
                        "annotate_screen",
                        &json!({ "count": anns.len() }),
                        false,
                    );
                    let mut res_blocks =
                        vec![json!({ "type": "text", "text": json!({ "rendered": anns.len() }).to_string() })];
                    if is_last_call {
                        let frame = self
                            .backend
                            .capture_frame(
                                &target_display.name,
                                DEFAULT_CAPTURE_LONG_EDGE,
                                "jpeg",
                                75,
                                true,
                            )
                            .await?;
                        res_blocks.push(json!({
                            "type": "image",
                            "mime_type": frame.mime_type,
                            "data": BASE64.encode(&frame.data),
                        }));
                    }
                    function_responses.push(json!({
                        "type": "function_result",
                        "name": fname,
                        "call_id": call_id,
                        "result": res_blocks,
                    }));
                    continue;
                }

                let active_window = self.backend.get_active_window().await.ok();
                let (is_sensitive, _) = self
                    .gatekeeper
                    .is_sensitive_window(active_window.as_ref());
                let verdict = self
                    .gatekeeper
                    .evaluate(fname, args, active_window.as_ref());

                let _ = self.audit.log(
                    "action_eval",
                    &json!({
                        "turn": turn + 1,
                        "action": fname,
                        "intent": intent,
                        "args": args,
                        "verdict": verdict.action,
                        "category": verdict.category,
                        "window": active_window.as_ref().map(|w| w.app_class.as_str()).unwrap_or(""),
                    }),
                    is_sensitive,
                );

                match verdict.action.as_str() {
                    "yield" => {
                        let _ = self.backend.release_all_inputs().await;
                        self.emit(
                            "state",
                            json!({
                                "state": SessionState::PausedByUser.as_str(),
                                "reason": verdict.reason,
                                "category": verdict.category,
                            }),
                        )
                        .await;
                        return Ok(TaskResult {
                            status: "yielded".to_string(),
                            summary: verdict.reason,
                            steps_executed: *steps_executed,
                            interaction_id: last_interaction_id.clone(),
                            yield_category: Some(verdict.category),
                            error: None,
                            active_model: Some(active_model.clone()),
                        });
                    }
                    "block" => {
                        let _ = self.backend.release_all_inputs().await;
                        self.emit(
                            "state",
                            json!({
                                "state": SessionState::Stopped.as_str(),
                                "reason": verdict.reason,
                            }),
                        )
                        .await;
                        return Ok(TaskResult {
                            status: "blocked".to_string(),
                            summary: verdict.reason,
                            steps_executed: *steps_executed,
                            interaction_id: last_interaction_id.clone(),
                            yield_category: None,
                            error: None,
                            active_model: Some(active_model.clone()),
                        });
                    }
                    _ => {}
                }

                let mut action_meta = serde_json::Map::new();
                if verdict.action == "confirm" {
                    let req = ConfirmationRequest {
                        request_id: Uuid::new_v4().to_string(),
                        action: fname.to_string(),
                        intent: intent.clone(),
                        reason: verdict.reason.clone(),
                        category: verdict.category.clone(),
                        arguments: args.clone(),
                    };
                    self.emit(
                        "state",
                        json!({
                            "state": SessionState::AwaitingConfirmation.as_str(),
                            "confirmation": {
                                "request_id": req.request_id,
                                "action": req.action,
                                "intent": req.intent,
                                "reason": req.reason,
                                "category": req.category,
                            },
                        }),
                    )
                    .await;
                    let approved = match &self.confirm_cb {
                        Some(cb) => cb(req).await,
                        None => false,
                    };
                    if !approved || self.abort_flag.load(Ordering::SeqCst) {
                        let _ = self.backend.release_all_inputs().await;
                        return Ok(TaskResult {
                            status: "paused_by_user".to_string(),
                            summary: format!("Confirmation denied for {fname}: {}", verdict.reason),
                            steps_executed: *steps_executed,
                            interaction_id: last_interaction_id.clone(),
                            yield_category: None,
                            error: None,
                            active_model: Some(active_model.clone()),
                        });
                    }
                    if verdict.requires_acknowledgement {
                        action_meta.insert("safety_acknowledgement".to_string(), json!(true));
                    }
                    self.emit(
                        "state",
                        json!({ "state": SessionState::Actuating.as_str() }),
                    )
                    .await;
                }

                let receipt = self.backend.actuate(fname, args, &target_display).await?;
                if let Some(ref rec) = recorder {
                    let _ = rec.record_step(
                        "runner",
                        fname,
                        args,
                        active_window.as_ref(),
                        is_sensitive,
                        Some(&last_frame_bytes),
                        &intent,
                    );
                }
                if !receipt.executed && self.abort_flag.load(Ordering::SeqCst) {
                    let _ = self.backend.release_all_inputs().await;
                    return Ok(self.aborted_result(
                        *steps_executed,
                        last_interaction_id.clone(),
                        Some(active_model.clone()),
                        &format!("Aborted during {fname}"),
                    ));
                }

                *steps_executed += 1;
                action_meta.insert("executed".to_string(), json!(receipt.executed));
                if let Some(ax) = receipt.actual_x {
                    action_meta.insert("actual_x".to_string(), json!(ax));
                }
                if let Some(ay) = receipt.actual_y {
                    action_meta.insert("actual_y".to_string(), json!(ay));
                }
                action_meta.insert("display".to_string(), json!(target_display.name));

                // Single-turn completion: when the final tool call declares `done: true`,
                // skip the trailing verification screenshot and second LLM round-trip.
                let action_done = args.get("done").and_then(Value::as_bool).unwrap_or(false);
                if is_last_call && action_done {
                    let model_txt = interaction.model_output_text();
                    let summary = if !model_txt.is_empty() {
                        model_txt
                    } else if !intent.is_empty() && intent != fname {
                        intent.clone()
                    } else {
                        format!("Completed {fname}.")
                    };
                    self.emit(
                        "state",
                        json!({
                            "state": SessionState::Idle.as_str(),
                            "summary": summary,
                        }),
                    )
                    .await;
                    let _ = self.audit.log(
                        "task_complete",
                        &json!({
                            "summary": summary,
                            "steps_executed": *steps_executed,
                            "interaction_id": last_interaction_id.clone(),
                            "model": active_model.clone(),
                            "single_turn_done": true,
                        }),
                        false,
                    );
                    return Ok(TaskResult {
                        status: "completed".to_string(),
                        summary,
                        steps_executed: *steps_executed,
                        interaction_id: last_interaction_id.clone(),
                        yield_category: None,
                        error: None,
                        active_model: Some(active_model.clone()),
                    });
                }

                // Multi-action batch optimization: only capture verification screenshot on the
                // final action of a batch or explicit `take_screenshot`.
                let should_capture = is_last_call || fname == "take_screenshot";
                let settle_ms = if should_capture {
                    settle_delay_ms_for_action(fname)
                } else {
                    10
                };
                if settle_ms > 0 && self.sleep_interruptible(Duration::from_millis(settle_ms)).await
                {
                    let _ = self.backend.release_all_inputs().await;
                    return Ok(self.aborted_result(
                        *steps_executed,
                        last_interaction_id.clone(),
                        Some(active_model.clone()),
                        &format!("Aborted after {fname}"),
                    ));
                }

                let mut result_blocks = vec![json!({
                    "type": "text",
                    "text": Value::Object(action_meta).to_string(),
                })];
                if should_capture {
                    let frame = self
                        .backend
                        .capture_frame(
                            &target_display.name,
                            DEFAULT_CAPTURE_LONG_EDGE,
                            "jpeg",
                            DEFAULT_CAPTURE_JPEG_QUALITY,
                            true,
                        )
                        .await?;
                    last_frame_bytes = frame.data.clone();
                    result_blocks.push(json!({
                        "type": "image",
                        "mime_type": frame.mime_type,
                        "data": BASE64.encode(&frame.data),
                    }));
                }

                function_responses.push(json!({
                    "type": "function_result",
                    "name": fname,
                    "call_id": call_id,
                    "result": result_blocks,
                }));
            }

            if self.abort_flag.load(Ordering::SeqCst) {
                let _ = self.backend.release_all_inputs().await;
                return Ok(self.aborted_result(
                    *steps_executed,
                    last_interaction_id.clone(),
                    Some(active_model.clone()),
                    "Aborted by user override",
                ));
            }

            let mut next_interaction: Option<InteractionResponse> = None;
            for attempt in 0..3 {
                match Self::call_turn(
                    turn_backend,
                    active_model,
                    &tools,
                    Value::Array(function_responses.clone()),
                    None,
                    last_interaction_id.as_deref(),
                    false,
                )
                .await
                {
                    Ok(resp) => {
                        next_interaction = Some(resp);
                        break;
                    }
                    Err(err) => {
                        let err_str = err.to_string();
                        if err.is_prompt_injection() {
                            let _ = self.backend.release_all_inputs().await;
                            let _ = self.audit.log(
                                "prompt_injection_blocked",
                                &json!({ "model": active_model.clone(), "error": err_str }),
                                false,
                            );
                            self.emit(
                                "state",
                                json!({
                                    "state": SessionState::Stopped.as_str(),
                                    "reason": PROMPT_INJECTION_SUMMARY,
                                }),
                            )
                            .await;
                            return Ok(TaskResult {
                                status: "blocked".to_string(),
                                summary: PROMPT_INJECTION_SUMMARY.to_string(),
                                steps_executed: *steps_executed,
                                interaction_id: last_interaction_id.clone(),
                                yield_category: None,
                                error: Some(err_str),
                                active_model: Some(active_model.clone()),
                            });
                        }
                        if attempt < 2 && err.is_retryable() {
                            let backoff_ms = 800 * (attempt as u64 + 1);
                            if self
                                .sleep_interruptible(Duration::from_millis(backoff_ms))
                                .await
                            {
                                let _ = self.backend.release_all_inputs().await;
                                return Ok(self.aborted_result(
                                    *steps_executed,
                                    last_interaction_id.clone(),
                                    Some(active_model.clone()),
                                    "Aborted by user override",
                                ));
                            }
                            continue;
                        }
                        return Ok(TaskResult {
                            status: "error".to_string(),
                            summary: format!(
                                "Gemini API error during continuation ({active_model}): {err_str}"
                            ),
                            steps_executed: *steps_executed,
                            interaction_id: last_interaction_id.clone(),
                            yield_category: None,
                            error: Some(err_str),
                            active_model: Some(active_model.clone()),
                        });
                    }
                }
            }

            interaction = next_interaction.expect("loop either broke or returned");
            if !interaction.id.is_empty() {
                *last_interaction_id = Some(interaction.id.clone());
            }
        }

        Ok(TaskResult {
            status: "max_steps".to_string(),
            summary: format!("Reached turn limit ({}) before completion.", opts.max_steps),
            steps_executed: *steps_executed,
            interaction_id: last_interaction_id.clone(),
            yield_category: None,
            error: None,
            active_model: Some(active_model.clone()),
        })
    }

    async fn run_guide(&self, question_or_goal: &str, opts: RunOptions) -> TaskResult {
        self.clear_abort();

        let (mut turn_backend, requested_model, candidates) =
            match self.build_turn_backend(&opts.model_tier_or_id, opts.allow_fallback) {
                Ok(v) => v,
                Err(err) => {
                    return TaskResult {
                        status: "error".to_string(),
                        summary: format!("Guidance error: {err}"),
                        steps_executed: 0,
                        interaction_id: None,
                        yield_category: None,
                        error: Some(err.to_string()),
                        active_model: None,
                    };
                }
            };

        let mut active_model = requested_model.clone();
        let tools = vec![annotate_screen_tool()];

        let result = self
            .run_guide_inner(
                question_or_goal,
                &opts,
                &mut turn_backend,
                &requested_model,
                &candidates,
                &tools,
                &mut active_model,
            )
            .await;

        match result {
            Ok(res) => res,
            Err(err) => {
                let _ = self.audit.log(
                    "task_error",
                    &json!({
                        "error": err.to_string(),
                        "steps_executed": 0,
                        "model": active_model,
                        "mode": "guide",
                    }),
                    false,
                );
                self.emit(
                    "state",
                    json!({
                        "state": SessionState::Stopped.as_str(),
                        "reason": format!("Task error: {err}"),
                    }),
                )
                .await;
                TaskResult {
                    status: "error".to_string(),
                    summary: format!("Guidance error: {err}"),
                    steps_executed: 0,
                    interaction_id: None,
                    yield_category: None,
                    error: Some(err.to_string()),
                    active_model: Some(active_model),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_guide_inner(
        &self,
        question_or_goal: &str,
        opts: &RunOptions,
        turn_backend: &mut TurnBackend,
        requested_model: &str,
        candidates: &[String],
        tools: &[Value],
        active_model: &mut String,
    ) -> anyhow::Result<TaskResult> {
        let target_display = self.backend.resolve_display(&opts.display_id).await?;
        self.emit(
            "state",
            json!({
                "state": SessionState::Guiding.as_str(),
                "model": requested_model,
                "display": target_display.name,
                "goal": question_or_goal,
            }),
        )
        .await;
        let _ = self.audit.log(
            "guide_start",
            &json!({
                "goal": question_or_goal,
                "model": requested_model,
                "display": target_display.name,
            }),
            false,
        );

        let frame = self
            .backend
            .capture_frame(
                &target_display.name,
                DEFAULT_CAPTURE_LONG_EDGE,
                "jpeg",
                DEFAULT_CAPTURE_JPEG_QUALITY,
                true,
            )
            .await?;
        let init_input = json!([
            { "type": "text", "text": question_or_goal },
            { "type": "image", "mime_type": frame.mime_type, "data": BASE64.encode(&frame.data) },
        ]);

        let (interaction_opt, chosen_model, early_result) = self
            .create_initial_with_fallback(
                turn_backend,
                candidates,
                tools,
                GUIDANCE_SYSTEM_INSTRUCTION,
                init_input,
                false,
                true,
            )
            .await?;
        *active_model = chosen_model;
        if let Some(res) = early_result {
            return Ok(res);
        }

        let interaction = interaction_opt.expect("interaction present");
        let mut last_interaction_id = (!interaction.id.is_empty()).then(|| interaction.id.clone());
        let mut rendered_count: usize = 0;
        let mut all_anns: Vec<Value> = Vec::new();
        let mut function_responses: Vec<Value> = Vec::new();

        let is_gemini_fast = matches!(turn_backend, TurnBackend::GeminiFast(_));
        let mut tool_summary = String::new();
        let mut tool_done: Option<bool> = None;

        for fc in interaction.function_calls() {
            if fc.name == "annotate_screen" {
                let anns = fc
                    .arguments
                    .get("annotations")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if tool_summary.is_empty() {
                    if let Some(s) = fc.arguments.get("summary").and_then(Value::as_str) {
                        if !s.trim().is_empty() {
                            tool_summary = s.trim().to_string();
                        }
                    }
                }
                if let Some(d) = fc.arguments.get("done").and_then(Value::as_bool) {
                    tool_done = Some(d);
                }
                rendered_count += anns.len();
                let count = anns.len();
                all_anns.extend(anns);
                function_responses.push(json!({
                    "type": "function_result",
                    "name": fc.name,
                    "call_id": fc.id,
                    "result": [{ "type": "text", "text": json!({ "rendered": count }).to_string() }],
                }));
            }
        }

        if !all_anns.is_empty() {
            self.emit(
                "annotations",
                json!({
                    "annotations": all_anns,
                    "clear_existing": true,
                    "ttl_ms": opts.ttl_ms,
                }),
            )
            .await;
            let _ = self.audit.log(
                "annotate_screen",
                &json!({ "count": all_anns.len(), "mode": "guide" }),
                false,
            );
        }

        let mut summary = if is_gemini_fast && !function_responses.is_empty() {
            let model_txt = interaction.model_output_text();
            if !tool_summary.is_empty() {
                tool_summary
            } else if !model_txt.is_empty() {
                model_txt
            } else {
                format!("Rendered {rendered_count} guidance annotation(s).")
            }
        } else if !function_responses.is_empty() {
            let followup = Self::call_turn(
                turn_backend,
                active_model,
                tools,
                Value::Array(function_responses),
                None,
                last_interaction_id.as_deref(),
                true,
            )
            .await?;
            if !followup.id.is_empty() {
                last_interaction_id = Some(followup.id.clone());
            }
            let ftxt = followup.model_output_text();
            if ftxt.is_empty() {
                interaction.model_output_text()
            } else {
                ftxt
            }
        } else {
            interaction.model_output_text()
        };

        if summary.is_empty() {
            summary = format!("Rendered {rendered_count} guidance annotation(s).");
        }

        let guide_done = tool_done.unwrap_or(all_anns.is_empty());
        self.emit(
            "guide_state",
            json!({
                "summary": summary,
                "done": guide_done,
                "annotations": all_anns,
                "display": target_display.name,
            }),
        )
        .await;

        self.emit(
            "state",
            json!({
                "state": SessionState::Idle.as_str(),
                "summary": summary,
            }),
        )
        .await;
        let _ = self.audit.log(
            "guide_complete",
            &json!({
                "summary": summary,
                "annotations": rendered_count,
                "model": active_model.clone(),
            }),
            false,
        );
        Ok(TaskResult {
            status: "completed".to_string(),
            summary,
            steps_executed: rendered_count,
            interaction_id: last_interaction_id,
            yield_category: None,
            error: None,
            active_model: Some(active_model.clone()),
        })
    }
}
