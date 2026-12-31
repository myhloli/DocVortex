"""面向区域分析与模型融合的 PDF 证据和表格能力。"""

from __future__ import annotations

import json
from collections.abc import Sequence
from dataclasses import dataclass, fields, is_dataclass
from typing import Any, Literal

from .._bridge import invoke
from .._compute_backend import get_native
from ..document.pdf import Char, PDFPage, PDFPageSnapshot, PDFPageTextGeometry, PDFPageVectorGeometry
from ..document.pdf.text import _character, _serialize
from ..schema import BBox
from .native.contracts import PageLayoutAssessment

ScriptRole = Literal["body", "sup", "sub"]
PDF_NATIVE_SCRIPT_MARKUP_KEY = "_pdf_native_script_markup"
PDFTextStyle = Literal[
    "bold",
    "italic",
    "underline",
    "strikethrough",
    "superscript",
    "subscript",
]

PDFScriptStyle = Literal["superscript", "subscript"]


@dataclass(frozen=True, slots=True)
class PDFTextStyleRange:
    """保存可比较文本中的一个半开样式区间。"""

    start: int
    end: int
    styles: tuple[PDFTextStyle, ...]


@dataclass(frozen=True, slots=True)
class PDFTextStyleLine:
    """保存一个视觉文本 run 的几何、可比较文本和样式区间。"""

    bbox: BBox
    text: str
    style_ranges: tuple[PDFTextStyleRange, ...]
    source_index: int


@dataclass(frozen=True, slots=True)
class PDFTextScriptRange:
    """保存 Flash 上下标的文本区间、页面 tight bbox 与稳定性证据。"""

    start: int
    end: int
    style: PDFScriptStyle
    bbox: BBox
    stable_body_count: int
    formula_region: bool


@dataclass(frozen=True, slots=True)
class PDFTextScriptLine:
    """保存一个 Flash 视觉行的紧凑文本及上下标候选。"""

    bbox: BBox
    text: str
    script_ranges: tuple[PDFTextScriptRange, ...]
    source_index: int
    angle: int


@dataclass(frozen=True, slots=True)
class PDFTextLinkRange:
    """保存可比较文本中的一个半开超链接区间。"""

    start: int
    end: int
    target: str


@dataclass(frozen=True, slots=True)
class PDFTextLinkLine:
    """保存视觉文本 run 的几何、可比较文本和超链接区间。"""

    bbox: BBox
    text: str
    link_ranges: tuple[PDFTextLinkRange, ...]
    source_index: int


class PDFTableRecoveryError(RuntimeError):
    """标记结构恢复阶段的失败，供宿主区分可回退错误与 HTML 物化异常。"""


@dataclass(frozen=True, slots=True)
class NativeTableRule:
    """保存页面坐标中的一条可见横线或竖线。"""

    bbox: BBox
    width: float
    orientation: Literal["horizontal", "vertical"]


@dataclass(frozen=True, slots=True)
class NativeTableRectangle:
    """保存页面坐标中的 PDF 矩形路径及其绘制属性。"""

    bbox: BBox
    segment_count: int
    fill_visible: bool
    stroke_visible: bool
    form_depth: int = 0


@dataclass(frozen=True, slots=True)
class PDFTextLine:
    """持有视觉页坐标、回正角度及文本行的原始字符成员。"""

    bbox: BBox
    angle: int
    text: str
    chars: tuple[Char, ...]
    row_index: int | None


@dataclass(frozen=True, slots=True)
class PDFTextEvidence:
    """保存可脱离 PDF 句柄使用的页面文字证据。"""

    page_size: tuple[float, float]
    geometry: PDFPageTextGeometry | None = None
    styles: tuple[PDFTextStyleLine, ...] = ()
    links: tuple[PDFTextLinkLine, ...] = ()
    scripts: tuple[PDFTextScriptLine, ...] = ()
    lines: tuple[PDFTextLine, ...] = ()
    vector_geometry: PDFPageVectorGeometry | None = None


@dataclass(frozen=True, slots=True)
class PDFTablePage:
    """一次准备并由同页多个表格区域复用的物化原语。"""

    page_size: tuple[float, float]
    geometry: PDFPageTextGeometry
    drawing_lines: tuple[NativeTableRule, ...] = ()
    rectangles: tuple[NativeTableRectangle, ...] = ()


@dataclass(frozen=True, slots=True)
class PDFTableResult:
    """返回已物化上下标的表格 HTML 及接受结果所需的诊断。"""

    html: str
    source: str
    confidence: float
    diagnostics: tuple[str, ...] = ()


