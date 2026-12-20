# Antigravity Computer Use (`acu`) — As-Built Engineering Specification

**Status:** Implemented v0.1.0 (Native Rust Workspace + Qt 6 Quick HUD + Arch `systemd --user` Package)  
**Primary Platform:** Omarchy Linux (Arch + Hyprland / Wayland)  
**Cross-Platform Targets:** Linux (Hyprland; generic Wayland Portal stub), macOS (14+), Windows (10/11)  
**Runtime Stack:** Rust `1.95+` (`tokio`, `reqwest`, `tokio-tungstenite`, `image`, `clap`), static Wayland C FFI (`acu_wl_input.c`), `@modelcontextprotocol/ext-apps`, Qt 6 Quick (`CMake`)  

---

## 1. Overview, Product Vision & Safety Boundaries

### 1.1 Product Vision
**Antigravity Computer Use (`acu`)** brings real-time, voice- and text-controlled desktop computer use—matching and extending the capabilities of **OpenAI Skydive**—into **Google Antigravity** (Antigravity App, IDE, `agy` CLI, and Antigravity Python SDK).

`acu` coordinates **two planes powered by standard Gemini 4 models**:

1. **Continuous Stream & Conversation Plane (`gemini-4-live`)**: Low-latency `v1beta` WebSocket audio + delta-gated desktop JPEG streaming (`proactive_video=True`), acoustic echo squelch with loud human barge-in breakthrough, blended voice/text steering, and `NON_BLOCKING` tool dispatch.
2. **Grounded Actuation & Guidance Plane (Gemini 4 Computer Use GA)**: High-precision `v1` `interactions.create` (`environment="desktop"`, `0..999` normalized coordinates, per-step `intent`, and `enable_prompt_injection_detection=True`) running on `gemini-4-hydrogen` (`fast`) by default and scaling to `gemini-4-neon` (`balanced`), `gemini-4-carbon` (`reasoning`), or `gemini-3.5-flash-lite` (`lite`).

### 1.2 Hard Safety Boundaries
- **No Anti-Bot / CAPTCHA Bypass:** `acu` never attempts to solve, click through, wait out, or bypass CAPTCHAs, proof-of-work gates, or human-verification challenges (reCAPTCHA, hCaptcha, Cloudflare Turnstile, Altcha). When encountered, `SafetyGatekeeper` or the model halts and yields via `yield_to_user`.
- **No Privilege or Vault Bypass:** `acu` never enters credentials into password vaults (`1Password`, `Bitwarden`, `KeePassXC`) or bypasses OS elevation prompts (`polkit`, `sudo`, `pinentry`, macOS `SecurityAgent`, Windows UAC). Live video automatically blacks out whenever a sensitive window is focused.
- **No Modification of System Vendor Files:** On Omarchy Linux, `acu` never modifies `/usr/share/omarchy/`; all integrations live in `~/.config/`, `~/.local/state/acu/`, `~/.gemini/config/plugins/acu/`, or an installable Arch package (`pkgbuild/PKGBUILD`).

---

## 2. Capability Matrix

