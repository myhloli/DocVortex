"""PDF 字符去重及原始文字几何提取，保持原生提取算法与资源语义。"""

from __future__ import annotations

import logging
from collections.abc import Callable
from functools import partial
from typing import cast

import pypdfium2 as pdfium
import pypdfium2.raw as pdfium_c

from .native_contracts import (
    PDFPageImage,
)
from .native_lifecycle import _bitmap_to_owned_pil, _try_close
from .native_objects import _text_object_visibility
from .raster import clamp_render_scale_to_max_edge
from .text._contracts import Char
from ..._compute_backend import get_native
from . import snapshot_bridge

logger = logging.getLogger("docvortex.document.pdf._document")


def _unicode_map_error_indices(textpage: pdfium.PdfTextPage, chars: list[Char]) -> frozenset[int]:
    """仅返回仍保留 PDFium 原值的单来源字符的原始 char_idx，可用于已去重或筛选的字符序列。"""
    has_map_error = getattr(pdfium_c, "FPDFText_HasUnicodeMapError", None)
    is_generated = getattr(pdfium_c, "FPDFText_IsGenerated", None)
    get_unicode = getattr(pdfium_c, "FPDFText_GetUnicode", None)
    if not callable(has_map_error) or not callable(is_generated) or not callable(get_unicode):
        return frozenset()
    records = []
    raw_errors = {}
    handle = textpage.raw
    char_count = textpage.count_chars()
    for char in chars:
        index = char["char_idx"]
        if type(index) is not int or not 0 <= index < char_count:
            continue
        records.append((index, char["char"], char.get("source_indices", ())))
        if has_map_error(handle, index) == 1 and is_generated(handle, index) == 0:
            raw_errors[index] = get_unicode(handle, index)
    return frozenset(get_native().unicode_map_errors(records, raw_errors))


def _page_to_image(page: pdfium.PdfPage, scale: float, max_edge: int) -> PDFPageImage:
    """按原缩放与长边上限复制页面像素，并返回独立持有的图片。"""
    scale = clamp_render_scale_to_max_edge(scale, max(page.get_size()), max_edge)

    bitmap = None
    try:
        bitmap = page.render(scale=scale)  # type: ignore
        bitmap = cast(pdfium.PdfBitmap, bitmap)
        pil_image = _bitmap_to_owned_pil(bitmap)
    finally:
        _try_close(bitmap)

    return PDFPageImage(pil_image=pil_image, scale=scale)


def _extract_page_text_geometry(
    page: pdfium.PdfPage,
    *,
    include_extended_geometry: bool,
    visible_only: bool = False,
    compact: bool = False,
    paint_page_reader=None,
    uncertain_coverage=None,
    unicode_resolver: Callable[[pdfium.PdfTextPage, list[int]], dict[int, int]] | None = None,
):
    """同一快照完成字符读取、裁剪和去重，仅在需要公开字典时物化。"""
    textpage = None
    try:
        raw_page_bbox: list[float] = list(page.get_bbox())
        page_rotation: int = 0
        try:
            page_rotation = page.get_rotation()
        except Exception:
            pass
        visibility = (
            _text_object_visibility(
                page,
                tuple(raw_page_bbox),
                page_rotation,
                paint_page_reader,
                **({"uncertain_coverage": uncertain_coverage} if uncertain_coverage is not None else {}),
            )
            if visible_only
            else None
        )
        textpage = page.get_textpage()
        unicode_fallback = partial(unicode_resolver, textpage) if unicode_resolver is not None else None
        snapshot = snapshot_bridge.read_text_snapshot(
            textpage, raw_page_bbox, page_rotation, include_extended_geometry, visibility, unicode_fallback=unicode_fallback
        )
    finally:
        _try_close(textpage)
    return snapshot if compact else snapshot.materialize_geometry()
