"""长页 PDF 的预检与拆分结果。"""

import json
from dataclasses import dataclass
from typing import Literal

from .._bridge import invoke
from .image_pagination import ImagePaginationOptions, ImagePaginationPlan, _options


@dataclass(frozen=True)
class PagePaginationMapping:
    """记录派生页对应的源页、视觉纵向点区间和切分策略。"""

    output_page_index: int
    source_page_index: int
    slice_index: int
    source_y_range_pt: tuple[float, float]
    strategy: Literal["passthrough", "extract_image", "vector_split", "render_page"]


@dataclass(frozen=True)
class PreparedLongPagePdf:
    """记录派生 PDF、原件身份、分析图和视觉坐标映射；未分页时返回原件字节。"""

    status: Literal["prepared", "not_applicable"]
    pdf_bytes: bytes
    source_pdf_sha256: str
    strategy: Literal["extract_image", "vector_split", "render_page", "mixed"] | None = None
    plan: ImagePaginationPlan | None = None
    source_image_bytes: bytes | None = None
    source_page_size_pt: tuple[float, float] | None = None
    render_scale: float | None = None
    protected_ranges: tuple[tuple[int, int], ...] = ()
    reason: str | None = None
    page_mappings: tuple[PagePaginationMapping, ...] = ()
    source_page_count: int | None = None
    output_page_count: int | None = None
    vector_fallback_reason: str | None = None


def _call(op, data, pagination, strategy, width=1440):
    """将原生映射恢复成不可变的源坐标与页号。"""
    options = dict(pagination=_options(pagination), native_strategy=strategy, render_max_width=width)
    result = invoke("paginate", op, data, json.dumps(options))
    if result is None:
        return None
    output, metadata, image = result
    values = json.loads(metadata)
    if values["plan"] is not None:
        values["plan"] = ImagePaginationPlan.from_dict(values["plan"])
    if values["source_page_size_pt"] is not None:
        values["source_page_size_pt"] = tuple(values["source_page_size_pt"])
    values["protected_ranges"] = tuple(map(tuple, values["protected_ranges"]))
    values["page_mappings"] = tuple(
        PagePaginationMapping(**{**item, "source_y_range_pt": tuple(item["source_y_range_pt"])})
        for item in values["page_mappings"]
    )
    return PreparedLongPagePdf(pdf_bytes=output, source_image_bytes=image, **values)


def preflight_long_page_pdf(
    pdf_bytes: bytes,
    *,
    pagination: ImagePaginationOptions,
    native_strategy: Literal["auto", "vector", "raster"] = "auto",
) -> PreparedLongPagePdf | None:
    """仅检查文档和页树；需继续分析候选页时返回 None，否则返回原件及原因。"""
    return _call("preflight", pdf_bytes, pagination, native_strategy)


def prepare_long_page_pdf(
    pdf_bytes: bytes,
    *,
    pagination: ImagePaginationOptions,
    render_max_width: int = 1440,
    native_strategy: Literal["auto", "vector", "raster"] = "auto",
) -> PreparedLongPagePdf:
    """原位拆分超长页，按输出顺序记录来源；普通文档和严格矢量模式失败时返回原件。"""
    return _call("long", pdf_bytes, pagination, native_strategy, render_max_width)