| Capability | Design & Implementation in `acu` |
| :--- | :--- |
| **Live Voice + Proactive Desktop Video** | `gemini-4-live` WebSocket (`live_client.py` + `video_stream.py`) streaming delta-gated desktop JPEG frames (0.5 FPS idle heartbeat, ~3 FPS active) + 16 kHz PCM mic / 24 kHz PCM speaker (`audio.py`) with `thinking_level="minimal"` and `quick_hotkey` fast-path shortcuts. |
| **Acoustic Echo Squelch & Barge-In** | Playback duration clock (`AudioBackend.is_playing_output` + 450 ms tail) feeds digital silence while Gemini speaks to prevent self-interruption, while 2 consecutive loud chunks (`>= 0.14` RMS) flush playback immediately for human barge-in. |
| **Pixel-Accurate Desktop Actuation** | All 17 `ENVIRONMENT_DESKTOP` actions (`click`, `double_click`, `triple_click`, `middle_click`, `right_click`, `mouse_down`, `mouse_up`, `move`, `drag_and_drop`, `scroll`, `type`, `press_key`, `key_down`, `key_up`, `hotkey`, `wait`, `take_screenshot`) with automatic 429/503 model fallback. |
| **Guidance / Annotation Mode** | `annotate_screen` renders `highlight_box`, `arrow`, `callout`, `pulse_ring`, and numbered `step_badge` vectors on the click-through `OverlayCanvas.qml` without moving or seizing the user's mouse. |
| **Antigravity-Styled Draggable HUD & 4-Edge Pill** | Native Qt 6 Quick `ControlPill.qml` styled like Antigravity's dark rounded dialog (`#16161B`, `radius: 16`, `PillButton.qml` pills, smooth placeholder fade). Draggable anywhere on screen and minimizable to an ultra-slim (`5–8 px`) pill that snaps to the **top, bottom, left, or right** screen edge (`HudLayout`, persisted in `hud_layout.json`). |
| **Instant User Override (`< 50 ms`)** | Physical mouse movement `> 24 px` outside expected synthetic trajectory OR double-`Escape` (`Esc Esc` within `400 ms`) immediately releases all held buttons/keys (`release_all_inputs()`) and transitions to `PAUSED_BY_USER`. |
| **Single-Instance Process Safety** | Advisory file locks (`launcher.lock`, `daemon.sock.lock` / `daemon.lock`, and `QLockFile` `hud.lock`) prevent duplicate daemon or stacked HUD spawns under concurrent CLI/MCP polling. |
| **Isolated Headless Virtual Display** | On Omarchy/Hyprland, `--virtual` / `virtual_desktop=True` creates `ACU-Virtual` (`1920x1080@60`) via Hyprland IPC so GUI workflows and tests run off-screen without touching physical focus. |

---

## 3. Dual-Plane Gemini 4 Architecture

### 3.1 Stream & Conversation Plane (`gemini-4-live`)
- **Client:** `genai.Client(api_key=..., http_options={"api_version": "v1beta"})`, connecting via `client.aio.live.connect(model="gemini-4-live", config=...)`.
- **Audio:** 16-bit mono PCM @ `16000 Hz` input (`100 ms` / `3200`-byte chunks) and `24000 Hz` output (`PipeWireAudioBackend` on Linux, `SoundDeviceAudioBackend` on macOS/Windows, `MemoryAudioBackend` in tests). Closing mic mute immediately terminates `pw-record` / `RawInputStream` so OS mic-active indicators turn off.
- **Resilient `NON_BLOCKING` Tools (`schemas.py`):**
  1. `dispatch_desktop_goal(goal, mode="execute" | "guide", model_tier="fast" | "balanced" | "reasoning")`
  2. `annotate_screen(annotations, clear_existing=True, ttl_ms=15000)`
  3. `stop_desktop_goal(reason)`
  4. `quick_hotkey(keys, reason="")` *(direct `SafetyGatekeeper`-gated shortcut without a screenshot round-trip)*
  - *Cancellation resilience:* When `tool_call_cancellation` fires due to ambient noise during an in-flight `dispatch_desktop_goal`, `GeminiLiveSessionManager` keeps the desktop task running and delivers completion via `send_realtime_input(text="[System update — desktop task finished: ...]")`.
- **Long-Session & Idle Management:** Uses `ContextWindowCompressionConfig(sliding_window=SlidingWindow())`, `SessionResumptionConfig`, `go_away` reconnects, and 90-second muted idle standby hibernation (waking transparently on unmute or text input before the 120-second server idle cutoff).

### 3.2 Grounded Actuation Plane (`interactions.create`)