def _value(value):
    """浅层展开证据对象，避免逐字深拷贝整页数据。"""
    if is_dataclass(value):
        return {f.name: getattr(value, f.name) for f in fields(value)}
    if hasattr(value, "tolist"):
        return value.tolist()
    return _serialize(value)


def _encode(value):
    """把调用方可能编辑的记录按当前值传入原生函数。"""
    return json.dumps(value, default=_value, ensure_ascii=False, allow_nan=False)


def _spacing(op, chars, tight, origins, index=0, protected=None):
    """按照源字形索引传递所需的侧表。"""
    # 直接传入的字符允许只提供字号，PDFium 输出的完整字体记录无需复制。
    items = []
    for i, char in enumerate(chars):
        font = char.get("font") or {}
        if "name" not in font or "flags" not in font or "weight" not in font or "char_idx" not in char:
            char = {"char_idx": i, "rotation": 0.0, **char, "font": {"name": "", "size": 0.0, "weight": 0, "flags": 0, **font}}
        items.append(char)
    geometry = PDFPageTextGeometry(items, tight or {}, origins or {})
    return json.loads(invoke("spacing", op, _encode([geometry, list(protected or ())]), index))


def needs_tight_space(left, right, *, tight_bboxes=None, origins=None) -> bool:
    """使用原生字形间距判定词界。"""
    return _spacing("needs", (left, right), tight_bboxes, origins)


def join_tight_text(chars, *, tight_bboxes=None, origins=None) -> str:
    """一次拼接整行并保留源字符。"""
    return _spacing("join", chars, tight_bboxes, origins)


def is_generated_cjk_space(left, space, right, *, origins=None) -> bool:
    """判断中日韩文字间是否存在生成的空格。"""
    return _spacing("generated", (left, space, right), None, origins)


def is_ligature_expansion_space(chars, index, *, tight_bboxes=None, origins=None) -> bool:
    """判断当前空格是否位于连字展开的字形内部。"""
    return index > 0 and _spacing("ligature", chars, tight_bboxes, origins, index)


def classify_char_script_roles(chars, *, tight_bboxes, origins, protected_body_indices=None) -> list[ScriptRole]:
    """依据字形基线和保护集合返回上下标角色。"""
    return _spacing("roles", chars, tight_bboxes, origins, protected=protected_body_indices)


def _restore(cls, item):
    """恢复不可变的坐标、样式、区间以及文字成员。"""
    for key in ("bbox", "styles", "diagnostics"):
        if key in item:
            item[key] = tuple(item[key])
    for key, kind in (
        ("link_ranges", PDFTextLinkRange),
        ("script_ranges", PDFTextScriptRange),
        ("style_ranges", PDFTextStyleRange),
    ):
        if key in item:
            item[key] = tuple(_restore(kind, v) for v in item[key])
    if "chars" in item:
        item["chars"] = tuple(_character(v) for v in item["chars"])
    return cls(**item)


def _geometry(page, geometry, vector_geometry, snapshot):
    """验证页面归属，显式快照存在时不再请求源文档。"""
    if snapshot is not None:
        if geometry is not None or vector_geometry is not None:
            raise ValueError("snapshot cannot be combined with explicit geometry")
        snapshot.validate_page(page)
        return snapshot.page_size, snapshot.text_geometry, snapshot.vector_geometry
    if geometry is None:
        geometry = page.get_chars_with_geometry()
    return tuple(map(float, page.size)), geometry, vector_geometry


def assess_layout_page(blocks: list[dict[str, Any]]) -> PageLayoutAssessment:
    """按单页原始模型块的内容和归一化坐标评估版面质量，调用方无需提供 PDF 句柄。"""
    result = json.loads(invoke("assess", _encode(blocks)))
    result["reasons"] = tuple(result["reasons"])
    return PageLayoutAssessment(**result)


