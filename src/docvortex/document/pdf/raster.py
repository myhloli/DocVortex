"""页面栅格化选项与缩放计算。"""

from ..._bridge import invoke
from ._document import _rgb

DEFAULT_PDF_IMAGE_DPI = 200
DEFAULT_MAX_RENDER_EDGE = 3500
DEFAULT_MAX_UPSCALE_DPI = 320


def get_default_pdf_render_dpi() -> int:
    """返回 SDK 实际采用的默认 DPI。"""
    return invoke("get_default_pdf_render_dpi")


def get_pdf_auto_upscale() -> bool:
    """查询小页自动放大配置。"""
    return invoke("get_pdf_auto_upscale")


def get_pdf_max_upscale_dpi() -> int:
    """返回默认小页放大上限。"""
    return invoke("get_pdf_max_upscale_dpi")


def clamp_render_scale_to_max_edge(scale, long_side_pt, max_width_or_height=DEFAULT_MAX_RENDER_EDGE):
    """按实际像素边界限制缩放比例。"""
    return invoke("clamp_render_scale_to_max_edge", scale, long_side_pt, max_width_or_height)


def compute_render_scale(
    page_size,
    dpi=None,
    max_width_or_height=DEFAULT_MAX_RENDER_EDGE,
    *,
    auto_upscale=None,
    max_upscale_dpi=None,
    bitmap_only_max_dpi=None,
):
    """根据页面大小和位图分辨率估计缩放。"""
    return invoke("render_estimate", page_size, (dpi, max_width_or_height, auto_upscale, max_upscale_dpi), bitmap_only_max_dpi)[
        0
    ]


def estimate_page_image_bytes(page_size, dpi=None, *, auto_upscale=None, max_upscale_dpi=None):
    """返回渲染预算所用的保守字节数。"""
    return invoke("render_estimate", page_size, (dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale, max_upscale_dpi), None)[1]


def resolve_page_render_scale(
    page, dpi=None, max_width_or_height=DEFAULT_MAX_RENDER_EDGE, *, auto_upscale=None, max_upscale_dpi=None
):
    """基于实际页内容获得最终比例，不生成图像。"""
    return invoke(page.pdf_doc._native.raster, page._idx, (dpi, max_width_or_height, auto_upscale, max_upscale_dpi), False)[2]


def page_to_image(page, dpi=None, max_width_or_height=DEFAULT_MAX_RENDER_EDGE, *, auto_upscale=None, max_upscale_dpi=None):
    """返回独立的 RGB 图和实际缩放比例。"""
    return _rgb(invoke(page.pdf_doc._native.raster, page._idx, (dpi, max_width_or_height, auto_upscale, max_upscale_dpi), True))
