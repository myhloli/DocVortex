"""严格 MiddleJson 到 Structured Content 的轻量公共门面。"""

from __future__ import annotations

from typing import Any

from .. import _bridge
from ..options import LatexDelimitersConfig
from ..schema import MiddleJson
from .contracts import StructuredContentRenderOptions


def render_structured_content(
    middle_json: MiddleJson,
    *,
    asset_base_url: str = "",
    latex_delimiters: LatexDelimitersConfig | None = None,
) -> dict[str, Any]:
    """惰性加载 Structured Content 实现并渲染严格 MiddleJson。"""
    return _bridge.render(
        middle_json,
        "structured_content",
        StructuredContentRenderOptions(asset_base_url=asset_base_url, latex_delimiters=latex_delimiters),
    )


__all__ = ["render_structured_content"]