def prepare_text_evidence(
    page: PDFPage,
    *,
    geometry: PDFPageTextGeometry | None = None,
    vector_geometry: PDFPageVectorGeometry | None = None,
    supported_angles: Sequence[float] = (0.0,),
    table_regions: Sequence[BBox] = (),
    excluded_script_regions: Sequence[BBox] = (),
    snapshot: PDFPageSnapshot | None = None,
    include_lines: bool = False,
) -> PDFTextEvidence:
    """读取一次字符及注释，按既定组行闭包生成页面文字证据。"""
    size, geometry, vector_geometry = _geometry(page, geometry, vector_geometry, snapshot)
    values = dict(
        size=size,
        rotation=snapshot.rotation if snapshot is not None else page.rotation,
        geometry=geometry,
        vectors=vector_geometry if vector_geometry is not None else PDFPageVectorGeometry(tuple(page.get_drawing_lines())),
        labels=snapshot.link_annotations if snapshot is not None else page.get_link_annotations(),
        snapshot=snapshot is not None,
        angles=supported_angles,
        tables=table_regions,
        excluded=excluded_script_regions,
        lines=include_lines,
    )
    items = json.loads(invoke("text_evidence", _encode(values)))
    types = (PDFTextStyleLine, PDFTextLinkLine, PDFTextScriptLine, PDFTextLine)
    return PDFTextEvidence(
        size,
        geometry,
        *(tuple(_restore(cls, item) for item in group) for cls, group in zip(types, items, strict=True)),
        vector_geometry if include_lines else None,
    )


def apply_text_evidence(
    blocks: list[dict[str, Any]],
    evidence: PDFTextEvidence,
    *,
    diagnostics: list[dict[str, Any]] | None = None,
) -> None:
    """按链接、样式、上下标顺序物化目标块，保持证据和源字符不变。"""
    data = dict(page_size=evidence.page_size, links=evidence.links, styles=evidence.styles, scripts=evidence.scripts)
    updated, notes = json.loads(invoke("apply_evidence", _encode(blocks), _encode(data), diagnostics is not None))
    for block, entry in zip(blocks, updated, strict=True):
        block.clear()
        block.update(entry)
    if diagnostics is not None:
        diagnostics.extend(notes)


def prepare_table_page(
    page: PDFPage,
    *,
    geometry: PDFPageTextGeometry | None = None,
    vector_geometry: PDFPageVectorGeometry | None = None,
    snapshot: PDFPageSnapshot | None = None,
) -> PDFTablePage:
    """在调用方确认存在候选表格后物化页面原语，复用已有字符几何。"""
    size, geometry, vector_geometry = _geometry(page, geometry, vector_geometry, snapshot)
    if vector_geometry is None:
        vector_geometry = page.get_vector_geometry()
    rules, rects = json.loads(invoke("table_evidence", "prepare", _encode([size, vector_geometry])))
    return PDFTablePage(
        size,
        geometry,
        tuple(_restore(NativeTableRule, r) for r in rules),
        tuple(_restore(NativeTableRectangle, r) for r in rects),
    )


def recover_table_region(page: PDFTablePage, bbox: BBox, *, angle: int = 0) -> PDFTableResult | None:
    """恢复指定 PDF point 区域并物化上下标，不决定宿主的模型回退策略。"""
    try:
        result = json.loads(invoke("table_evidence", "recover", _encode([page, bbox, angle])))
    except get_native().TableRecoveryError as exc:
        raise PDFTableRecoveryError(str(exc)) from None
    return None if result is None else _restore(PDFTableResult, result)


def project_table_text(ocr_result: Any, table_size: tuple[int, int]) -> str:
    """按空间位置投影 OCR 表格文字，保持已有空输入和排序语义。"""
    return json.loads(invoke("table_evidence", "ocr", _encode([ocr_result, table_size])))


def project_native_table_text(page: PDFTablePage, bbox: BBox, *, angle: int = 0) -> str:
    """从指定表格区域投影可复制文字，供原生表格结构恢复失败时回退。"""
    return json.loads(invoke("table_evidence", "native", _encode([page, bbox, angle])))


__all__ = [
    "PageLayoutAssessment",
    "assess_layout_page",
    "is_generated_cjk_space",
    "is_ligature_expansion_space",
    "join_tight_text",
    "needs_tight_space",
    "PDFTableRecoveryError",
    "PDFTextEvidence",
    "PDFTextLine",
    "PDFTablePage",
    "PDFTableResult",
    "prepare_text_evidence",
    "apply_text_evidence",
    "prepare_table_page",
    "recover_table_region",
    "project_table_text",
    "project_native_table_text",
    "ScriptRole",
    "classify_char_script_roles",
    "PDF_NATIVE_SCRIPT_MARKUP_KEY",
    "PDFTextLinkLine",
    "PDFTextLinkRange",
    "PDFTextScriptLine",
    "PDFTextScriptRange",
    "PDFTextStyleLine",
    "PDFTextStyleRange",
]