| Tier Key | Gemini Model ID | Default `thinking_level` | Primary Role |
| :--- | :--- | :--- | :--- |
| `fast` *(default)* | `gemini-4-hydrogen` | `low` | Low-latency everyday desktop clicking, typing, scrolling, and navigation |
| `balanced` | `gemini-4-neon` | `medium` | Multi-step IDE/browser workflows and default Guidance Mode analysis |
| `reasoning` | `gemini-4-carbon` | `high` | Dense or ambiguous UIs, multi-window debugging, recovery |
| `lite` | `gemini-3.5-flash-lite` | model default | High-quota fallback & lightweight API connectivity checks |

Fallback chain on HTTP `429` / `503` / `502` / `504`: `["gemini-4-hydrogen", "gemini-4-neon", "gemini-4-carbon", "gemini-3.5-flash-lite"]`.

Normalized `0..999` coordinates map to display-local logical pixels via `denormalize_point()` in `hal/base.py`:
$$\text{px} = \text{clamp}\left(\text{round}\left(\frac{x}{1000.0} \times W_{\text{logical}}\right), 0, W_{\text{logical}} - 1\right), \quad \text{py} = \text{clamp}\left(\text{round}\left(\frac{y}{1000.0} \times H_{\text{logical}}\right), 0, H_{\text{logical}} - 1\right)$$

---

## 4. Local IPC, Native HUD & Antigravity Plugin Architecture

### 4.1 `acu-core` JSON-RPC 2.0 Daemon (`daemon.py` & `ipc.py`)
- **Transport:**
  - *Linux / macOS:* UNIX domain socket at `$XDG_RUNTIME_DIR/acu/daemon.sock` (fallback `/tmp/acu-$UID/daemon.sock`), mode `0600`.
  - *Windows:* Named Pipe `\\.\pipe\acu-daemon-<username>`.
- **Daemon RPC Methods (`client -> core`):**
  - Health & State: `core.ping`, `core.status`, `core.dashboardSnapshot`, `core.listDisplays`, `core.activeWindow`, `core.capturePreview`, `core.recentAudit`, `core.shutdown`.
  - Settings & Providers: `core.getSettings`, `core.updateSettings`, `core.testEndpoint` (persisted to `~/.config/acu/settings.json` mode `0600`, supporting 6 theme presets, 15 color tokens, Gemini key management, OpenAI-compatible & LAN `llama.cpp` endpoints, and per-tier routing while keeping Gemini 4 Live for voice).
  - Execution & Guidance: `core.submitPrompt`, `core.runTask`, `core.stepAction`, `core.setAnnotations`, `core.clearAnnotations`.
  - Safety & Override: `core.confirmAction`, `core.pause`, `core.emergencyStop`, `core.escapePressed`.
  - HUD & Live Voice: `core.registerHud`, `core.togglePill`, `core.setPillVisible`, `core.startLive`, `core.stopLive`, `core.toggleLive`, `core.setMicMuted`, `core.toggleMic`, `core.sendLiveText`.
- **HUD Notifications & Bidirectional Requests (`core -> hud`):**
  - Notifications: `hud.setState`, `hud.setLiveState`, `hud.intent`, `hud.fallback`, `hud.moveAgentCursor`, `hud.showClickRipple`, `hud.setAnnotations`, `hud.clearAnnotations`, `hud.setPillVisible`, `hud.togglePill`, `hud.requestConfirmation`, `hud.restoreAfterCapture`.
  - Request: `hud.prepareCleanCapture` (waits `28 ms` for compositor frame flush before returning `{"clean": true}`).

