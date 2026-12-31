"""PDF 块级布局所需的可移植页面几何扩展，不保存原生句柄。"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING

from ..._bridge import invoke
from ...foundation._pdf_layout import LAYOUT_EXTENSION as LAYOUT_EXTENSION
from ...result import Diagnostic
from ...schema import MiddleJson

if TYPE_CHECKING:
    from ._document import PDFDocument


def remap_layout_geometry(extension: dict, page_indices: list[int] | None) -> dict:
    """复制局部页几何并映射为源页号，保留空白页与图片方向字段。"""
    return json.loads(invoke("layout_edit", "remap", json.dumps(extension), "null", page_indices))


def merge_layout_extensions(previous: dict, current: dict, current_page_indices: list[int] | None = None) -> dict:
    """合并同源批次几何；重复页以后一批为准，其余产品扩展必须一致。"""
    return json.loads(invoke("layout_edit", "merge", json.dumps(previous), json.dumps(current), current_page_indices))


def extract_layout_geometry(document: PDFDocument, page_indices: list[int] | None) -> tuple[dict, tuple[Diagnostic, ...]]:
    """记录已选页面的可见尺寸，并把局部页号映射回源文档页号。"""

    def page_size(index):
        """逐页取尺寸，由原生层把读取失败记入对应页诊断。"""
        return document.page_size(index)

    extension, notes = json.loads(
        invoke(
            "layout_extract",
            len(page_indices) if page_indices is not None else document.page_count,
            page_size,
            page_indices,
        )
    )
    return extension, tuple(Diagnostic(**note) for note in notes)


def read_layout_geometry(middle: MiddleJson) -> dict[int, tuple[int, int]]:
    """严格读取扩展并验证全部输出页的尺寸及顶层定位，不猜测历史页尺寸。"""
    sizes = json.loads(invoke("layout_edit", "read", middle.to_json(indent=None), "null", None))
    return {int(index): tuple(size) for index, size in sizes.items()}


def attach_layout_image_rotations(extension: dict, model_pages: list[list[dict]], page_indices: list[int] | None) -> None:
    """记录现有裁图转正时使用的角度，使原布局能恢复图片方向而不复制素材。"""
    updated = json.loads(invoke("layout_edit", "rotate", json.dumps(extension), json.dumps(model_pages), page_indices))
    extension.update(updated)
