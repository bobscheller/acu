"""Example headless Google ADK orchestrator for a Windows Dev Kit 2023 or Omarchy host."""

from __future__ import annotations

import asyncio
import os

from adk_acu import AcuClient, AcuComputer, create_acu_mcp_toolset


async def main() -> None:
    mcp_url = os.environ.get("ACU_MCP_URL", "http://127.0.0.1:8787/mcp")
    token = os.environ.get("ACU_MCP_TOKEN")

    # Option A: Direct BaseComputer adapter
    client = AcuClient(mcp_url=mcp_url, bearer_token=token)
    computer = AcuComputer(client)
    w, h = await computer.screen_size()
    print(f"Connected to ACU display: {w}x{h}")

    # Option B: Attach as an ADK McpToolset when `google-adk` is installed
    try:
        toolset = create_acu_mcp_toolset(mcp_url=mcp_url, bearer_token=token)
        print(f"Created ADK McpToolset: {toolset}")
    except ImportError:
        print("Install `google-adk` to construct an LlmAgent with `create_acu_mcp_toolset()`.")


if __name__ == "__main__":
    asyncio.run(main())
