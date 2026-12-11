"""PDF 原生子资源关闭，保持原生提取算法与资源语义。"""

from __future__ import annotations

import logging
from collections.abc import Iterator
from contextlib import closing, contextmanager
from typing import Any

import pypdfium2 as pdfium
from PIL import Image

logger = logging.getLogger("docvortex.document.pdf._document")

_COPIED_PIL_MODES = frozenset({"BGR", "BGRA", "BGRX"})
_STANDARD_TO_PIL = pdfium.PdfBitmap.to_pil


def _bitmap_to_owned_pil(bitmap: Any) -> Image.Image:
    """返回脱离 PDFium 缓冲的独立 PIL 图；默认 BGR 家族已由 Pillow 拷贝，其余模式显式拷贝并关闭视图。"""
    to_pil = bitmap.to_pil
    rendered = to_pil()
    if (
        type(bitmap) is pdfium.PdfBitmap
        and getattr(to_pil, "__func__", None) is _STANDARD_TO_PIL
        and bitmap.mode in _COPIED_PIL_MODES
    ):
        return rendered
    with closing(rendered):
        return rendered.copy()


def _try_close(obj: object) -> None:
    """尽力关闭原生子资源，清理失败不得覆盖原有解析异常。"""
    if callable(close := getattr(obj, "close", None)):
        try:
            close()
        except Exception:
            pass


@contextmanager
def _closing_foreign_bitmap(handle: Any) -> Iterator[pdfium.PdfBitmap]:
    """在锁内包装并确定性释放 PDFium 外源位图，要求所有借用视图先于退出关闭。"""
    bitmap = pdfium.PdfBitmap.from_raw(handle)
    try:
        yield bitmap
    finally:
        if getattr(bitmap, "warn_on_close", False):
            bitmap.warn_on_close = False
        bitmap.close()
