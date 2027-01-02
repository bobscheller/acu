"""Minimal zero-dependency client for `acu-mcp` (Streamable HTTP) and `acu-daemon` IPC."""

from __future__ import annotations

import json
import os
import socket
import urllib.error
import urllib.request
from typing import Any, Optional


class AcuRpcError(RuntimeError):
    """Raised when an `acu-mcp` or `acu-daemon` RPC call returns an error."""


class AcuClient:
    """Talks to `acu-mcp --transport http` over HTTP/HTTPS (e.g. Tailscale Serve)
    or directly to a local `acu-daemon` UNIX domain socket.
    """

    def __init__(
        self,
        mcp_url: Optional[str] = None,
        bearer_token: Optional[str] = None,
        socket_path: Optional[str] = None,
        timeout: float = 60.0,
    ) -> None:
        self.mcp_url = (mcp_url or os.environ.get("ACU_MCP_URL") or "").rstrip("/")
        self.bearer_token = bearer_token or os.environ.get("ACU_MCP_TOKEN") or ""
        self.socket_path = socket_path or os.environ.get("ACU_SOCKET") or ""
        self.timeout = timeout
        self._session_id: Optional[str] = None
        self._next_id = 1

    def _next_rpc_id(self) -> int:
        rid = self._next_id
        self._next_id += 1
        return rid

    def _post_mcp(self, payload: dict[str, Any]) -> dict[str, Any]:
        if not self.mcp_url:
            raise AcuRpcError("mcp_url is required for HTTP MCP calls")
        endpoint = self.mcp_url if self.mcp_url.endswith("/mcp") else f"{self.mcp_url}/mcp"
        data = json.dumps(payload).encode("utf-8")
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        }
        if self.bearer_token:
            headers["Authorization"] = f"Bearer {self.bearer_token}"
        if self._session_id:
            headers["Mcp-Session-Id"] = self._session_id

        req = urllib.request.Request(endpoint, data=data, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                sid = resp.headers.get("Mcp-Session-Id")
                if sid:
                    self._session_id = sid
                raw = resp.read().decode("utf-8")
                return json.loads(raw) if raw.strip() else {}
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")
            raise AcuRpcError(f"HTTP {exc.code} from {endpoint}: {body}") from exc

    def _call_unix(self, method: str, params: Optional[dict[str, Any]] = None) -> dict[str, Any]:
        path = self.socket_path
        if not path:
            runtime_dir = os.environ.get("XDG_RUNTIME_DIR", "/tmp")
            path = os.path.join(runtime_dir, "acu", "daemon.sock")
        payload = {
            "jsonrpc": "2.0",
            "id": self._next_rpc_id(),
            "method": method,
            "params": params or {},
        }
        raw = (json.dumps(payload) + "\n").encode("utf-8")
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(self.timeout)
            sock.connect(path)
            sock.sendall(raw)
            buf = b""
            while b"\n" not in buf:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                buf += chunk
        msg = json.loads(buf.decode("utf-8"))
        if "error" in msg and msg["error"] is not None:
            raise AcuRpcError(str(msg["error"]))
        return msg.get("result", {})

    def initialize(self) -> dict[str, Any]:
        """Perform MCP `initialize` handshake over Streamable HTTP."""
        return self._post_mcp(
            {
                "jsonrpc": "2.0",
                "id": self._next_rpc_id(),
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "adk-acu", "version": "0.3.0"},
                },
            }
        )

    def list_tools(self) -> list[dict[str, Any]]:
        resp = self._post_mcp(
            {"jsonrpc": "2.0", "id": self._next_rpc_id(), "method": "tools/list", "params": {}}
        )
        if "error" in resp and resp["error"] is not None:
            raise AcuRpcError(str(resp["error"]))
        return resp.get("result", {}).get("tools", [])

    def call_tool(self, name: str, arguments: Optional[dict[str, Any]] = None) -> dict[str, Any]:
        resp = self._post_mcp(
            {
                "jsonrpc": "2.0",
                "id": self._next_rpc_id(),
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments or {}},
            }
        )
        if "error" in resp and resp["error"] is not None:
            raise AcuRpcError(str(resp["error"]))
        result = resp.get("result", {})
        if result.get("isError"):
            raise AcuRpcError(f"Tool '{name}' failed: {result}")
        structured = result.get("structuredContent")
        if isinstance(structured, dict):
            return structured
        content = result.get("content", [])
        for item in content:
            if item.get("type") == "text":
                try:
                    return json.loads(item["text"])
                except (ValueError, KeyError):
                    return {"text": item.get("text", "")}
        return result

    def capture_state(self, display_id: str = "focused") -> dict[str, Any]:
        """Fetch latest screenshot & window metadata via MCP or local daemon."""
        if self.mcp_url:
            return self.call_tool(
                "acu_capture_desktop",
                {"display_id": display_id, "include_active_window": True},
            )
        return self._call_unix(
            "core.capturePreview",
            {"display": display_id, "clean": True},
        )

    def step_action(
        self,
        action: str,
        args: Optional[dict[str, Any]] = None,
        display_id: str = "focused",
    ) -> dict[str, Any]:
        if self.mcp_url:
            return self.call_tool(
                "acu_step_action",
                {"action": action, "args": args or {}, "display_id": display_id},
            )
        return self._call_unix(
            "core.stepAction",
            {"action": action, "args": args or {}, "display": display_id},
        )

    def execute_task(
        self,
        goal: str,
        target: Optional[str] = None,
        virtual_desktop: bool = False,
        model_tier: str = "fast",
        wait: bool = True,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "goal": goal,
            "model_tier": model_tier,
            "virtual_desktop": virtual_desktop,
            "wait": wait,
        }
        if target:
            payload["target"] = target
        if self.mcp_url:
            return self.call_tool("acu_execute_task", payload)
        return self._call_unix(
            "core.submitPrompt",
            {
                "goal": goal,
                "mode": "execute",
                "model": model_tier,
                "virtual_desktop": virtual_desktop,
                "target": target or "",
                "wait": wait,
            },
        )
