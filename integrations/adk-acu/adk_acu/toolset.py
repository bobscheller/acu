"""Google ADK `McpToolset` factory targeting `acu-mcp --transport http`."""

from __future__ import annotations

import os
from typing import Any, Optional


def create_acu_mcp_toolset(
    mcp_url: Optional[str] = None,
    bearer_token: Optional[str] = None,
    tool_filter: Optional[list[str]] = None,
) -> Any:
    """Create a Google ADK `McpToolset` connected to a remote `acu-mcp` Streamable HTTP endpoint.

    Requires `pip install "adk-acu[adk]"`.
    """
    from google.adk.tools.mcp_tool import (  # type: ignore[import-not-found]
        McpToolset,
        StreamableHTTPConnectionParams,
    )

    url = (mcp_url or os.environ.get("ACU_MCP_URL") or "http://127.0.0.1:8787/mcp").rstrip("/")
    if not url.endswith("/mcp"):
        url = f"{url}/mcp"
    token = bearer_token or os.environ.get("ACU_MCP_TOKEN") or ""
    headers = {"Authorization": f"Bearer {token}"} if token else {}

    kwargs: dict[str, Any] = {
        "connection_params": StreamableHTTPConnectionParams(url=url, headers=headers),
    }
    if tool_filter:
        kwargs["tool_filter"] = tool_filter
    return McpToolset(**kwargs)
