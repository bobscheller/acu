//! Shared protocol types, traits, config, settings, safety gatekeeper, audit logger, and IPC client.

pub mod audit;
pub mod config;
pub mod ipc;
pub mod models;
pub mod safety;
pub mod schemas;
pub mod settings;
pub mod skills;
pub mod testing;
pub mod traits;
pub mod url_guard;

pub use models::*;
pub use safety::SafetyGatekeeper;
pub use settings::SettingsManager;
pub use traits::{
    AfterCaptureHook, AudioBackend, BeforeCaptureHook, CursorEventHook, OverrideHook,
    PlatformBackend,
};
