"""从 Rust SDK 获取布局区域与标注 PDF。"""

import json
from collections.abc import Sequence
from dataclasses import dataclass

from ._bridge import invoke
from .schema import BBox, PageInfo


@dataclass(frozen=True, slots=True)
class LayoutRegion:
    """共享 PDF 标注与交互预览的原始区域，子路径与 HTML 来源映射使用相同规则。"""

    page_idx: int
    block_index: int
    child_path: tuple[int, ...]
    bbox: BBox
    type: str
    index: int | None
    color: tuple[float, float, float]


def collect_layout_regions(pages: Sequence[PageInfo]) -> list[LayoutRegion]:
    """按原始页和块树顺序收集布局，保留辅助块、子块编号及显示方向下的归一化坐标。"""
    values = json.dumps([page.to_dict() for page in pages])
    regions = json.loads(invoke("layout_regions", values))
    return [
        LayoutRegion(
            **{**item, "child_path": tuple(item["child_path"]), "bbox": tuple(item["bbox"]), "color": tuple(item["color"])}
        )
        for item in regions
    ]


def render_layout_pdf(
    pdf_bytes: bytes,
    pages: Sequence[PageInfo],
    *,
    page_indices: Sequence[int] | None = None,
) -> bytes:
    """把当前 PageInfo 布局画到 PDF，返回新字节且不修改解析结果。

    bbox 使用页面显示方向下、以 CropBox 与 MediaBox 有效交集左上角为原点的归一化坐标。
    page_indices 的第 i 项是输入 PDF 第 i 页对应的原始 page_idx；
    完整原文可省略映射，抽页或重排后的 PDF 必须显式提供映射。
    没有对应解析结果的页面原样保留，映射长度错误时抛出 ValueError。
    每个边框标注自身类型和原始 index，缺失 index 显示 -；标签文字可被 PDF 提取。
    """
    values = json.dumps([page.to_dict() for page in pages])
    return invoke("layout_pdf", pdf_bytes, values, page_indices)
