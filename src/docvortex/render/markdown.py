"""严格 MiddleJson 到 Markdown 的轻量公共门面。"""

from __future__ import annotations

from .. import _bridge
from ..options import LatexDelimitersConfig
from ..schema import MiddleJson, PageBlock
from .contracts import ImageRenderer, MarkdownRenderOptions, RenderMode


def render_markdown(
    middle_json: MiddleJson,
    *,
    mode: RenderMode = RenderMode.DEFAULT,
    asset_base_url: str = "",
    image_renderer: ImageRenderer | None = None,
    latex_delimiters: LatexDelimitersConfig | None = None,
) -> str:
    """渲染严格 MiddleJson；显式图片回调接管素材输出，返回空串可抑制图片。"""
    return _bridge.render(
        middle_json,
        "markdown",
        MarkdownRenderOptions(
            mode=mode, asset_base_url=asset_base_url, image_renderer=image_renderer, latex_delimiters=latex_delimiters
        ),
    )


def render_single_block(
    block: PageBlock,
    *,
    delimiters: LatexDelimitersConfig,
    asset_base_url: str,
    image_renderer: ImageRenderer | None = None,
) -> str:
    """为文档库等局部读取调用方渲染单个顶层块，不执行文档级合并。"""
    return _bridge.render(
        block,
        "markdown",
        MarkdownRenderOptions(asset_base_url=asset_base_url, image_renderer=image_renderer, latex_delimiters=delimiters),
        kind="block",
    )


def build_markdown_image(source: str, alt: str = "") -> str:
    """通过公开接口构造转义后的图片引用，避免调用方依赖 renderer 私有文件。"""
    return _bridge.invoke("markdown_image", source, alt)


__all__ = ["render_markdown", "render_single_block", "build_markdown_image"]
