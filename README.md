# Antigravity Computer Use (`acu`)

Real-time voice, visual guidance, and desktop automation for **Google Antigravity**, built as **native Rust + Qt 6 binaries** (`acu`, `acu-daemon`, `acu-mcp`, `acu-hud`) powered by **standard Gemini 4 models** (`gemini-4-live`, `gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-carbon`, `gemini-3.5-flash-lite`) with zero Python/`uv` runtime dependencies.

See [SPEC.md](./SPEC.md) for the complete as-built engineering specification and IPC protocol reference.

---

## Features

- **Dual-Plane Gemini 4 Engine:**
  - **Execution Mode (`ComputerUseRunner.run`):** Pixel-accurate desktop control across all 17 `ENVIRONMENT_DESKTOP` actions (`0..999` normalized coordinates, automatic `429`/`503` model fallback, and prompt-injection detection).
  - **Guidance Mode (`ComputerUseRunner.guide`):** Draws click-through `highlight_box`, `arrow`, `callout`, `pulse_ring`, and numbered `step_badge` overlays on screen without moving or seizing the mouse.
  - **Gemini 4 Live Voice (`GeminiLiveSessionManager`):** Bidirectional 16 kHz / 24 kHz PCM voice + adaptive delta-gated desktop JPEG video (`0.5–3 FPS`), speaker-to-mic echo squelch with loud human barge-in, session resumption, and 90-second muted standby hibernation.
- **Antigravity-Styled Native Qt 6 HUD (`acu-hud`):**
  - Rounded dark dialog (`Ctrl+Space` or `acu toggle`) with mode toggle (`EXEC` / `GUIDE`), live mic waveform, smooth fade-out text prompt, model tier cycling (`FAST` / `BALANCED` / `REASONING` / `LITE`), inline Approve/Deny confirmation card, and Emergency Stop.
  - **Draggable & Edge-Minimizable:** Drag the open HUD anywhere on screen, or click the minimize bar (`—`) to collapse it into an ultra-slim (`5–8 px`) pill docked to the **top, bottom, left, or right** edge of your display (persisted automatically).
  - **Clean-Capture Handshake:** Automatically hides the virtual cursor, HUD, and annotations before screenshots so Gemini sees unobstructed UI.
- **Defense-in-Depth Safety (`SafetyGatekeeper` & Watchdogs):**
  - Moving the physical mouse `> 24 px` or pressing `Esc Esc` within `400 ms` aborts actuation and releases all virtual inputs in `< 50 ms`.
  - Automatically yields to the human user on CAPTCHAs, 2FA, OS privilege prompts (`polkit`, `sudo`, `pinentry`, UAC, `SecurityAgent`), and password managers (`1Password`, `Bitwarden`, `KeePassXC`), blacking out Live video frames while sensitive windows are focused.
- **Settings, Custom Themes & OpenAI-Compatible / LAN `llama.cpp` Endpoints:**
  - Open **Settings** via the **Settings** tab in the Antigravity Control Center OR the gear icon (`⚙`) on the Qt 6 HUD pill.
  - Customize all **15 theme color tokens**, corner radius, and opacity—or switch between 6 built-in presets (`Antigravity Dark`, `System Auto`, `Tokyo Night`, `Catppuccin Mocha`, `Gruvbox Dark`, `Nord Light`), synced live across both HUD and Control Center.
  - Manage the Gemini API key (`~/.config/acu/settings.json`, mode `0600`, masked in UI) and configure any **OpenAI-compatible endpoint** (OpenAI, OpenRouter, Ollama, LM Studio, or local/LAN **`llama.cpp`** server like `http://192.168.1.50:8080/v1`) with one-click **Test & Fetch Models** and per-tier routing (`Fast`, `Balanced`, `Reasoning`, `Lite`). Real-time voice stays on **Gemini 4 Live**.
- **First-Class Antigravity Plugin:**
  - `acu-mcp` stdio server, single-file Control Center MCP App (`ui://acu/control-center.html` for side pane and left sidebar), `computer-use` skill, `desktop-operator` subagent, and `AGENTS.md` safety rules.

---

## Quick Start

### 1. Omarchy Linux (Hyprland / Wayland)

```bash
# Build single-file MCP App HTML, Rust workspace (acu, acu-daemon, acu-mcp), and Qt 6 HUD
./bin/build

# Typecheck MCP App, run Qt offscreen HUD tests (ctest), and run Rust workspace tests
./bin/test

# Verify local display, static Wayland virtual input FFI, audio, HUD, and Gemini API connectivity
./target/release/acu doctor --check-api

# Install Antigravity plugin (~/.gemini/config/plugins/acu) & build Arch package
./bin/install

# Enable systemd --user login services (after installing the Arch package to /usr/bin)
systemctl --user daemon-reload
systemctl --user enable --now acu-daemon.service acu-hud.service
```

### 2. macOS 14+

```bash
cargo build --release --workspace
cmake -S hud -B build-hud -DCMAKE_BUILD_TYPE=Release
cmake --build build-hud --parallel
./target/release/acu doctor
```

### 3. Windows 10/11

```powershell
cargo build --release --workspace
cmake -S hud -B build-hud
cmake --build build-hud --config Release
.\target\release\acu.exe doctor
```

