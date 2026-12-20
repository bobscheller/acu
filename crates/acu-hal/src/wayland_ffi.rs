//! Safe Rust wrapper around the statically linked `acu_wl_input.c` Wayland virtual input FFI.

use std::ffi::{c_char, c_int, CString};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

/// Linux `input-event-codes.h` pointer buttons.
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;

/// Wayland `wl_pointer.axis` constants.
pub const AXIS_VERTICAL: u32 = 0;
pub const AXIS_HORIZONTAL: u32 = 1;

enum AcuWlCtx {}

extern "C" {
    fn acu_wl_create() -> *mut AcuWlCtx;
    fn acu_wl_destroy(ctx: *mut AcuWlCtx);
    fn acu_wl_has_protocols(ctx: *mut AcuWlCtx) -> c_int;
    fn acu_wl_refresh_outputs(ctx: *mut AcuWlCtx) -> c_int;
    fn acu_wl_pointer_move_abs(
        ctx: *mut AcuWlCtx,
        output_name: *const c_char,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> c_int;
    fn acu_wl_pointer_button(
        ctx: *mut AcuWlCtx,
        output_name: *const c_char,
        button_code: u32,
        pressed: u32,
    ) -> c_int;
    fn acu_wl_pointer_scroll(
        ctx: *mut AcuWlCtx,
        output_name: *const c_char,
        axis: u32,
        value_px: f64,
        discrete_steps: i32,
    ) -> c_int;
    fn acu_wl_key_evdev(ctx: *mut AcuWlCtx, evdev_code: u32, pressed: u32) -> c_int;
    fn acu_wl_type_utf8(ctx: *mut AcuWlCtx, utf8_text: *const c_char, delay_us: u32) -> c_int;
    fn acu_wl_release_all(ctx: *mut AcuWlCtx) -> c_int;
}

struct RawCtx(*mut AcuWlCtx);

// SAFETY: Access to `RawCtx` is strictly serialized by a `Mutex` inside `WaylandVirtualInput`,
// and `acu_wl_input.c` stores all mutable state inside `acu_wl_ctx_t` with no thread-local state.
unsafe impl Send for RawCtx {}

/// Protocol support flags returned by `acu_wl_has_protocols`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProtocolSupport {
    pub virtual_pointer: bool,
    pub virtual_keyboard: bool,
    pub seat: bool,
}

impl ProtocolSupport {
    pub fn all_ok(self) -> bool {
        self.virtual_pointer && self.virtual_keyboard && self.seat
    }
}

/// Thread-safe (`Send + Sync`) wrapper around a live Wayland virtual pointer/keyboard connection.
pub struct WaylandVirtualInput {
    inner: Mutex<Option<RawCtx>>,
}

impl WaylandVirtualInput {
    pub fn connect() -> Result<Self> {
        let ptr = unsafe { acu_wl_create() };
        if ptr.is_null() {
            bail!("Failed to connect to Wayland display (check WAYLAND_DISPLAY).");
        }
        Ok(Self {
            inner: Mutex::new(Some(RawCtx(ptr))),
        })
    }

    fn with_ctx<T>(&self, f: impl FnOnce(*mut AcuWlCtx) -> Result<T>) -> Result<T> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("WaylandVirtualInput mutex poisoned"))?;
        let Some(raw) = guard.as_ref() else {
            bail!("WaylandVirtualInput context is closed");
        };
        f(raw.0)
    }

    pub fn has_protocols(&self) -> ProtocolSupport {
        let flags = self
            .with_ctx(|ctx| Ok(unsafe { acu_wl_has_protocols(ctx) }))
            .unwrap_or(0);
        ProtocolSupport {
            virtual_pointer: (flags & 1) != 0,
            virtual_keyboard: (flags & 2) != 0,
            seat: (flags & 4) != 0,
        }
    }

    pub fn refresh_outputs(&self) -> Result<i32> {
        self.with_ctx(|ctx| {
            let rc = unsafe { acu_wl_refresh_outputs(ctx) };
            if rc < 0 {
                bail!("Failed to refresh Wayland outputs.");
            }
            Ok(rc)
        })
    }

    pub fn pointer_move_abs(
        &self,
        output_name: &str,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let c_out = CString::new(output_name).context("Invalid output name (interior NUL)")?;
        let ux = x.max(0) as u32;
        let uy = y.max(0) as u32;
        let uw = width.max(1);
        let uh = height.max(1);
        self.with_ctx(|ctx| {
            let rc = unsafe { acu_wl_pointer_move_abs(ctx, c_out.as_ptr(), ux, uy, uw, uh) };
            if rc != 0 {
                bail!("pointer_move_abs failed (output={output_name:?}).");
            }
            Ok(())
        })
    }

    pub fn pointer_button(&self, output_name: &str, button_code: u32, pressed: bool) -> Result<()> {
        let c_out = CString::new(output_name).context("Invalid output name (interior NUL)")?;
        let flag = u32::from(pressed);
        self.with_ctx(|ctx| {
            let rc = unsafe { acu_wl_pointer_button(ctx, c_out.as_ptr(), button_code, flag) };
            if rc != 0 {
                bail!("pointer_button failed (code={button_code}).");
            }
            Ok(())
        })
    }

    pub fn pointer_scroll(
        &self,
        output_name: &str,
        axis: u32,
        value_px: f64,
        discrete_steps: i32,
    ) -> Result<()> {
        let c_out = CString::new(output_name).context("Invalid output name (interior NUL)")?;
        self.with_ctx(|ctx| {
            let rc = unsafe {
                acu_wl_pointer_scroll(ctx, c_out.as_ptr(), axis, value_px, discrete_steps)
            };
            if rc != 0 {
                bail!("pointer_scroll failed.");
            }
            Ok(())
        })
    }

    pub fn key_evdev(&self, evdev_code: u32, pressed: bool) -> Result<()> {
        let flag = u32::from(pressed);
        self.with_ctx(|ctx| {
            let rc = unsafe { acu_wl_key_evdev(ctx, evdev_code, flag) };
            if rc != 0 {
                bail!("key_evdev failed (code={evdev_code}).");
            }
            Ok(())
        })
    }

    pub fn type_utf8(&self, text: &str, delay_us: u32) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let sanitized = text.replace('\0', "");
        if sanitized.is_empty() {
            return Ok(());
        }
        let c_text = CString::new(sanitized).context("Failed to convert UTF-8 text to CString")?;
        self.with_ctx(|ctx| {
            let rc = unsafe { acu_wl_type_utf8(ctx, c_text.as_ptr(), delay_us) };
            if rc != 0 {
                bail!("type_utf8 failed.");
            }
            Ok(())
        })
    }

    pub fn release_all(&self) -> Result<()> {
        self.with_ctx(|ctx| {
            let rc = unsafe { acu_wl_release_all(ctx) };
            if rc != 0 {
                bail!("release_all failed.");
            }
            Ok(())
        })
    }
}

