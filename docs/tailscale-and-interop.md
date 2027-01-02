# Tailscale, Google ADK, and Microsoft Interop

`acu-mcp` supports the **Streamable HTTP MCP (`2025-03-26`)** transport in addition to stdio so remote orchestrators can drive desktop operators securely over **Tailscale**.

## 1. Run `acu-mcp` Behind Tailscale Serve (Recommended)

Keep `acu-mcp` bound to loopback (`127.0.0.1:8787`) and let Tailscale terminate HTTPS with your tailnet identity:

```bash
export ACU_MCP_TOKEN="$(openssl rand -hex 32)"
acu-mcp --transport http --bind 127.0.0.1:8787 --token-env ACU_MCP_TOKEN
```

In a second shell (one-time per host):

```bash
tailscale serve --https=443 http://127.0.0.1:8787
```

Your tailnet endpoint is now `https://<host>.<tailnet>.ts.net/mcp`.
`acu-mcp` refuses non-loopback binds (`0.0.0.0`, LAN IPs) unless a Bearer token is supplied via `--token-env` or `--token-file`.

## 2. Google Antigravity Remote MCP

Add the remote MCP server to your Antigravity MCP config:

```json
{
  "mcpServers": {
    "acu-remote": {
      "url": "https://<host>.<tailnet>.ts.net/mcp",
      "headers": {
        "Authorization": "Bearer ${ACU_MCP_TOKEN}"
      }
    }
  }
}
```

## 3. Google ADK (`integrations/adk-acu`)

The core Rust binaries remain 100% Python-free. To orchestrate `acu` from an always-on **Google ADK** service (e.g., on your Windows Dev Kit 2023 ARM64 or Linux host):

```bash
pip install -e "./integrations/adk-acu[adk]"
export ACU_MCP_URL="https://<host>.<tailnet>.ts.net/mcp"
export ACU_MCP_TOKEN="<your-256-bit-token>"
python integrations/adk-acu/examples/devkit_orchestrator.py
```

See `adk_acu.AcuComputer` (implements ADK `BaseComputer`) and `adk_acu.create_acu_mcp_toolset()`.

## 4. Google Chat Approval Cards (Headless SafetyGatekeeper)

When an unattended run triggers a `SafetyGatekeeper` confirmation (`confirm`), `acu-daemon` can dispatch an interactive **Google Chat Card v2** with HMAC-SHA256 one-time Approve/Deny links pointing to `/approvals/{request_id}`.

Configure in `~/.config/acu/settings.json` (or `%APPDATA%\acu\settings.json`):

```json
{
  "approvals": {
    "timeout_s": 120,
    "callback_base_url": "https://<host>.<tailnet>.ts.net",
    "channels": [
      {
        "id": "ops-chat",
        "name": "Ops Google Chat",
        "kind": "google_chat",
        "webhook_url": "https://chat.googleapis.com/v1/spaces/SPACE/messages?key=...&token=...",
        "enabled": true
      },
      {
        "id": "ops-teams",
        "name": "MS Teams (stub)",
        "kind": "ms_teams",
        "webhook_url": "https://outlook.office.com/webhook/...",
        "enabled": false
      },
      {
        "id": "ops-ntfy",
        "name": "ntfy (stub)",
        "kind": "ntfy",
        "webhook_url": "https://ntfy.sh/your-topic",
        "enabled": false
      },
      {
        "id": "ops-webhook",
        "name": "Signed Webhook (stub)",
        "kind": "generic_webhook",
        "webhook_url": "https://hooks.example.com/acu",
        "secret": "<hmac-secret>",
        "enabled": false
      }
    ]
  }
}
```

Notes:
- Webhook URL query secrets (`?key=...&token=...`) are masked in `settings.get` / `to_public_dict()` and never written to audit logs.
- `ms_teams`, `ntfy`, and `generic_webhook` are typed stubs in `v0.3.0`.
- If nobody approves before `timeout_s`, the action **fails closed (auto-deny)**.
- You can also inspect and answer prompts locally with `acu approvals list`, `acu approvals approve <id>`, or `acu approvals deny <id>`.

## 5. Microsoft Agent Framework, Copilot Studio & Foundry Local

Because `acu-mcp` implements standard Streamable HTTP MCP (`POST /mcp`, `GET /mcp` SSE, `DELETE /mcp`, `GET /healthz`), Microsoft enterprise hosts can connect directly without custom adapters:

- **Microsoft Agent Framework:** configure an `MCPStreamableHTTPTool` with URL `https://<host>.<tailnet>.ts.net/mcp` and header `Authorization: Bearer <token>`.
- **Copilot Studio:** register an MCP connector pointing at your tailnet/gateway HTTPS endpoint with Bearer token auth.
- **Foundry Local / Local `llama.cpp`:** point `acu` model routing at your local OpenAI-compatible endpoint in **Settings** while keeping real-time voice on Gemini 4 Live.
