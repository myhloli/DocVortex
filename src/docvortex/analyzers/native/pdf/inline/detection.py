"""从字体、绘图线及链接注解提取原生行内证据。"""

from __future__ import annotations

import math
from functools import lru_cache
from typing import Any, Sequence

from .....document.pdf._document import PDFLinkAnnotation
from .....schema import BBox
from .common import (
    _bbox_intersection_area,
    _coerce_bbox,
    _normalize_match_fragment,
    _ordered_line_chars,
)
from .types import (
    _PDF_BOLD_FONT_NAME_RE,
    _PDF_FONT_SUBSET_PREFIX_RE,
    PDF_BOLD_MIN_WEIGHT,
    PDF_FONT_FORCE_BOLD_FLAG,
    PDF_LINK_CHAR_OVERLAP_THRESHOLD,
    PDFTextLinkLine,
    PDFTextLinkRange,
    PDFTextStyle,
    PDFTextStyleLine,
)


def _pdf_font_metadata(char: dict[str, Any]) -> tuple[str, int, float | None]:
    """读取单个字符的规范字体名、FontDescriptor flags 和有效字重。"""

    font = char.get("font")
    if not isinstance(font, dict):
        return "", 0, None
    font_name = _PDF_FONT_SUBSET_PREFIX_RE.sub(
        "",
        str(font.get("name") or ""),
    )
    try:
        font_flags = int(font.get("flags") or 0)
    except (TypeError, ValueError):
        font_flags = 0
    try:
        font_weight = float(font.get("weight"))
    except (TypeError, ValueError):
        font_weight = math.nan
    if not math.isfinite(font_weight) or font_weight <= 0:
        font_weight = None
    return font_name, font_flags, font_weight


def _char_font_styles(char: dict[str, Any]) -> frozenset[PDFTextStyle]:
    """只依据直接字体证据返回 PDF 字符粗体样式。"""

    font_name, font_flags, font_weight = _pdf_font_metadata(char)
    return _font_styles_from_metadata(font_name, font_flags, font_weight)


@lru_cache(maxsize=4096)
def _font_styles_from_metadata(font_name: str, font_flags: int, font_weight: float | None) -> frozenset[PDFTextStyle]:
    """仅按不可变字体值复用粗体判断，字段变化仍重新计算。"""

    styles: set[PDFTextStyle] = set()
    if (
        font_flags & PDF_FONT_FORCE_BOLD_FLAG
        or (font_weight is not None and font_weight >= PDF_BOLD_MIN_WEIGHT)
        or bool(_PDF_BOLD_FONT_NAME_RE.search(font_name))
    ):
        styles.add("bold")
    return frozenset(styles)


def detect_pdf_text_style_lines(
    lines: Sequence[Any],
    drawing_lines: Sequence[Any],
) -> list[PDFTextStyleLine]:
    """将当前字形与水平线送入快照共用的 Rust 样式内核。"""
    from .owned_styles import detect_current_style_lines

    return detect_current_style_lines(lines, drawing_lines)


def _link_region_hits_char(region: BBox, char_bbox: BBox) -> bool:
    """按字符中心或字符面积覆盖率判断 Link 区域是否命中字符。"""

    center_x = (char_bbox[0] + char_bbox[2]) / 2
    center_y = (char_bbox[1] + char_bbox[3]) / 2
    if region[0] <= center_x <= region[2] and region[1] <= center_y <= region[3]:
        return True
    char_area = max(
        0.01,
        (char_bbox[2] - char_bbox[0]) * (char_bbox[3] - char_bbox[1]),
    )
    return _bbox_intersection_area(region, char_bbox) / char_area >= PDF_LINK_CHAR_OVERLAP_THRESHOLD


def _link_targets_for_char(
    char_bbox: BBox,
    annotations: Sequence[PDFLinkAnnotation],
) -> set[str]:
    """返回命中字符的全部不同链接目标，供冲突检测使用。"""

    return {
        annotation.target
        for annotation in annotations
        if any(_link_region_hits_char(region, char_bbox) for region in annotation.bboxes)
    }


def _compact_link_ranges(
    compact_targets: Sequence[str | None],
) -> tuple[PDFTextLinkRange, ...]:
    """把逐字符链接目标压缩为同目标连续区间。"""

    ranges: list[PDFTextLinkRange] = []
    active_start = 0
    active_target: str | None = None
    for offset, target in enumerate([*compact_targets, None]):
        if target == active_target:
            continue
        if active_target is not None:
            ranges.append(
                PDFTextLinkRange(
                    start=active_start,
                    end=offset,
                    target=active_target,
                )
            )
        active_start = offset
        active_target = target
    return tuple(ranges)


def _build_link_line_payload(
    line: Any,
    annotations: Sequence[PDFLinkAnnotation],
    fallback_source_index: int,
) -> PDFTextLinkLine | None:
    """把一个视觉文本 run 与 Link 区域相交结果转换为紧凑链接证据。"""

    try:
        angle = int(getattr(line, "angle", 0) or 0) % 360
    except (TypeError, ValueError):
        return None
    if angle not in {0, 90, 180, 270}:
        return None
    line_bbox = _coerce_bbox(getattr(line, "bbox", None))
    if line_bbox is None:
        return None
    nearby_annotations = [
        annotation
        for annotation in annotations
        if any(_bbox_intersection_area(line_bbox, region) > 0 for region in annotation.bboxes)
    ]
    if not nearby_annotations:
        return None

    compact_parts: list[str] = []
    compact_targets: list[str | None] = []
    for char in _ordered_line_chars(line):
        fragment = _normalize_match_fragment(char.get("char"))
        if not fragment:
            continue
        char_bbox = _coerce_bbox(char.get("bbox"))
        targets = _link_targets_for_char(char_bbox, nearby_annotations) if char_bbox is not None else set()
        # 同一字符落入不同目标时不猜测 PDF 点击层级，保留为普通文本。
        target = next(iter(targets)) if len(targets) == 1 else None
        compact_parts.append(fragment)
        compact_targets.extend([target] * len(fragment))

    text = "".join(compact_parts)
    link_ranges = _compact_link_ranges(compact_targets)
    if not text or not link_ranges:
        return None
    try:
        source_index = int(getattr(line, "source_index", fallback_source_index))
    except (TypeError, ValueError):
        source_index = fallback_source_index
    return PDFTextLinkLine(
        bbox=line_bbox,
        text=text,
        link_ranges=link_ranges,
        source_index=source_index,
    )


def detect_pdf_text_link_lines(
    lines: Sequence[Any],
    annotations: Sequence[PDFLinkAnnotation],
) -> list[PDFTextLinkLine]:
    """从视觉文本 run 与 PDF Link 注解生成字符级超链接证据。"""

    if not annotations:
        return []
    payloads = [
        payload
        for line_index, line in enumerate(lines)
        if (
            payload := _build_link_line_payload(
                line,
                annotations,
                line_index,
            )
        )
        is not None
    ]
    return sorted(
        payloads,
        key=lambda line: (line.source_index, line.bbox[1], line.bbox[0]),
    )


__all__ = [
    "_pdf_font_metadata",
    "_char_font_styles",
    "detect_pdf_text_style_lines",
    "_link_region_hits_char",
    "_link_targets_for_char",
    "_compact_link_ranges",
    "_build_link_line_payload",
    "detect_pdf_text_link_lines",
]
