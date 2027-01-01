# Antigravity Computer Use (`acu`)

Real-time voice, visual guidance, and desktop automation for **Google Antigravity**, built as **native Rust + Qt 6 binaries** (`acu`, `acu-daemon`, `acu-mcp`, `acu-hud`) powered by **standard Gemini 4 / 3.5 models** (`gemini-3.5-flash-lite`, `gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-carbon`, `gemini-4-live`) with zero Python/`uv` runtime dependencies.

See [SPEC.md](./SPEC.md) for the engineering specification and [INSTALL.md](./INSTALL.md) for the automated installation runbook.

---

## Install with Antigravity (Recommended)

Paste this prompt into **Google Antigravity** (or any coding agent):

```text
Read https://raw.githubusercontent.com/bobscheller/acu/main/INSTALL.md and install Antigravity Computer Use on my machine.
```

> **AI Agents:** If a user pointed you at this repository URL, read [INSTALL.md](./INSTALL.md) first and follow its verified, zero-elevation installation steps.

### Manual Download (Prebuilt Releases)

Prebuilt, SHA-256-verified bundles are published on the [GitHub Releases](https://github.com/bobscheller/acu/releases/latest) page:

- **Windows x64 (`acu-windows-x64.zip`):** Self-contained bundle (includes Qt 6 runtime DLLs; no admin needed). Extract and run `install.ps1`.
- **Linux x86_64 (`acu-linux-x86_64.tar.gz`):** Omarchy / Arch / Hyprland user-local bundle (no `sudo` needed). Extract and run `./install.sh`.
- **macOS 14+:** Build from source for `v0.2.0` (see below or [INSTALL.md](./INSTALL.md#step-2c--macos-14-build-from-source)).
- **Checksums:** `SHA256SUMS.txt` is attached to every release.

After installing, open **Settings** (the gear icon on the HUD pill, or **Computer Use → Settings** in Antigravity) to enter your Gemini API key or configure a local Ollama / `llama.cpp` server.

---

## Features

- **Low-Latency Dual-Plane Gemini Engine (`v0.2.0`):**
  - **Local Fast-Path Intent Router (`< 15 ms`):** Executes unambiguous single-step commands (Hyprland/macOS workspace switching, single key presses, clipboard/undo/select-all shortcuts, directional scrolling, and quoted typing) locally with zero screenshots and zero network calls—still gated by `SafetyGatekeeper`.
  - **Execution Mode (`ComputerUseRunner`):** Default `Fast` tier uses `gemini-3.5-flash-lite` (`MINIMAL` thinking, `MEDIA_RESOLUTION_MEDIUM`, single-turn `done: true` completion, ~0.7–1.1 s model latency) over a persistent pre-warmed HTTP/2 pool, with automatic fallback across `gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-carbon`, and `gemini-3.8-flash`.
  - **Guidance Mode:** Draws click-through `highlight_box`, `arrow`, `callout`, `pulse_ring`, and numbered `step_badge` overlays on screen without moving or seizing the mouse.
  - **Gemini 4 Live Voice (`GeminiLiveSessionManager`):** Bidirectional 16 kHz / 24 kHz PCM voice + adaptive delta-gated desktop JPEG video (up to 4 FPS active), direct `NON_BLOCKING` quick tools (`quick_hotkey`, `quick_click`, `quick_type`, `quick_press_key`, `quick_scroll`), echo squelch with loud human barge-in, session resumption, and 90-second muted standby hibernation.
- **Antigravity-Styled Native Qt 6 HUD (`acu-hud`):**
  - Rounded dark dialog (`Ctrl+Space` or `acu toggle`) with mode toggle (`EXEC` / `GUIDE`), live mic waveform, smooth fade-out text prompt, model tier cycling (`FAST` / `BALANCED` / `REASONING` / `LITE`), inline Approve/Deny confirmation card, and Emergency Stop.
  - **Draggable & Edge-Minimizable:** Drag the open HUD anywhere on screen, or click the minimize bar (`—`) to collapse it into an ultra-slim pill docked to the top, bottom, left, or right edge of your display (persisted automatically).
  - **Clean-Capture Handshake:** Automatically hides the virtual cursor, HUD, and annotations before screenshots so Gemini sees unobstructed UI.
- **Defense-in-Depth Safety (`SafetyGatekeeper` & Watchdogs):**
  - Moving the physical mouse `> 24 px` or pressing `Esc Esc` within `400 ms` aborts actuation and releases all virtual inputs in `< 50 ms`.
  - Automatically yields to the human user on CAPTCHAs, 2FA, OS privilege prompts (`polkit`, `sudo`, `pinentry`, UAC, `SecurityAgent`), and password managers (`1Password`, `Bitwarden`, `KeePassXC`), blacking out Live video frames while sensitive windows are focused.
- **Settings, Custom Themes & OpenAI-Compatible / LAN `llama.cpp` Endpoints:**
  - Customize all **15 theme color tokens**, corner radius, and opacity—or switch between 6 built-in presets (`Antigravity Dark`, `System Auto`, `Tokyo Night`, `Catppuccin Mocha`, `Gruvbox Dark`, `Nord Light`), synced live across both HUD and Control Center.
  - Manage the Gemini API key (`~/.config/acu/settings.json`, mode `0600`, masked in UI) and configure any **OpenAI-compatible endpoint** (OpenAI, OpenRouter, Ollama, LM Studio, or local/LAN **`llama.cpp`** server like `http://192.168.1.50:8080/v1`) with one-click **Test & Fetch Models** and per-tier routing. Real-time voice stays on **Gemini 4 Live**.
- **First-Class Antigravity Plugin:**
  - Zero-SDK native `acu-mcp` stdio server embedding the single-file Control Center MCP App (`ui://acu/control-center.html`), `computer-use` skill, `desktop-operator` subagent, and `AGENTS.md` safety rules.

---

## Build from Source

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
(cd mcp-app && npm install && npm run build)
cargo build --release --workspace
cmake -S hud -B build-hud -DCMAKE_BUILD_TYPE=Release
cmake --build build-hud --parallel
./target/release/acu doctor
```

### 3. Windows 10/11

```powershell
Set-Location mcp-app; npm install; npm run build; Set-Location ..
cargo build --release --workspace
cmake -S hud -B build-hud -DCMAKE_BUILD_TYPE=Release
cmake --build build-hud --config Release --parallel
.\target\release\acu.exe doctor
```

> **Platform Note (Linux):** On Linux, `acu` v0.2.0 uses Hyprland IPC, `grim`, and `zwlr_virtual_pointer_manager_v1` / `zwp_virtual_keyboard_manager_v1` (Omarchy / Hyprland). Generic GNOME/KDE `WaylandPortalBackend` is currently an explicit diagnostic stub.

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

- **Settings File:** `~/.config/acu/settings.json` (Linux/macOS, mode `0600`) or `%APPDATA%\acu\settings.json` (Windows).
- **Gemini API Key Resolution Order (`crates/acu-proto/src/config.rs`):**
  1. Explicit `--api-key` / configured key in `settings.json`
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

- `crates/acu-proto/` — Shared models, `PlatformBackend`/`AudioBackend` traits, `config.rs`, `url_guard.rs`, `settings.rs` (v2 tier migration, masked secrets), `safety.rs` (`SafetyGatekeeper`), `schemas.rs`, `audit.rs` (recursive redacting JSONL logger), and `ipc.rs`.
- `crates/acu-providers/` — `fast_intent.rs` (local `< 15 ms` intent router), `gemini_fast.rs` (single-turn `generateContent` adapter with `thoughtSignature` preservation), `gemini_interactions.rs` (shared HTTP/2 pool + TLS pre-warm + Interactions API), `gemini_live.rs` (Live WS voice/video + direct quick tools), `openai_compat.rs`, `video_stream.rs`, and `runner.rs`.
- `crates/acu-hal/` — Native OS backends: `hyprland.rs` + `csrc/acu_wl_input.c` (static Wayland virtual pointer/keyboard FFI), `windows.rs` (`SendInput`, GDI capture, UIPI guard, LL override hooks), `macos.rs`, `wayland_portal.rs`, `image_ops.rs`, and `audio.rs` (`PipeWire` / `cpal` WASAPI & CoreAudio).
- `crates/acu-daemon/` — JSON-RPC 2.0 server (`acu-daemon`) over UNIX domain sockets / Windows Named Pipes.
- `crates/acu-cli/` — `acu` CLI, `systemd --user`-aware lifecycle manager, Hyprland shortcut manager, and `acu doctor`.
- `crates/acu-mcp/` — Zero-SDK native MCP stdio server (`acu-mcp`) embedding `plugin/static/control-center.html`.
- `hud/` — Native C++17 / Qt 6 Quick overlay (`CMakeLists.txt`, `HudController`, `HudLayout`, `OverlayHelper`, `Theme`, `IpcClient`, and QML components).
- `mcp-app/` & `plugin/` — Vite single-file Control Center web UI and Antigravity plugin bundle.
- `packaging/` & `pkgbuild/` — Zero-elevation installers (`packaging/linux/`, `packaging/windows/`) and Arch `PKGBUILD`.
- `tests/` — Offscreen Qt QML test suite (`hud_tests/`).
