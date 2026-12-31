"""严格 MiddleJson 到 TeX Live LaTeX 源码的轻量公共门面。"""

from __future__ import annotations

from .. import _bridge
from ..schema import MiddleJson
from .contracts import LatexRenderOptions


def render_latex(
    middle_json: MiddleJson,
    *,
    asset_base_path: str = "",
    document_title: str | None = None,
) -> str:
    """惰性加载 LaTeX 实现并返回完整 UTF-8 文档源码。"""
    return _bridge.render(
        middle_json, "latex", LatexRenderOptions(asset_base_path=asset_base_path, document_title=document_title)
    )


__all__ = ["render_latex"]