impl Drop for WaylandVirtualInput {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(raw) = guard.take() {
                unsafe { acu_wl_destroy(raw.0) };
            }
        }
    }
}

fn lookup_evdev_key(key: &str) -> Option<u32> {
    let code = match key {
        "escape" | "esc" => 1,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "4" => 5,
        "5" => 6,
        "6" => 7,
        "7" => 8,
        "8" => 9,
        "9" => 10,
        "0" => 11,
        "-" | "minus" => 12,
        "=" | "equal" => 13,
        "backspace" => 14,
        "tab" => 15,
        "q" => 16,
        "w" => 17,
        "e" => 18,
        "r" => 19,
        "t" => 20,
        "y" => 21,
        "u" => 22,
        "i" => 23,
        "o" => 24,
        "p" => 25,
        "[" | "bracketleft" => 26,
        "]" | "bracketright" => 27,
        "return" | "enter" => 28,
        "control" | "ctrl" | "control_l" | "ctrl_l" | "leftctrl" => 29,
        "a" => 30,
        "s" => 31,
        "d" => 32,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        ";" | "semicolon" => 39,
        "'" | "apostrophe" => 40,
        "`" | "grave" => 41,
        "shift" | "shift_l" | "leftshift" => 42,
        "\\" | "backslash" => 43,
        "z" => 44,
        "x" => 45,
        "c" => 46,
        "v" => 47,
        "b" => 48,
        "n" => 49,
        "m" => 50,
        "," | "comma" => 51,
        "." | "period" => 52,
        "/" | "slash" => 53,
        "shift_r" | "rightshift" => 54,
        "alt" | "alt_l" | "leftalt" | "option" => 56,
        "space" | " " => 57,
        "capslock" | "caps_lock" => 58,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "numlock" => 69,
        "scrolllock" => 70,
        "f11" => 87,
        "f12" => 88,
        "control_r" | "ctrl_r" | "rightctrl" => 97,
        "print" | "printscreen" => 99,
        "alt_r" | "rightalt" => 100,
        "home" => 102,
        "up" | "arrowup" => 103,
        "pageup" | "page_up" | "prior" => 104,
        "left" | "arrowleft" => 105,
        "right" | "arrowright" => 106,
        "end" => 107,
        "down" | "arrowdown" => 108,
        "pagedown" | "page_down" | "next" => 109,
        "insert" => 110,
        "delete" | "del" => 111,
        "super" | "super_l" | "meta" | "meta_l" | "win" | "cmd" | "command" => 125,
        "super_r" | "meta_r" => 126,
        "menu" => 139,
        _ => return None,
    };
    Some(code)
}

/// Resolve a canonical key name (from Gemini Computer Use) to a Linux evdev key code.
pub fn resolve_evdev_key(name: &str) -> Option<u32> {
    if name == " " {
        return Some(57);
    }
    let trimmed = name.trim().to_ascii_lowercase();
    if let Some(code) = lookup_evdev_key(&trimmed) {
        return Some(code);
    }
    let normalized = trimmed.replace('-', "_");
    if let Some(code) = lookup_evdev_key(&normalized) {
        return Some(code);
    }
    let compact = normalized.replace('_', "");
    lookup_evdev_key(&compact)
}

/// Probe the current Wayland compositor for required virtual input protocols.
pub fn probe_wayland_input() -> Value {
    match WaylandVirtualInput::connect() {
        Ok(wl) => {
            let p = wl.has_protocols();
            json!({
                "ok": p.all_ok(),
                "mode": "static_ffi",
                "protocols": {
                    "virtual_pointer": p.virtual_pointer,
                    "virtual_keyboard": p.virtual_keyboard,
                    "seat": p.seat,
                }
            })
        }
        Err(_) => json!({
            "ok": false,
            "mode": "static_ffi",
            "protocols": {
                "virtual_pointer": false,
                "virtual_keyboard": false,
                "seat": false,
            }
        }),
    }
}

/// Best-effort release of all synthetic Wayland pointer buttons and keys.
pub fn release_all_best_effort() -> Result<()> {
    if let Ok(wl) = WaylandVirtualInput::connect() {
        let _ = wl.release_all();
    }
    Ok(())
}