### 4.2 Native Qt 6 Quick HUD (`hud/`, built with `CMake`)
- **`HudController` (`hud_controller.{h,cpp}`):** Translates JSON-RPC state, live voice transcripts, normalized cursor/ripple coordinates, and `ConfirmationCard` prompts into QML properties.
- **`HudLayout` (`hud_layout.{h,cpp}`):** Manages open dialog dragging, 4-edge minimized pill snapping (with corner hysteresis), tooltip screen-edge clamping, and JSON persistence (`~/.local/state/acu/hud_layout.json` on Linux; `AppLocalDataLocation/hud_layout.json` on macOS/Windows).
- **`OverlayHelper` (`overlay_helper.{h,cpp,mm}`):** Configures `LayerShellQt` surfaces on Wayland, `NSStatusWindowLevel` click-through `NSWindow`s on macOS, and `WS_EX_LAYERED | WS_EX_TRANSPARENT | WDA_EXCLUDEFROMCAPTURE` windows on Windows.
- **QML Views:** `PillButton.qml`, `ControlPill.qml`, `ConfirmationCard.qml`, `OverlayCanvas.qml` (including click-through `hudTooltip` rendered outside the `56 px` pill window bounds), and `AgentCursor.qml`.

### 4.3 Cross-Platform HAL (`core/acu_core/hal/`)
- **`BaseDesktopBackend` (`hal/base.py`):** Shared display resolution, clean-capture hook framing, `LANCZOS` PNG downscaling, `0..999` cursor telemetry emission, interruptible `wait`, and `Esc Esc` / override state machine.
- **`HyprlandBackend` (`hal/hyprland.py` + `wayland_native/acu_wl_input.c`):** Hyprland UNIX socket IPC (`j/monitors`, `j/activewindow`, `j/cursorpos`), `grim` capture, `ACU-Virtual` headless output creation, and zero-root `libacu_wl_input.so` (`zwlr_virtual_pointer_manager_v1` + `zwp_virtual_keyboard_manager_v1` with US-ASCII fast path and 30 ms drained chunked XKB Unicode keymaps).
- **`MacOSBackend` (`hal/macos.py`):** `Quartz` display enumeration, `screencapture -x -R`, `NSWorkspace` + `CGWindowListCopyWindowInfo` active window inspection, `CGEvent` injection tagged with `0x41435531` (`"ACU1"`), passive `CGEventTap` physical override listener, and TCC permission preflight checks.
- **`WindowsBackend` (`hal/windows.py`):** Per-Monitor DPI Aware v2 `EnumDisplayMonitors`, GDI `BitBlt`/`GetDIBits` PNG capture, `GetForegroundWindow` + `TokenElevation` UIPI guard (`uac-elevated:<exe>`), `SendInput` (`MOUSEEVENTF_VIRTUALDESK`, `KEYEVENTF_UNICODE`) tagged with `dwExtraInfo = 0x41435531`, and `WH_MOUSE_LL` / `WH_KEYBOARD_LL` physical override hooks.
- **`WaylandPortalBackend` (`hal/wayland_portal.py`):** Actionable diagnostic stub when running on non-Hyprland Linux desktops.

### 4.4 Antigravity Plugin & Single-File Control Center (`plugin/` & `mcp-app/`)
- **`acu-mcp` (`plugin/acu_mcp/server.py`):** Built on `mcp.server.MCPServer` (`mcp>=2.4.0`), exposing `acu_open_panel`, `acu_execute_task`, `acu_guide_user`, `acu_annotate_screen`, `acu_step_action`, `acu_capture_desktop`, `acu_session_control`, plus `APP_ONLY_META` UI polling/control tools backed by `core.dashboardSnapshot`.
- **Control Center (`ui://acu/control-center.html`):** TypeScript + Vite `vite-plugin-singlefile` bundle (`mcp-app/src/main.ts`) registered for both `aux_pane` and `global` Antigravity UI surfaces.

---

## 5. Repository Layout

