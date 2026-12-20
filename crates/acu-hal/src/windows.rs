//! Windows 10/11 native Hardware Abstraction Layer (Win32 GDI, SendInput, UIPI, WH_*_LL).

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use acu_proto::traits::BackendHooks;
use acu_proto::{
    ActionReceipt, ActiveWindowInfo, CapturedFrame, DisplayInfo, OverrideHook, PlatformBackend,
};
use anyhow::{bail, Result};
use async_trait::async_trait;
use image::{ImageBuffer, Rgb};
use serde_json::Value;
use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, MonitorFromPoint, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ, HMONITOR,
    MONITORINFOEXW, MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowTextW, GetWindowThreadProcessId, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_KEYDOWN, WM_MOUSEMOVE, WM_QUIT, WM_SYSKEYDOWN,
};

use crate::image_ops::{denormalize_point, transcode_captured_image};

/// Tag stamped on every synthetic `SendInput` event (`dwExtraInfo = "ACU1"`).
pub const ACU_EXTRA_INFO: usize = 0x4143_5531;

const ESCAPE_WINDOW: Duration = Duration::from_millis(400);
const DEFAULT_OVERRIDE_THRESHOLD_PX: f64 = 24.0;
const SYNTHETIC_GRACE: Duration = Duration::from_millis(80);
const WHEEL_DELTA: i32 = 120;
const MONITORINFOF_PRIMARY: u32 = 1;

static DPI_INIT: Once = Once::new();
static ACTIVE_HOOK_STATE: OnceLock<Mutex<Option<Arc<HookSharedState>>>> = OnceLock::new();

fn ensure_dpi_aware() {
    DPI_INIT.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

fn hook_state_slot() -> &'static Mutex<Option<Arc<HookSharedState>>> {
    ACTIVE_HOOK_STATE.get_or_init(|| Mutex::new(None))
}

fn monotonic_now_s() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Resolve a canonical key name to a Win32 Virtual-Key code.
pub fn resolve_windows_vk(key_name: &str) -> Option<u32> {
    if key_name == " " {
        return Some(0x20);
    }
    let trimmed = key_name.trim().to_ascii_lowercase();
    let normalized = trimmed.replace('-', "_");
    let lookup = |k: &str| -> Option<u32> {
        if k.len() == 1 {
            let b = k.as_bytes()[0];
            if b.is_ascii_digit() {
                return Some(0x30 + (b - b'0') as u32);
            }
            if b.is_ascii_lowercase() {
                return Some(0x41 + (b - b'a') as u32);
            }
        }
        Some(match k {
            "backspace" => 0x08,
            "tab" => 0x09,
            "return" | "enter" => 0x0D,
            "shift" | "shift_l" | "leftshift" => 0x10,
            "shift_r" | "rightshift" => 0xA1,
            "control" | "ctrl" | "control_l" | "ctrl_l" | "leftctrl" => 0x11,
            "control_r" | "ctrl_r" | "rightctrl" => 0xA3,
            "alt" | "option" | "alt_l" | "leftalt" => 0x12,
            "alt_r" | "rightalt" => 0xA5,
            "capslock" | "caps_lock" => 0x14,
            "escape" | "esc" => 0x1B,
            "space" | " " => 0x20,
            "pageup" | "page_up" | "prior" => 0x21,
            "pagedown" | "page_down" | "next" => 0x22,
            "end" => 0x23,
            "home" => 0x24,
            "left" | "arrowleft" => 0x25,
            "up" | "arrowup" => 0x26,
            "right" | "arrowright" => 0x27,
            "down" | "arrowdown" => 0x28,
            "print" | "printscreen" => 0x2C,
            "insert" => 0x2D,
            "delete" | "del" => 0x2E,
            "win" | "super" | "super_l" | "meta" | "meta_l" | "cmd" | "command" => 0x5B,
            "super_r" | "meta_r" => 0x5C,
            "f1" => 0x70, "f2" => 0x71, "f3" => 0x72, "f4" => 0x73,
            "f5" => 0x74, "f6" => 0x75, "f7" => 0x76, "f8" => 0x77,
            "f9" => 0x78, "f10" => 0x79, "f11" => 0x7A, "f12" => 0x7B,
            ";" | "semicolon" => 0xBA,
            "=" | "equal" => 0xBB,
            "," | "comma" => 0xBC,
            "-" | "minus" => 0xBD,
            "." | "period" => 0xBE,
            "/" | "slash" => 0xBF,
            "`" | "grave" => 0xC0,
            "[" | "bracketleft" => 0xDB,
            "\\" | "backslash" => 0xDC,
            "]" | "bracketright" => 0xDD,
            "'" | "apostrophe" => 0xDE,
            _ => return None,
        })
    };
    lookup(&trimmed)
        .or_else(|| lookup(&normalized))
        .or_else(|| lookup(&normalized.replace('_', "")))
}

