//! Provider clients for Gemini 4 Interactions, Gemini 4 Live WS, OpenAI-compatible endpoints,
//! adaptive video frame encoding, and the grounded Computer Use execution runner.

pub mod gemini_interactions;
pub mod gemini_live;
pub mod openai_compat;
pub mod runner;
pub mod video_stream;

pub use gemini_interactions::{
    ping_gemini_interactions, ping_gemini_interactions_with_base_url, FunctionCallStep,
    GeminiInteractionsClient, InteractionResponse, InteractionsError, ParsedStep,
    DEFAULT_INTERACTIONS_BASE_URL,
};
pub use gemini_live::{
    probe_live_ws, probe_live_ws_with_url, BoxFut, GeminiLiveSessionManager, LiveCallbacks,
    DEFAULT_IDLE_HIBERNATE_S, DEFAULT_LIVE_WS_URL,
};
pub use openai_compat::{
    build_openai_desktop_tools, extract_json_tool_call_fallback, probe_openai_endpoint,
    prune_old_images, OpenAIChatInteractionAdapter,
};
pub use runner::{
    settle_delay_ms_for_action, ComputerUseRunner, ConfirmCallback, RunOptions,
    RunnerEventCallback, DEFAULT_CAPTURE_LONG_EDGE, PROMPT_INJECTION_SUMMARY,
};
pub use video_stream::{
    AdaptiveFrameEncoder, DEFAULT_ACTIVE_INTERVAL_S, DEFAULT_DELTA_THRESHOLD,
    DEFAULT_IDLE_HEARTBEAT_S, DEFAULT_JPEG_QUALITY, DEFAULT_MAX_LONG_EDGE,
};
