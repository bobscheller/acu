//! Cross-platform Hardware Abstraction Layer for display capture, input injection, and audio.

use std::sync::Arc;

use acu_proto::{AudioBackend, PlatformBackend};

pub mod audio;
pub mod hyprland;
pub mod image_ops;
pub mod recorder;
pub mod wayland_portal;
pub mod windows_sandbox;

#[cfg(target_os = "linux")]
pub mod wayland_ffi;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "windows")]
pub mod windows;

pub use audio::{detect_audio_tools, pcm16_rms};
pub use image_ops::{denormalize_point, transcode_captured_image};

/// Construct the default platform desktop HAL backend for the current environment.
pub fn create_backend() -> Arc<dyn PlatformBackend> {
    #[cfg(target_os = "macos")]
    {
        return Arc::new(macos::MacOSBackend::new());
    }
    #[cfg(target_os = "windows")]
    {
        return Arc::new(windows::WindowsBackend::new());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .ok()
            .filter(|s| !s.is_empty())
            .is_some()
        {
            Arc::new(hyprland::HyprlandBackend::new())
        } else {
            Arc::new(wayland_portal::WaylandPortalBackend::new())
        }
    }
}

/// Construct the default platform audio backend (PipeWire/PulseAudio on Linux, cpal WASAPI/CoreAudio elsewhere).
pub fn create_audio_backend() -> Arc<dyn AudioBackend> {
    #[cfg(target_os = "linux")]
    {
        match audio::PipeWireAudioBackend::new() {
            Ok(b) => Arc::new(b),
            Err(_) => Arc::new(audio::PipeWireAudioBackend::new_unavailable()),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Arc::new(audio::CpalAudioBackend::new())
    }
}