/// Map multi-monitor global coordinates (including negative origins) onto `0..=65535`.
pub fn normalize_virtual_desktop_point(
    global_x: i32,
    global_y: i32,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
) -> (i32, i32) {
    let span_x = (vw - 1).max(1) as f64;
    let span_y = (vh - 1).max(1) as f64;
    let nx = (((global_x - vx) as f64 * 65535.0) / span_x).round() as i32;
    let ny = (((global_y - vy) as f64 * 65535.0) / span_y).round() as i32;
    (nx.clamp(0, 65535), ny.clamp(0, 65535))
}

fn utf16_slice_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn virtual_screen_bounds() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        (vx, vy, vw, vh)
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        bail!(
            "SendInput injected {sent}/{} events (target window may be elevated or blocked by UIPI).",
            inputs.len()
        );
    }
    Ok(())
}

fn mouse_input(flags: u32, dx: i32, dy: i32, mouse_data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: ACU_EXTRA_INFO,
            },
        },
    }
}

fn vk_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: ACU_EXTRA_INFO,
            },
        },
    }
}

fn unicode_input(code_unit: u16, key_up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: code_unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: ACU_EXTRA_INFO,
            },
        },
    }
}

fn mouse_button_flags(button: &str) -> (u32, u32) {
    match button.trim().to_ascii_lowercase().as_str() {
        "right" | "right_click" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" | "middle_click" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    }
}

struct EnumMonCtx {
    focused_mon: HMONITOR,
    displays: Vec<DisplayInfo>,
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let ctx = &mut *(lparam as *mut EnumMonCtx);
    let mut info: MONITORINFOEXW = zeroed();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _) == 0 {
        return 1;
    }
    let rc = info.monitorInfo.rcMonitor;
    let w = (rc.right - rc.left).max(1) as u32;
    let h = (rc.bottom - rc.top).max(1) as u32;

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
    let scale = (dpi_x as f64 / 96.0).max(1.0);

    let name_raw = utf16_slice_to_string(&info.szDevice);
    let idx = ctx.displays.len();
    let name = if name_raw.is_empty() {
        format!("DISPLAY{idx}")
    } else {
        name_raw
    };
    let is_focused = if !ctx.focused_mon.is_null() {
        hmon == ctx.focused_mon
    } else {
        (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0
    };

    ctx.displays.push(DisplayInfo {
        id: idx.to_string(),
        name,
        x: rc.left,
        y: rc.top,
        logical_width: w,
        logical_height: h,
        physical_width: w,
        physical_height: h,
        scale,
        is_focused,
        is_virtual: false,
    });
    1
}

struct HookSharedState {
    monitoring_active: AtomicBool,
    monitoring_virtual: AtomicBool,
    override_triggered: AtomicBool,
    last_escape: Mutex<Option<Instant>>,
    expected_pos: Mutex<Option<(f64, f64, Instant)>>,
    idle_pos: Mutex<Option<(f64, f64)>>,
    threshold_px: f64,
    tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
}

impl HookSharedState {
    fn new(threshold_px: f64) -> Self {
        Self {
            monitoring_active: AtomicBool::new(false),
            monitoring_virtual: AtomicBool::new(false),
            override_triggered: AtomicBool::new(false),
            last_escape: Mutex::new(None),
            expected_pos: Mutex::new(None),
            idle_pos: Mutex::new(None),
            threshold_px,
            tx: Mutex::new(None),
        }
    }

    fn check_double_escape(&self) -> bool {
        let now = Instant::now();
        let mut last = self.last_escape.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = *last {
            if now.duration_since(prev) <= ESCAPE_WINDOW {
                *last = None;
                return true;
            }
        }
        *last = Some(now);
        false
    }

    fn fire_override(&self, reason: String) {
        if self.override_triggered.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(tx) = self.tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(reason);
        }
    }
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam as u32 == WM_MOUSEMOVE {
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        if info.dwExtraInfo != ACU_EXTRA_INFO {
            let slot_opt = hook_state_slot()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(st) = slot_opt {
                if st.monitoring_active.load(Ordering::SeqCst)
                    && !st.monitoring_virtual.load(Ordering::SeqCst)
                    && !st.override_triggered.load(Ordering::SeqCst)
                {
                    let (gx, gy) = (info.pt.x as f64, info.pt.y as f64);
                    let exp_opt = *st.expected_pos.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((ex, ey, grace_until)) = exp_opt {
                        if Instant::now() >= grace_until {
                            let dist = (gx - ex).hypot(gy - ey);
                            if dist > st.threshold_px {
                                st.fire_override(format!(
                                    "USER_MOUSE_OVERRIDE (delta={dist:.1}px > {:.0}px)",
                                    st.threshold_px
                                ));
                            }
                        }
                    } else {
                        let mut idle = st.idle_pos.lock().unwrap_or_else(|e| e.into_inner());
                        match *idle {
                            None => *idle = Some((gx, gy)),
                            Some((ix, iy)) => {
                                let dist = (gx - ix).hypot(gy - iy);
                                if dist > st.threshold_px {
                                    st.fire_override(format!(
                                        "USER_MOUSE_OVERRIDE (delta={dist:.1}px > {:.0}px)",
                                        st.threshold_px
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn kbd_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let wp = wparam as u32;
        if wp == WM_KEYDOWN || wp == WM_SYSKEYDOWN {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            if info.dwExtraInfo != ACU_EXTRA_INFO && info.vkCode == VK_ESCAPE as u32 {
                let slot_opt = hook_state_slot()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(st) = slot_opt {
                    if st.check_double_escape() {
                        st.fire_override("USER_DOUBLE_ESCAPE".to_string());
                    }
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

struct GdiCaptureGuard {
    hdc_screen: HDC,
    hdc_mem: HDC,
    hbmp: *mut c_void,
    old_obj: HGDIOBJ,
}

impl Drop for GdiCaptureGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.hdc_mem.is_null() && !self.old_obj.is_null() {
                SelectObject(self.hdc_mem, self.old_obj);
            }
            if !self.hbmp.is_null() {
                DeleteObject(self.hbmp);
            }
            if !self.hdc_mem.is_null() {
                DeleteDC(self.hdc_mem);
            }
            if !self.hdc_screen.is_null() {
                ReleaseDC(null_mut(), self.hdc_screen);
            }
        }
    }
}

fn capture_display_gdi(disp: &DisplayInfo) -> Result<Vec<u8>> {
    ensure_dpi_aware();
    let w = disp.physical_width.max(1) as i32;
    let h = disp.physical_height.max(1) as i32;

    unsafe {
        let hdc_screen = GetDC(null_mut());
        if hdc_screen.is_null() {
            bail!("GetDC(NULL) failed on Windows");
        }
        let mut guard = GdiCaptureGuard {
            hdc_screen,
            hdc_mem: null_mut(),
            hbmp: null_mut(),
            old_obj: null_mut(),
        };
        guard.hdc_mem = CreateCompatibleDC(hdc_screen);
        if guard.hdc_mem.is_null() {
            bail!("CreateCompatibleDC failed on Windows");
        }
        guard.hbmp = CreateCompatibleBitmap(hdc_screen, w, h);
        if guard.hbmp.is_null() {
            bail!("CreateCompatibleBitmap({w}x{h}) failed on Windows");
        }
        guard.old_obj = SelectObject(guard.hdc_mem, guard.hbmp);

        if BitBlt(guard.hdc_mem, 0, 0, w, h, hdc_screen, disp.x, disp.y, SRCCOPY) == 0 {
            bail!("BitBlt capture failed for display {}", disp.name);
        }

        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            guard.hdc_mem,
            guard.hbmp,
            0,
            h as u32,
            bgra.as_mut_ptr() as *mut c_void,
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            bail!("GetDIBits failed for display {}", disp.name);
        }

        // Convert BGRA -> RGB and encode PNG for transcode_captured_image.
        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for px in bgra.chunks_exact(4) {
            rgb.push(px[2]);
            rgb.push(px[1]);
            rgb.push(px[0]);
        }
        let img = ImageBuffer::<Rgb<u8>, _>::from_raw(w as u32, h as u32, rgb)
            .ok_or_else(|| anyhow::anyhow!("failed to construct RGB image buffer"))?;
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)?;
        Ok(out.into_inner())
    }
}

pub struct WindowsBackend {
    hook_state: Arc<HookSharedState>,
    hooks: Mutex<BackendHooks>,
    held_buttons: Mutex<HashSet<String>>,
    held_keys: Mutex<HashSet<u16>>,
    hook_thread_id: AtomicU32,
    hook_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    override_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Default for WindowsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsBackend {
    pub fn new() -> Self {
        ensure_dpi_aware();
        Self {
            hook_state: Arc::new(HookSharedState::new(DEFAULT_OVERRIDE_THRESHOLD_PX)),
            hooks: Mutex::new(BackendHooks::default()),
            held_buttons: Mutex::new(HashSet::new()),
            held_keys: Mutex::new(HashSet::new()),
            hook_thread_id: AtomicU32::new(0),
            hook_thread: Mutex::new(None),
            override_task: Mutex::new(None),
        }
    }

    fn record_expected_global(&self, gx: i32, gy: i32) {
        *self.hook_state.expected_pos.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((gx as f64, gy as f64, Instant::now() + SYNTHETIC_GRACE));
    }

    fn move_to_display_norm(&self, nx: f64, ny: f64, disp: &DisplayInfo) -> Result<(i32, i32)> {
        let (lx, ly) = denormalize_point(nx, ny, disp);
        let gx = disp.x + lx;
        let gy = disp.y + ly;
        let (vx, vy, vw, vh) = virtual_screen_bounds();
        let (vx_n, vy_n) = normalize_virtual_desktop_point(gx, gy, vx, vy, vw, vh);
        self.record_expected_global(gx, gy);
        let evt = mouse_input(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            vx_n,
            vy_n,
            0,
        );
        send_inputs(&[evt])?;
        Ok((lx, ly))
    }

    async fn emit_cursor_event(&self, kind: &str, x: i32, y: i32, intent: &str) {
        let cb = self
            .hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_cursor_event
            .clone();
        if let Some(cb) = cb {
            cb(kind.to_string(), x, y, intent.to_string()).await;
        }
    }
}

#[async_trait]
impl PlatformBackend for WindowsBackend {
    fn platform_name(&self) -> &'static str {
        "Windows"
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>> {
        ensure_dpi_aware();
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let focused_mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let mut ctx = EnumMonCtx {
                focused_mon,
                displays: Vec::new(),
            };
            let ok = EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(enum_monitor_proc),
                (&mut ctx as *mut EnumMonCtx) as LPARAM,
            );
            if ok == 0 {
                bail!("EnumDisplayMonitors failed on Windows");
            }
            if !ctx.displays.is_empty() && !ctx.displays.iter().any(|d| d.is_focused) {
                ctx.displays[0].is_focused = true;
            }
            Ok(ctx.displays)
        }
    }

    async fn get_cursor_pos(&self) -> Result<(f64, f64)> {
        ensure_dpi_aware();
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) == 0 {
                bail!("GetCursorPos failed on Windows");
            }
            Ok((pt.x as f64, pt.y as f64))
        }
    }

    async fn get_active_window(&self) -> Result<ActiveWindowInfo> {
        ensure_dpi_aware();
        unsafe {
            let hwnd: HWND = GetForegroundWindow();
            if hwnd.is_null() {
                return Ok(ActiveWindowInfo::default());
            }

            let mut title_buf = vec![0u16; 512];
            let tlen = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
            let title = if tlen > 0 {
                String::from_utf16_lossy(&title_buf[..tlen as usize])
            } else {
                String::new()
            };

            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);

            let mut app_class = String::new();
            if pid != 0 {
                let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !proc_h.is_null() {
                    let mut path_buf = vec![0u16; 1024];
                    let mut size = path_buf.len() as u32;
                    let exe_name = if QueryFullProcessImageNameW(
                        proc_h,
                        0,
                        path_buf.as_mut_ptr(),
                        &mut size,
                    ) != 0
                    {
                        let full = String::from_utf16_lossy(&path_buf[..size as usize]);
                        std::path::Path::new(&full)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_else(|| full.to_ascii_lowercase())
                    } else {
                        String::new()
                    };

                    let mut elevated = false;
                    let mut token_h: *mut c_void = null_mut();
                    if OpenProcessToken(proc_h, TOKEN_QUERY, &mut token_h) != 0 {
                        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
                        let mut ret_len: u32 = 0;
                        if GetTokenInformation(
                            token_h,
                            TokenElevation,
                            (&mut elev as *mut TOKEN_ELEVATION) as *mut c_void,
                            size_of::<TOKEN_ELEVATION>() as u32,
                            &mut ret_len,
                        ) != 0
                        {
                            elevated = elev.TokenIsElevated != 0;
                        }
                        CloseHandle(token_h);
                    }
                    CloseHandle(proc_h);

                    app_class = if elevated {
                        if exe_name.is_empty() {
                            "uac-elevated".to_string()
                        } else {
                            format!("uac-elevated:{exe_name}")
                        }
                    } else {
                        exe_name
                    };
                }
            }

            Ok(ActiveWindowInfo {
                title,
                app_class,
                pid: if pid != 0 { Some(pid as i64) } else { None },
                address: format!("0x{:x}", hwnd as usize),
                display_name: String::new(),
                floating: false,
            })
        }
    }

    async fn capture_frame(
        &self,
        display_id: &str,
        max_long_edge: u32,
        output_format: &str,
        jpeg_quality: u8,
        clean: bool,
    ) -> Result<CapturedFrame> {
        let disp = self.resolve_display(display_id).await?;
        let (before, after) = {
            let h = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            if clean && !disp.is_virtual {
                (h.before_clean_capture.clone(), h.after_clean_capture.clone())
            } else {
                (None, None)
            }
        };

        if let Some(cb) = before {
            let _ = cb().await;
        }
        let disp_clone = disp.clone();
        let raw_res = tokio::task::spawn_blocking(move || capture_display_gdi(&disp_clone)).await;
        if let Some(cb) = after {
            let _ = cb().await;
        }
        let raw_png = raw_res??;
        let fmt = if output_format.eq_ignore_ascii_case("jpeg") {
            "jpeg"
        } else {
            "png"
        };
        let (data, mime_type, width, height) =
            transcode_captured_image(&raw_png, max_long_edge, fmt, jpeg_quality)?;

        Ok(CapturedFrame {
            display: disp,
            data,
            mime_type,
            width,
            height,
            timestamp_s: monotonic_now_s(),
        })
    }

    async fn actuate(&self, action: &str, args: &Value, display: &DisplayInfo) -> Result<ActionReceipt> {
        ensure_dpi_aware();
        let intent = args.get("intent").and_then(Value::as_str).unwrap_or("");
        let nx = args.get("x").and_then(Value::as_f64).unwrap_or(500.0);
        let ny = args.get("y").and_then(Value::as_f64).unwrap_or(500.0);

        match action {
            "take_screenshot" => Ok(ActionReceipt::ok(action)),
            "wait" => {
                let secs = args
                    .get("seconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.5)
                    .clamp(0.0, 10.0);
                let deadline = Instant::now() + Duration::from_secs_f64(secs);
                while Instant::now() < deadline {
                    if self.hook_state.override_triggered.load(Ordering::SeqCst) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Ok(ActionReceipt::ok(action))
            }
            "move" => {
                let (lx, ly) = self.move_to_display_norm(nx, ny, display)?;
                self.emit_cursor_event("move", nx.round() as i32, ny.round() as i32, intent)
                    .await;
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(lx),
                    actual_y: Some(ly),
                    details: Default::default(),
                })
            }
            "click" | "double_click" | "triple_click" | "right_click" | "middle_click" => {
                let (lx, ly) = self.move_to_display_norm(nx, ny, display)?;
                let (down, up) = mouse_button_flags(action);
                let count = match action {
                    "double_click" => 2,
                    "triple_click" => 3,
                    _ => 1,
                };
                self.emit_cursor_event("click", nx.round() as i32, ny.round() as i32, intent)
                    .await;
                for i in 0..count {
                    send_inputs(&[mouse_input(down, 0, 0, 0)])?;
                    tokio::time::sleep(Duration::from_millis(12)).await;
                    send_inputs(&[mouse_input(up, 0, 0, 0)])?;
                    if i + 1 < count {
                        tokio::time::sleep(Duration::from_millis(45)).await;
                    }
                }
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(lx),
                    actual_y: Some(ly),
                    details: Default::default(),
                })
            }
            "mouse_down" => {
                let (lx, ly) = self.move_to_display_norm(nx, ny, display)?;
                let btn = args.get("button").and_then(Value::as_str).unwrap_or("left");
                let (down, _) = mouse_button_flags(btn);
                send_inputs(&[mouse_input(down, 0, 0, 0)])?;
                self.held_buttons
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(btn.to_ascii_lowercase());
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(lx),
                    actual_y: Some(ly),
                    details: Default::default(),
                })
            }
            "mouse_up" => {
                let (lx, ly) = self.move_to_display_norm(nx, ny, display)?;
                let btn = args.get("button").and_then(Value::as_str).unwrap_or("left");
                let (_, up) = mouse_button_flags(btn);
                send_inputs(&[mouse_input(up, 0, 0, 0)])?;
                self.held_buttons
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&btn.to_ascii_lowercase());
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(lx),
                    actual_y: Some(ly),
                    details: Default::default(),
                })
            }
            "drag_and_drop" => {
                let sx = args.get("start_x").and_then(Value::as_f64).unwrap_or(nx);
                let sy = args.get("start_y").and_then(Value::as_f64).unwrap_or(ny);
                let ex = args.get("end_x").and_then(Value::as_f64).unwrap_or(nx);
                let ey = args.get("end_y").and_then(Value::as_f64).unwrap_or(ny);
                self.move_to_display_norm(sx, sy, display)?;
                self.emit_cursor_event("move", sx.round() as i32, sy.round() as i32, intent)
                    .await;
                send_inputs(&[mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0)])?;
                self.held_buttons
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert("left".to_string());
                let steps = 8usize;
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    let ix = sx + (ex - sx) * t;
                    let iy = sy + (ey - sy) * t;
                    self.move_to_display_norm(ix, iy, display)?;
                    tokio::time::sleep(Duration::from_millis(12)).await;
                }
                let (lx, ly) = self.move_to_display_norm(ex, ey, display)?;
                send_inputs(&[mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0)])?;
                self.held_buttons
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove("left");
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(lx),
                    actual_y: Some(ly),
                    details: Default::default(),
                })
            }
            "scroll" => {
                let (lx, ly) = self.move_to_display_norm(nx, ny, display)?;
                let dir = args
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("down")
                    .to_ascii_lowercase();
                let mag = args
                    .get("magnitude_in_pixels")
                    .or_else(|| args.get("amount"))
                    .and_then(Value::as_i64)
                    .unwrap_or(300)
                    .abs() as i32;
                let ticks = (mag / 100).max(1) * WHEEL_DELTA as i32;
                let (flag, delta) = match dir.as_str() {
                    "up" => (MOUSEEVENTF_WHEEL, ticks),
                    "down" => (MOUSEEVENTF_WHEEL, -ticks),
                    "left" => (MOUSEEVENTF_HWHEEL, -ticks),
                    "right" => (MOUSEEVENTF_HWHEEL, ticks),
                    _ => (MOUSEEVENTF_WHEEL, -ticks),
                };
                self.emit_cursor_event("scroll", nx.round() as i32, ny.round() as i32, intent)
                    .await;
                send_inputs(&[mouse_input(flag, 0, 0, delta as u32)])?;
                Ok(ActionReceipt {
                    action: action.to_string(),
                    executed: true,
                    actual_x: Some(lx),
                    actual_y: Some(ly),
                    details: Default::default(),
                })
            }
            "type" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                let mut inputs = Vec::with_capacity(text.len() * 2 + 2);
                for cu in text.encode_utf16() {
                    inputs.push(unicode_input(cu, false));
                    inputs.push(unicode_input(cu, true));
                }
                if args
                    .get("press_enter")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    inputs.push(vk_input(VK_RETURN, false));
                    inputs.push(vk_input(VK_RETURN, true));
                }
                for chunk in inputs.chunks(64) {
                    send_inputs(chunk)?;
                }
                Ok(ActionReceipt::ok(action))
            }
            "press_key" => {
                let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                let Some(vk) = resolve_windows_vk(key) else {
                    bail!("Unsupported Windows key name: {key:?}");
                };
                send_inputs(&[vk_input(vk as u16, false), vk_input(vk as u16, true)])?;
                Ok(ActionReceipt::ok(action))
            }
            "key_down" => {
                let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                let Some(vk) = resolve_windows_vk(key) else {
                    bail!("Unsupported Windows key name: {key:?}");
                };
                send_inputs(&[vk_input(vk as u16, false)])?;
                self.held_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(vk as u16);
                Ok(ActionReceipt::ok(action))
            }
            "key_up" => {
                let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                let Some(vk) = resolve_windows_vk(key) else {
                    bail!("Unsupported Windows key name: {key:?}");
                };
                send_inputs(&[vk_input(vk as u16, true)])?;
                self.held_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(vk as u16));
                Ok(ActionReceipt::ok(action))
            }
            "hotkey" => {
                let keys = args
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut vks = Vec::with_capacity(keys.len());
                for k in &keys {
                    let Some(vk) = resolve_windows_vk(k) else {
                        bail!("Unsupported Windows hotkey key: {k:?}");
                    };
                    vks.push(vk as u16);
                }
                let mut inputs = Vec::with_capacity(vks.len() * 2);
                for &vk in &vks {
                    inputs.push(vk_input(vk, false));
                }
                for &vk in vks.iter().rev() {
                    inputs.push(vk_input(vk, true));
                }
                send_inputs(&inputs)?;
                Ok(ActionReceipt::ok(action))
            }
            other => bail!("Unsupported desktop action: {other:?}"),
        }
    }

    async fn release_all_inputs(&self) -> Result<()> {
        let mut inputs = Vec::new();
        {
            let mut btns = self.held_buttons.lock().unwrap_or_else(|e| e.into_inner());
            for b in btns.drain() {
                let (_, up) = mouse_button_flags(&b);
                inputs.push(mouse_input(up, 0, 0, 0));
            }
        }
        {
            let mut keys = self.held_keys.lock().unwrap_or_else(|e| e.into_inner());
            for vk in keys.drain() {
                inputs.push(vk_input(vk, true));
            }
        }
        if !inputs.is_empty() {
            let _ = send_inputs(&inputs);
        }
        Ok(())
    }

    fn set_monitoring_active(&self, active: bool, virtual_display: bool) {
        self.hook_state
            .monitoring_active
            .store(active, Ordering::SeqCst);
        self.hook_state
            .monitoring_virtual
            .store(virtual_display, Ordering::SeqCst);
        if active {
            self.hook_state
                .override_triggered
                .store(false, Ordering::SeqCst);
            *self
                .hook_state
                .expected_pos
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *self
                .hook_state
                .idle_pos
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    fn notify_escape_pressed(&self) -> bool {
        self.hook_state.check_double_escape()
    }

    fn set_hooks(&self, hooks: BackendHooks) {
        *self.hooks.lock().unwrap_or_else(|e| e.into_inner()) = hooks;
    }

    async fn start_interrupt_watchdog(&self, on_override: OverrideHook) -> Result<()> {
        self.stop_interrupt_watchdog().await?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        *self.hook_state.tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        *hook_state_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(self.hook_state.clone());

        let fwd = tokio::spawn(async move {
            while let Some(reason) = rx.recv().await {
                on_override(reason).await;
            }
        });
        *self.override_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(fwd);

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<Result<u32>>();
        let handle = std::thread::Builder::new()
            .name("acu-win-hooks".to_string())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                let mouse_hook: HHOOK =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), null_mut(), 0);
                let kbd_hook: HHOOK =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(kbd_ll_proc), null_mut(), 0);
                if mouse_hook.is_null() && kbd_hook.is_null() {
                    let _ = tid_tx.send(Err(anyhow::anyhow!(
                        "SetWindowsHookExW failed for both WH_MOUSE_LL and WH_KEYBOARD_LL"
                    )));
                    return;
                }
                let _ = tid_tx.send(Ok(tid));
                let mut msg: MSG = zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {}
                if !mouse_hook.is_null() {
                    UnhookWindowsHookEx(mouse_hook);
                }
                if !kbd_hook.is_null() {
                    UnhookWindowsHookEx(kbd_hook);
                }
            })?;

        let tid = tid_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| anyhow::anyhow!("Timed out starting Win32 low-level input hooks"))??;
        self.hook_thread_id.store(tid, Ordering::SeqCst);
        *self.hook_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Ok(())
    }

    async fn stop_interrupt_watchdog(&self) -> Result<()> {
        self.hook_state
            .monitoring_active
            .store(false, Ordering::SeqCst);
        let tid = self.hook_thread_id.swap(0, Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        let hook_handle = self
            .hook_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = hook_handle {
            let _ = tokio::task::spawn_blocking(move || h.join()).await;
        }
        *self.hook_state.tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *hook_state_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(task) = self
            .override_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            task.abort();
        }
        Ok(())
    }

    async fn create_virtual_display(&self, _name: &str, _mode: &str) -> Result<DisplayInfo> {
        bail!(
            "Headless virtual displays on Windows require an indirect display driver \
             (e.g. IddSampleDriver / Parsec VDD)."
        )
    }

    async fn remove_virtual_display(&self, _name: &str) -> Result<()> {
        Ok(())
    }
}
