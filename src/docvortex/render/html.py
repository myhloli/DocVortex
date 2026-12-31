"""严格 MiddleJson 到 HTML 的轻量公共门面。"""

from __future__ import annotations

from .. import _bridge
from ..schema import MiddleJson
from .contracts import HtmlRenderOptions, RenderMode


def render_html(
    middle_json: MiddleJson,
    *,
    mode: RenderMode = RenderMode.DEFAULT,
    asset_base_url: str = "",
    standalone: bool = True,
    document_title: str | None = None,
    include_source_map: bool = False,
) -> str:
    """惰性加载 HTML 实现并渲染严格 MiddleJson。"""
    return _bridge.render(
        middle_json,
        "html",
        HtmlRenderOptions(
            mode=mode,
            asset_base_url=asset_base_url,
            standalone=standalone,
            document_title=document_title,
            include_source_map=include_source_map,
        ),
    )


__all__ = ["render_html"]
