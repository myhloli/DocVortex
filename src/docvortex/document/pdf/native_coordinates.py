"""PDF 页面坐标与图形矩阵转换。"""

from __future__ import annotations

import ctypes
import logging
from typing import Any

import pypdfium2.raw as pdfium_c

from ..._compute_backend import get_native
from ...schema import BBox

logger = logging.getLogger("docvortex.document.pdf._document")


def _normalize_pdf_page_bbox(bbox: tuple[float, float, float, float]) -> BBox:
    """规范化 PDFium 页面框，兼容上下坐标顺序相反的测试或异常文档。"""
    x0, y0, x1, y1 = (float(value) for value in bbox)
    return min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)


def _drawing_page_size(page_bbox: BBox, page_rotation: int) -> tuple[float, float]:
    """根据未旋转页面框和页面旋转角计算左上坐标系中的页面尺寸。"""
    return get_native().pdf_page_size(page_bbox, page_rotation)


def _transform_drawing_point(
    point: tuple[float, float],
    page_bbox: BBox,
    page_rotation: int,
) -> tuple[float, float]:
    """把 PDF 底左原点坐标转换为应用页面旋转后的左上原点坐标。"""
    return get_native().pdf_point(point, page_bbox, page_rotation)


def _multiply_pdf_matrices(
    first: tuple[float, float, float, float, float, float],
    second: tuple[float, float, float, float, float, float],
) -> tuple[float, float, float, float, float, float]:
    """按 PDF 行向量约定合并对象矩阵与父 Form 矩阵。"""
    return get_native().pdf_compose(first, second)


def _apply_pdf_matrix(
    point: tuple[float, float],
    matrix: tuple[float, float, float, float, float, float],
) -> tuple[float, float]:
    """将 PDF 仿射矩阵应用到一个路径点。"""
    return get_native().pdf_apply_matrix(point, matrix)


def _get_raw_object_matrix(raw_obj: Any) -> tuple[float, float, float, float, float, float] | None:
    """读取一个原始 PDFium 页面对象矩阵，读取失败时返回 None。"""
    matrix = pdfium_c.FS_MATRIX()
    try:
        ok = pdfium_c.FPDFPageObj_GetMatrix(raw_obj, ctypes.byref(matrix))
    except Exception:
        return None
    if not ok:
        return None
    return (
        float(matrix.a),
        float(matrix.b),
        float(matrix.c),
        float(matrix.d),
        float(matrix.e),
        float(matrix.f),
    )
