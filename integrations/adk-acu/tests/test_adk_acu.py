"""Unit tests for `adk-acu` against an in-process mock Streamable HTTP MCP server."""

from __future__ import annotations

import asyncio
import base64
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer

from adk_acu import AcuClient, AcuComputer, AcuRpcError


FAKE_PNG = base64.b64encode(b"\x89PNG\r\n\x1a\nfake").decode("ascii")


class _MockMcpHandler(BaseHTTPRequestHandler):
    expected_token = "secret-test-token"
    recorded: list[dict] = []

    def log_message(self, format, *args):  # noqa: A002
        return

    def do_POST(self):
        if self.path != "/mcp":
            self.send_response(404)
            self.end_headers()
            return
        auth = self.headers.get("Authorization", "")
        if auth != f"Bearer {self.expected_token}":
            self.send_response(401)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"error":"unauthorized"}')
            return
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        self.__class__.recorded.append(body)

        method = body.get("method")
        rid = body.get("id")
        if method == "initialize":
            result = {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}
        elif method == "tools/list":
            result = {"tools": [{"name": "acu_execute_task"}, {"name": "acu_capture_desktop"}]}
        elif method == "tools/call":
            params = body.get("params", {})
            tname = params.get("name")
            if tname == "acu_capture_desktop":
                result = {
                    "structuredContent": {
                        "preview": {
                            "display": {"width": 1920, "height": 1080},
                            "width": 1280,
                            "height": 720,
                            "mime_type": "image/jpeg",
                            "data_base64": FAKE_PNG,
                        },
                        "active_window": {"title": "Browser"},
                    }
                }
            else:
                result = {"structuredContent": {"status": "completed", "tool": tname}}
        else:
            result = {}

        resp = json.dumps({"jsonrpc": "2.0", "id": rid, "result": result}).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Mcp-Session-Id", "sess-123")
        self.end_headers()
        self.wfile.write(resp)


class AdkAcuTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = HTTPServer(("127.0.0.1", 0), _MockMcpHandler)
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def setUp(self):
        _MockMcpHandler.recorded.clear()

    def test_auth_failure_raises_rpc_error(self):
        client = AcuClient(
            mcp_url=f"http://127.0.0.1:{self.port}",
            bearer_token="wrong-token",
        )
        with self.assertRaises(AcuRpcError) as ctx:
            client.list_tools()
        self.assertIn("401", str(ctx.exception))

    def test_initialize_and_computer_roundtrip(self):
        client = AcuClient(
            mcp_url=f"http://127.0.0.1:{self.port}",
            bearer_token="secret-test-token",
        )
        init = client.initialize()
        self.assertEqual(init["result"]["protocolVersion"], "2025-03-26")
        self.assertEqual(client._session_id, "sess-123")

        tools = client.list_tools()
        self.assertEqual(len(tools), 2)

        computer = AcuComputer(client)
        w, h = asyncio.run(computer.screen_size())
        self.assertEqual((w, h), (1920, 1080))

        # 960/1920 -> 500, 540/1080 -> 500 in 0..999 normalized coordinates
        state = asyncio.run(computer.click_at(960, 540))
        self.assertEqual(state.url, "Browser")
        self.assertTrue(state.screenshot.startswith(b"\x89PNG"))

        asyncio.run(computer.drag_and_drop(0, 0, 1920, 1080))
        asyncio.run(computer.scroll_document("down"))
        asyncio.run(
            computer.type_text_at(480, 270, "hello", press_enter=True, clear_before_typing=True)
        )

        step_calls = [
            m["params"]["arguments"]
            for m in _MockMcpHandler.recorded
            if m.get("method") == "tools/call"
            and m["params"]["name"] == "acu_step_action"
        ]
        self.assertEqual(
            [c["action"] for c in step_calls],
            ["click", "drag_and_drop", "scroll", "click", "hotkey", "press_key", "type"],
        )
        self.assertEqual(step_calls[0]["args"], {"x": 500, "y": 500, "button": "left"})
        self.assertEqual(
            step_calls[1]["args"], {"start_x": 0, "start_y": 0, "end_x": 999, "end_y": 999}
        )
        self.assertEqual(
            step_calls[2]["args"],
            {"x": 500, "y": 500, "direction": "down", "magnitude_in_pixels": 400},
        )
        self.assertEqual(step_calls[4]["args"], {"keys": ["ctrl", "a"]})
        self.assertEqual(step_calls[5]["args"], {"key": "backspace"})
        self.assertEqual(step_calls[6]["args"], {"text": "hello", "press_enter": True})

        cap_calls = [
            m["params"]["arguments"]
            for m in _MockMcpHandler.recorded
            if m.get("method") == "tools/call"
            and m["params"]["name"] == "acu_capture_desktop"
        ]
        self.assertTrue(cap_calls and cap_calls[0].get("include_active_window") is True)

        task_res = client.execute_task("open settings", target="devkit-hyperv")
        self.assertEqual(task_res["status"], "completed")
        last_args = _MockMcpHandler.recorded[-1]["params"]["arguments"]
        self.assertEqual(last_args["target"], "devkit-hyperv")


if __name__ == "__main__":
    unittest.main()
