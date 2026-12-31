"""严格 MiddleJson 到 PDF bytes 的轻量公共门面。"""

from __future__ import annotations

from .. import _bridge
from ..schema import MiddleJson
from .contracts import AssetResolver, PdfLayout, PdfRenderOptions


def render_pdf(
    middle_json: MiddleJson,
    *,
    asset_resolver: AssetResolver | None = None,
    document_title: str | None = None,
    layout: PdfLayout = PdfLayout.AUTO,
) -> bytes:
    """惰性加载 PDF 实现并渲染严格 MiddleJson。"""
    return _bridge.render(
        middle_json, "pdf", PdfRenderOptions(asset_resolver=asset_resolver, document_title=document_title, layout=layout)
    )


__all__ = ["render_pdf"]
