"""Google ADK `BaseComputer` adapter backed by `AcuClient`."""

from __future__ import annotations

import asyncio
import base64
from dataclasses import dataclass
from typing import Any, Optional

from .client import AcuClient

try:
    from google.adk.tools.computer_use.base_computer import (  # type: ignore[import-not-found]
        BaseComputer,
        ComputerState,
    )
except ImportError:  # pragma: no cover - optional dependency fallback
    from abc import ABC

    @dataclass
    class ComputerState:  # type: ignore[no-redef]
        screenshot: Optional[bytes] = None
        url: Optional[str] = None

    class BaseComputer(ABC):  # type: ignore[no-redef]
        """Minimal structural fallback when `google-adk` is not installed."""


def _decode_screenshot(payload: dict[str, Any]) -> bytes:
    source = payload.get("preview") if isinstance(payload.get("preview"), dict) else payload
    for key in ("data_base64", "image_base64", "screenshot_base64", "base64", "data"):
        raw = source.get(key)
        if isinstance(raw, str) and raw:
            return base64.b64decode(raw)
    image = source.get("image")
    if isinstance(image, dict) and isinstance(image.get("data"), str):
        return base64.b64decode(image["data"])
    return b""


class AcuComputer(BaseComputer):
    """Implements the Google ADK `BaseComputer` async contract over `acu-mcp` or `acu-daemon`."""

    def __init__(self, client: AcuClient, display_id: str = "focused") -> None:
        self.client = client
        self.display_id = display_id
        self._screen_size: Optional[tuple[int, int]] = None

    def _update_screen_size_from_state(self, state: dict[str, Any]) -> tuple[int, int]:
        preview = state.get("preview") if isinstance(state.get("preview"), dict) else state
        disp = preview.get("display") if isinstance(preview.get("display"), dict) else preview
        width = int(disp.get("width") or preview.get("width") or 1280)
        height = int(disp.get("height") or preview.get("height") or 800)
        self._screen_size = (width, height)
        return self._screen_size

    async def _norm(self, x: int, y: int) -> tuple[int, int]:
        w, h = self._screen_size if self._screen_size else await self.screen_size()
        nx = max(0, min(999, round((x / max(w, 1)) * 999)))
        ny = max(0, min(999, round((y / max(h, 1)) * 999)))
        return (nx, ny)

    async def screen_size(self) -> tuple[int, int]:
        state = await asyncio.to_thread(self.client.capture_state, self.display_id)
        return self._update_screen_size_from_state(state)

    async def current_state(self) -> ComputerState:
        state = await asyncio.to_thread(self.client.capture_state, self.display_id)
        self._update_screen_size_from_state(state)
        shot = _decode_screenshot(state)
        win = state.get("active_window") or {}
        title = win.get("title") or state.get("window_title") or ""
        return ComputerState(screenshot=shot, url=title)

    async def open_web_browser(self) -> ComputerState:
        await asyncio.to_thread(
            self.client.execute_task, "Open the default web browser", None, False, "fast", True
        )
        return await self.current_state()

    async def navigate(self, url: str) -> ComputerState:
        await asyncio.to_thread(
            self.client.execute_task, f"Navigate the browser to {url}", None, False, "fast", True
        )
        return await self.current_state()

    async def click_at(self, x: int, y: int) -> ComputerState:
        nx, ny = await self._norm(x, y)
        await asyncio.to_thread(
            self.client.step_action, "click", {"x": nx, "y": ny, "button": "left"}, self.display_id
        )
        return await self.current_state()

    async def hover_at(self, x: int, y: int) -> ComputerState:
        nx, ny = await self._norm(x, y)
        await asyncio.to_thread(
            self.client.step_action, "move", {"x": nx, "y": ny}, self.display_id
        )
        return await self.current_state()

    async def drag_and_drop(
        self, x: int, y: int, destination_x: int, destination_y: int
    ) -> ComputerState:
        sx, sy = await self._norm(x, y)
        ex, ey = await self._norm(destination_x, destination_y)
        await asyncio.to_thread(
            self.client.step_action,
            "drag_and_drop",
            {"start_x": sx, "start_y": sy, "end_x": ex, "end_y": ey},
            self.display_id,
        )
        return await self.current_state()

    async def type_text_at(
        self,
        x: int,
        y: int,
        text: str,
        press_enter: bool = True,
        clear_before_typing: bool = False,
    ) -> ComputerState:
        nx, ny = await self._norm(x, y)
        await asyncio.to_thread(
            self.client.step_action, "click", {"x": nx, "y": ny, "button": "left"}, self.display_id
        )
        if clear_before_typing:
            await asyncio.to_thread(
                self.client.step_action, "hotkey", {"keys": ["ctrl", "a"]}, self.display_id
            )
            await asyncio.to_thread(
                self.client.step_action, "press_key", {"key": "backspace"}, self.display_id
            )
        await asyncio.to_thread(
            self.client.step_action,
            "type",
            {"text": text, "press_enter": press_enter},
            self.display_id,
        )
        return await self.current_state()

    async def key_combination(self, keys: list[str]) -> ComputerState:
        await asyncio.to_thread(
            self.client.step_action, "hotkey", {"keys": keys}, self.display_id
        )
        return await self.current_state()

    async def scroll_document(self, direction: str) -> ComputerState:
        await asyncio.to_thread(
            self.client.step_action,
            "scroll",
            {
                "x": 500,
                "y": 500,
                "direction": direction.lower(),
                "magnitude_in_pixels": 400,
            },
            self.display_id,
        )
        return await self.current_state()