```text
acu/
├── SPEC.md                          # As-built engineering specification
├── README.md                        # User, CLI, MCP, and developer documentation
├── pyproject.toml                   # Python package & pytest configuration (v0.1.0)
├── bin/
│   ├── build                        # Builds libacu_wl_input.so, acu-hud (CMake), mcp-app, and uv env
│   ├── test                         # Runs ctest offscreen Qt HUD tests + pytest suite
│   └── install                      # Syncs ~/.gemini/config/plugins/acu + builds Arch package
├── core/acu_core/
│   ├── models.py                    # Dataclasses, SessionState enum, Gemini 4 tier & fallback table
│   ├── config.py                    # Runtime paths, cross-platform file locks, API key resolution
│   ├── ipc.py                       # Lightweight UNIX socket / Windows Named Pipe JSON-RPC client
│   ├── lifecycle.py                 # Single-instance daemon & HUD process launcher/restarter
│   ├── schemas.py                   # Gemini Computer Use & NON_BLOCKING Live tool declarations
│   ├── safety.py                    # System instructions & deterministic SafetyGatekeeper
│   ├── audit.py                     # Redacting JSONL audit logger (~/.local/state/acu/audit/)
│   ├── video_stream.py              # AdaptiveFrameEncoder & privacy blackout JPEG renderer
│   ├── audio.py                     # AudioBackend + PipeWire, SoundDevice, and Memory drivers
│   ├── computer_use_loop.py         # ComputerUseRunner (`run` & `guide` loops)
│   ├── live_client.py               # GeminiLiveSessionManager (`gemini-4-live` supervisor)
│   ├── daemon.py                    # AcuDaemon JSON-RPC 2.0 server
│   ├── cli.py                       # `acu` CLI subcommands & `acu doctor` diagnostics
│   └── hal/
│       ├── base.py                  # PlatformBackend Protocol & shared BaseDesktopBackend
│       ├── factory.py               # Host OS / compositor backend factory
│       ├── hyprland.py              # Omarchy Linux (Hyprland / Wayland) backend
│       ├── macos.py                 # macOS 14+ Quartz / AppKit backend
│       ├── windows.py               # Windows 10/11 Win32 backend
│       ├── wayland_portal.py        # Non-Hyprland Linux diagnostic stub
│       └── wayland_native/          # C library (`acu_wl_input.c`) & ctypes wrapper (`wrapper.py`)
├── hud/
│   ├── CMakeLists.txt               # Cross-platform Qt 6 Quick + LayerShellQt + ctest build
│   └── src/
│       ├── main.cpp                 # Single-instance QLockFile + QML engine bootstrap
│       ├── theme.{h,cpp}            # Live Omarchy colors.toml & Hyprland rounding watcher
│       ├── ipc_client.{h,cpp}       # QLocalSocket JSON-RPC 2.0 client
│       ├── overlay_helper.{h,cpp,mm}# Wayland LayerShellQt / macOS NSWindow / Win32 helpers
│       ├── hud_layout.{h,cpp}       # Dragging, 4-edge pill docking, & hud_layout.json persistence
│       ├── hud_controller.{h,cpp}   # IPC-to-QML state, cursor, confirmation, & tooltip controller
│       └── qml/
│           ├── PillButton.qml       # Reusable Antigravity rounded pill button
│           ├── ControlPill.qml      # Draggable open HUD dialog + 4-edge minimized pill
│           ├── ConfirmationCard.qml # Pre-action Approve / Deny safety banner
│           ├── OverlayCanvas.qml    # Full-screen click-through vector annotations & tooltip
│           └── AgentCursor.qml      # Animated virtual pointer & click/scroll ripples
├── mcp-app/                         # Vite single-file Control Center (`src/main.ts`, `styles.css`)
├── plugin/                          # Antigravity plugin (`plugin.json`, `acu_mcp/`, skills, agents, rules)
├── pkgbuild/                        # Arch Linux package (`PKGBUILD`, `acu.desktop`, `acu.svg`)
└── tests/
    ├── conftest.py                  # Shared FakeDesktopBackend & synthetic PNG helpers
    ├── hud_tests/acu_hud_tests.cpp  # Offscreen Qt Quick / QTest integration suite
    └── test_*.py                    # Unit, IPC, cross-platform HAL, MCP stdio, and live Gemini tests
```
