# Antigravity Computer Use (`acu`) Plugin

Bundles `acu-mcp`, the interactive **Computer Use Control Center** MCP App (`ui://acu/control-center.html`), the `computer-use` skill, the `desktop-operator` subagent, and safety rules for local desktop automation and guidance powered by standard Gemini 4 models.

## Included Components

- **MCP Server (`acu-mcp`):**
  - `acu_open_panel` — Opens the Control Center in the side pane (`aux_pane`) or left sidebar (`global`).
  - `acu_execute_task` — Autonomous Gemini 4 Computer Use loop (`fast` / `balanced` / `reasoning` / `lite`, optional `virtual_desktop=True`).
  - `acu_guide_user` & `acu_annotate_screen` — Non-intrusive vector Guidance overlays.
  - `acu_step_action` — Guarded single-step primitive action.
  - `acu_capture_desktop` — Clean JPEG preview + active window inspection.
  - `acu_session_control` — Session, display, annotation, HUD pill, and Gemini 4 Live voice control.
- **Skill:** `computer-use`
- **Agent:** `desktop-operator`
- **Rules:** `rules/AGENTS.md` (always-on safety boundaries)