> **Platform Note (Linux):** On Linux, `acu` v0.1.0 uses Hyprland IPC, `grim`, and `zwlr_virtual_pointer_manager_v1` / `zwp_virtual_keyboard_manager_v1` (Omarchy / Hyprland). Generic GNOME/KDE `WaylandPortalBackend` is currently an explicit diagnostic stub.

---

## CLI Reference (`acu`)

| Command | Description |
| :--- | :--- |
| `acu doctor [--check-api] [--json]` | Validate OS HAL, screen capture, audio tools, `acu-hud`, and optional live Gemini API connectivity. |
| `acu start [--no-hud] [--hidden]` / `acu stop` / `acu status` | Manage `acu-daemon` and `acu-hud` (uses `systemctl --user` when the unit is installed). |
| `acu toggle` | Launch `acu-daemon` + `acu-hud` (if not running) or toggle the HUD between open dialog and edge pill. |
| `acu restart [--hidden] [--no-hud]` | Cleanly restart the single-instance daemon and HUD services/processes. |
| `acu run "<goal>" [--tier fast\|balanced\|reasoning\|lite] [--virtual] [--hud]` | Execute an autonomous desktop task (add `--virtual` on Hyprland to run on isolated `ACU-Virtual`). |
| `acu guide "<question>" [--ttl-ms 20000]` | Highlight and annotate UI elements visually without moving or clicking the mouse. |
| `acu live <start\|stop\|unmute\|mute\|toggle\|toggle-mic\|say\|status>` | Control a real-time `gemini-4-live` voice and desktop video session. |
| `acu clear` | Clear active Guidance Mode screen annotations. |
| `acu emergency-stop` | Immediately halt active tasks and release all virtual mouse buttons and keys. |
| `acu shortcut <status\|install\|remove> [--key "CTRL + SPACE"]` | Manage the global toggle shortcut in `~/.config/hypr/bindings.lua` on Omarchy. |
| `acu displays [--json]` / `acu capture --out shot.png` | Inspect detected monitors or save a clean display PNG screenshot. |

---

## Antigravity MCP Tools (`acu-mcp`)

| Tool | Purpose |
| :--- | :--- |
| `acu_open_panel` | Open the interactive **Computer Use Control Center** UI in Antigravity's side pane or sidebar. |
| `acu_execute_task` | Run a natural-language desktop goal (`virtual_desktop=True` runs headless on `ACU-Virtual`). |
| `acu_guide_user` | Run Guidance Mode to draw visual coaching annotations over the user's active screen. |
| `acu_annotate_screen` | Render explicit `0..999` vector annotations (`highlight_box`, `arrow`, `callout`, `pulse_ring`, `step_badge`). |
| `acu_step_action` | Execute a single `ENVIRONMENT_DESKTOP` action gated by `SafetyGatekeeper`. |
| `acu_capture_desktop` | Capture a JPEG preview of a display along with active window metadata. |
| `acu_session_control` | Inspect status/displays, pause, emergency-stop, toggle the HUD, or clear overlays. |

---

## Configuration & State Paths

- **API Key Resolution Order (`acu_core/config.py`):**
  1. Explicit `--api-key` / constructor argument
  2. `GEMINI_API_KEY` or `GOOGLE_API_KEY` environment variable
  3. `.env` in current working directory or project root
  4. `~/.config/gemini-api/config.yaml`
- **Environment Overrides:**
  - `ACU_SOCKET_PATH` — Override UNIX socket / Named Pipe endpoint path.
  - `ACU_AUDIT_DIR` — Override JSONL audit directory (default `~/.local/state/acu/audit/` on Linux).
  - `ACU_NO_AUTO_HUD=1` — Prevent `acu-mcp` from auto-launching `acu-hud` on first RPC.
- **HUD Layout Persistence:** `~/.local/state/acu/hud_layout.json` (Linux) or `AppLocalDataLocation/hud_layout.json` (macOS/Windows).

---

## Codebase Map

- `core/acu_core/` — Python daemon & dual-plane Gemini engine:
  - `daemon.py`, `ipc.py`, `lifecycle.py` — Table-driven JSON-RPC 2.0 server, lightweight client, and singleton process launcher.
  - `computer_use_loop.py`, `live_client.py`, `video_stream.py`, `audio.py`, `schemas.py` — Interactions API actuation/guidance runner, `gemini-4-live` WebSocket manager, delta-gated JPEG encoder, and cross-platform audio drivers.
  - `safety.py`, `audit.py`, `models.py`, `config.py`, `cli.py` — Deterministic safety gatekeeper, redacting JSONL audit logger, model routing, config paths, and CLI.
  - `hal/` — `BaseDesktopBackend` (`base.py`), `HyprlandBackend` (`hyprland.py` + `wayland_native/`), `MacOSBackend` (`macos.py`), `WindowsBackend` (`windows.py`), and `WaylandPortalBackend` (`wayland_portal.py`).
- `hud/` — Native C++17 / Qt 6 Quick overlay (`CMakeLists.txt`, `HudController`, `HudLayout`, `OverlayHelper`, `Theme`, `IpcClient`, and QML components `PillButton.qml`, `ControlPill.qml`, `ConfirmationCard.qml`, `OverlayCanvas.qml`, `AgentCursor.qml`).
- `mcp-app/` & `plugin/` — Vite single-file Control Center web UI and Antigravity plugin bundle (`acu-mcp`).
- `tests/` — Shared fixtures (`conftest.py`), Qt offscreen QML test suite (`hud_tests/`), and Python unit/integration tests.
