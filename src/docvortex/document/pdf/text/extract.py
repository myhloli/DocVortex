# Portions derived from pdftext 0.7.1, Copyright Vik Paruchuri, Apache-2.0.
# Changed in DocVortex: direct PDFium extraction collects character and extended geometry together.
"""为页面对象提供原生字符提取共用的坐标变换。"""

from __future__ import annotations

from ...._compute_backend import get_native


def transform_point(
    point: tuple[float, float], page_bbox: tuple[float, float, float, float], rotation: int
) -> tuple[float, float]:
    """将原始 PDF 点转换到与原生字符一致的视觉页面坐标。"""
    return get_native().pdf_point(point, page_bbox, rotation)


def visual_bbox(
    box: tuple[float, float, float, float], page_bbox: tuple[float, float, float, float], rotation: int
) -> tuple[float, float, float, float] | None:
    """使用字符扩展框的同一套四角变换和有效性检查。"""
    return get_native().pdf_visual_box(box, page_bbox, rotation)


__all__ = ["transform_point", "visual_bbox"]
