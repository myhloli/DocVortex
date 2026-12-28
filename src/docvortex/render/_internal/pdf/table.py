"""HTML table 到可分页 ReportLab 原生表格的安全物化。"""

from __future__ import annotations

from collections import Counter
from copy import copy
from dataclasses import dataclass, replace
from math import isfinite
from typing import Protocol

from bs4 import NavigableString, Tag
from pydantic import ValidationError
from reportlab.pdfbase import pdfmetrics
from reportlab.platypus import Flowable, Image, LongTable, Paragraph, Table, TableStyle

from ....foundation._hyperlink import OFFICE_EXTERNAL_HYPERLINK_SCHEMES, sanitize_hyperlink_target
from ....schema import CodeInlineSpan, EquationInlineSpan, HyperlinkSpan, InlineSpan, InlineStyle, TextSpan, parse_inline_spans
from ..common.html_table import (
    MAX_NESTED_TABLE_DEPTH,
    HtmlTableCell,
    HtmlTableError,
    HtmlTableGrid,
    HtmlTableSource,
)
from ..common.html_table import (
    parse_html_tables as _parse_common_html_tables,
)
from .styles import BORDER_COLOR, SURFACE_COLOR, PdfStyleSet
from .table_content import PdfTableContent

_BLOCK_TAGS = {"address", "article", "blockquote", "div", "figcaption", "footer", "header", "li", "p", "section"}
_SKIPPED_TAGS = {"script", "style", "template", "noscript"}
_NATURAL_MEASURE_WIDTH = 1e6
_SPATIAL_VERTICAL_PADDING = 1


def _spatial_leading(font_size: float) -> float:
    """让实际段落和保守行高下界使用相同的行距规则及浮点运算顺序。"""
    return font_size * 11 / 8.5


class PdfTableError(HtmlTableError):
    """表示 HTML 表格结构或 PDF 表格几何无法安全物化。"""


@dataclass(frozen=True, slots=True)
class SpatialTableOptions:
    """只供原始版式使用的紧凑表格参数，不改变公共渲染选项。"""

    font_size: float = 8.5


@dataclass(frozen=True, slots=True)
class _ColumnPlan:
    """同时保存最终列宽和内容固有宽度，供父级嵌套表正确测量。"""

    widths: list[float]
    minimum: float
    preferred: float


class _SpatialTable(Table):
    """固定区域表格保留固有宽度，避免嵌套时误把分配宽度当作最小宽度。"""

    def __init__(self, data: list[list[object]], plan: _ColumnPlan, repeat_rows: int) -> None:
        """用确定列宽构造原生表格并记录可供外层复用的尺寸约束。"""
        self.column_plan = plan
        super().__init__(data, colWidths=plan.widths, repeatRows=repeat_rows, splitByRow=1, splitInRow=1, hAlign="LEFT")


class _PdfLongTable(LongTable):
    """优先按整行分页，仅在新页也放不下时拆分超高行。"""

    def split(self, availWidth: float, availHeight: float) -> list[Flowable]:
        """先禁用行内拆分尝试分页，页首失败后再启用原有兜底能力。"""
        frame = getattr(self, "_frame", None)
        at_top = frame is None or frame._atTop
        split_in_row = self.splitInRow
        self.splitInRow = 0
        try:
            parts = super().split(availWidth, availHeight)
            if not parts and at_top and self._spanCmds:
                parts = self._split_rowspans(availWidth, availHeight)
        finally:
            self.splitInRow = split_in_row
        for part in parts:
            part.splitInRow = split_in_row
        if not parts and at_top:
            parts = super().split(availWidth, availHeight)
            # 正文行内拆分也失败且表头阻塞分页时，只在分页副本中停止重复表头。
            if (
                not parts
                and self.repeatRows
                and self._getFirstPossibleSplitRowPosition(availHeight, ignoreSpans=True) <= self.repeatRows
            ):
                trial = copy(self)
                trial.repeatRows = 0
                return trial.split(availWidth, availHeight)
        return parts

    def _split_rowspans(self, width: float, height: float) -> list[Flowable]:
        """首选最后可见行边界，若切开的内层合并格撑高首段，则退到该组开始处。"""
        cut = self._getFirstPossibleSplitRowPosition(height, ignoreSpans=True)
        if cut <= self.repeatRows:
            return []
        parts = self._split_rowspans_at(width, height, cut)
        if parts:
            return parts
        group_start = max(
            (top for _, (_, top), (_, bottom) in self._spanCmds if self.repeatRows < top < cut <= bottom),
            default=0,
        )
        return self._split_rowspans_at(width, height, group_start) if group_start else []

    def _split_rowspans_at(self, width: float, height: float, cut: int) -> list[Flowable]:
        """在分页副本中切开跨越指定行的合并格，重新测量后交给原生表格分页。"""
        spans = []
        for command, (left, top), (right, bottom) in self._spanCmds:
            if top < cut <= bottom:
                # 原网格仅左上角有内容，续页沿用原位的空格，保留列跨度和其余行组。
                spans.append((command, (left, top), (right, cut - 1)))
                spans.append((command, (left, cut), (right, bottom)))
            else:
                spans.append((command, (left, top), (right, bottom)))
        if len(spans) == len(self._spanCmds):
            return []
        trial = copy(self)
        trial._spanCmds = spans
        trial._spanRects = {}
        # 合并区域变小后须按实际内容重新计算行高，不能把高段落裁到首段框外。
        trial._argH = trial._rowHeights = [None] * self._nrows
        return LongTable.split(trial, width, height)


class ParagraphBuilder(Protocol):
    """定义表格单元格创建富文本 Paragraph 的回调。"""

    def __call__(self, spans: list[InlineSpan], style: object, max_width: float) -> Paragraph:
        """把单元格行内 span 构造成指定宽度的 Paragraph。"""
        ...


class HtmlImageBuilder(Protocol):
    """定义表格单元格创建离线图片或占位 Flowable 的回调。"""

    def __call__(self, source: str, max_width: float, alt_text: str) -> Flowable:
        """把 HTML img source 转换为图片或宽松占位。"""
        ...


def parse_html_tables(source: HtmlTableSource, *, split_large: bool = False) -> tuple[HtmlTableGrid, ...]:
    """复用共用网格解析，并保持 PDF 私有异常类型不变。"""
    try:
        return _parse_common_html_tables(source, split_large=split_large)
    except HtmlTableError as exc:
        raise PdfTableError(str(exc)) from exc


def build_pdf_tables(
    source: HtmlTableSource,
    *,
    available_width: float,
    styles: PdfStyleSet,
    build_paragraph: ParagraphBuilder,
    build_image: HtmlImageBuilder,
    depth: int = 1,
    spatial: SpatialTableOptions | None = None,
    prepared: PdfTableContent | None = None,
) -> tuple[Table, ...]:
    """把 HTML 表格递归转换为支持合并单元格与重复表头的 PDF 表格。"""
    if depth > MAX_NESTED_TABLE_DEPTH:
        raise PdfTableError(f"Nested table depth exceeds {MAX_NESTED_TABLE_DEPTH}")
    if available_width <= 0:
        raise PdfTableError("available_width must be positive")
    if spatial is not None and depth == 1:
        styles = replace(
            styles,
            table_cell=styles.table_cell.clone(
                "Spatial Table Cell", fontSize=spatial.font_size, leading=_spatial_leading(spatial.font_size), autoLeading="max"
            ),
            table_header=styles.table_header.clone(
                "Spatial Table Header",
                fontSize=spatial.font_size,
                leading=_spatial_leading(spatial.font_size),
                autoLeading="max",
            ),
        )
    prepared = prepared if prepared is not None else PdfTableContent(source)
    prepared.begin_build()
    grids = prepared.grids(source)
    parts = Counter(id(grid.tag) for grid in grids)
    return tuple(
        _build_pdf_table(
            grid,
            available_width=available_width,
            styles=styles,
            build_paragraph=build_paragraph,
            build_image=build_image,
            depth=depth,
            spatial=spatial,
            prepared=prepared,
            split_grid=parts[id(grid.tag)] > 1,
        )
        for grid in grids
    )


def _build_pdf_table(
    grid: HtmlTableGrid,
    *,
    available_width: float,
    styles: PdfStyleSet,
    build_paragraph: ParagraphBuilder,
    build_image: HtmlImageBuilder,
    depth: int,
    spatial: SpatialTableOptions | None = None,
    prepared: PdfTableContent,
    split_grid: bool,
) -> Table:
    """物化一个网格，写入单元格内容、合并区域与固定打印样式。"""
    column_plan = (
        _content_column_widths(grid, available_width, styles, build_paragraph, build_image, depth, spatial, prepared)
        if spatial is not None
        else None
    )
    column_widths = column_plan.widths if column_plan is not None else _column_widths(available_width, grid.column_count)
    # 分片表格复用紧凑内边距，保留稀疏列组的空行位置，避免整页只有空网格。
    horizontal_padding, vertical_padding = (2, _SPATIAL_VERTICAL_PADDING) if spatial is not None or split_grid else (5, 4)
    data: list[list[object]] = [["" for _ in range(grid.column_count)] for _ in range(grid.row_count)]
    commands: list[tuple[object, ...]] = [
        ("GRID", (0, 0), (-1, -1), 0.5, BORDER_COLOR),
        ("VALIGN", (0, 0), (-1, -1), "TOP"),
        ("LEFTPADDING", (0, 0), (-1, -1), horizontal_padding),
        ("RIGHTPADDING", (0, 0), (-1, -1), horizontal_padding),
        ("TOPPADDING", (0, 0), (-1, -1), vertical_padding),
        ("BOTTOMPADDING", (0, 0), (-1, -1), vertical_padding),
    ]
    for row_index in grid.header_rows:
        commands.append(("BACKGROUND", (0, row_index), (-1, row_index), SURFACE_COLOR))
    for placement in grid.cells:
        cell_width = sum(column_widths[placement.column : placement.column + placement.colspan]) - horizontal_padding * 2
        style = styles.table_header if placement.is_header else styles.table_cell
        if cell_width <= 0:
            raise PdfTableError("Merged table cannot fit within the available column width")
        data[placement.row][placement.column] = _cell_flowables(
            placement.tag,
            max_width=max(1.0, cell_width),
            style=style,
            styles=styles,
            build_paragraph=build_paragraph,
            build_image=build_image,
            depth=depth,
            spatial=spatial,
            prepared=prepared,
        )
        if placement.rowspan > 1 or placement.colspan > 1:
            commands.append(
                (
                    "SPAN",
                    (placement.column, placement.row),
                    (placement.end_column, placement.end_row),
                )
            )
    repeat_rows = 0
    while repeat_rows in grid.header_rows:
        repeat_rows += 1
    if column_plan is not None:
        table = _SpatialTable(data, column_plan, repeat_rows)
    else:
        table_class = _PdfLongTable if depth == 1 else Table
        table = table_class(data, colWidths=column_widths, repeatRows=repeat_rows, splitByRow=1, splitInRow=1, hAlign="LEFT")
    table.setStyle(TableStyle(commands))
    return table


def _cell_flowables(
    cell: Tag,
    *,
    max_width: float,
    style: object,
    styles: PdfStyleSet,
    build_paragraph: ParagraphBuilder,
    build_image: HtmlImageBuilder,
    depth: int,
    spatial: SpatialTableOptions | None = None,
    prepared: PdfTableContent,
    measure: bool = False,
) -> list[Flowable]:
    """把单元格文本、图片与直接嵌套表按安全顺序转换为 Flowable。"""
    flowables: list[Flowable] = []
    content = prepared.cell(cell)
    if content.spans:
        flowables.append(
            content.paragraph(
                build_paragraph,
                style,
                max_width,
                prepared.style_key(style),
                consume=not measure,
                fragment_key=prepared.fragment_key(style) if spatial is not None else None,
            )
        )
    for source, alt in content.images:
        flowables.append(build_image(source, max_width, alt))
    for nested in content.nested:
        flowables.extend(
            build_pdf_tables(
                nested,
                available_width=max_width,
                styles=styles,
                build_paragraph=build_paragraph,
                build_image=build_image,
                depth=depth + 1,
                spatial=spatial,
                prepared=prepared,
            )
        )
    if not flowables:
        flowables.append(
            content.paragraph(
                build_paragraph,
                style,
                max_width,
                prepared.style_key(style),
                consume=not measure,
                fragment_key=prepared.fragment_key(style) if spatial is not None else None,
            )
        )
    return flowables


def _content_column_widths(
    grid: HtmlTableGrid,
    width: float,
    styles: PdfStyleSet,
    build_paragraph: ParagraphBuilder,
    build_image: HtmlImageBuilder,
    depth: int,
    spatial: SpatialTableOptions,
    prepared: PdfTableContent,
) -> _ColumnPlan:
    """按真实单元格的最小与自然宽度分配列宽，并把合并格作为跨列约束。"""
    minimum = [spatial.font_size + 4 for _ in range(grid.column_count)]
    preferred = minimum.copy()
    for cell in sorted(grid.cells, key=lambda item: item.colspan):
        style = styles.table_header if cell.is_header else styles.table_cell
        key = (id(cell.tag), prepared.style_key(style))
        # 普通文本的固有宽度独立于分配宽度；资源、公式和嵌套表仍按本次约束真实测量。
        cached = prepared.widths.get(key) if prepared.cell(cell.tag).plain else None
        if cached is None:
            cached = _cell_widths(cell, width, style, styles, build_paragraph, build_image, depth, spatial, prepared)
            if prepared.cell(cell.tag).plain:
                prepared.remember_widths(key, cached)
        min_width, natural_width = cached
        for widths, required in ((minimum, min_width + 4), (preferred, natural_width + 4)):
            columns = range(cell.column, cell.column + cell.colspan)
            deficit = max(0.0, required - sum(widths[index] for index in columns)) / cell.colspan
            for index in columns:
                widths[index] += deficit
    preferred = [max(low, high) for low, high in zip(minimum, preferred)]
    low_sum, high_sum = sum(minimum), sum(preferred)
    if width <= low_sum:
        # 极窄区域保留真实最小宽度，由外层重建后缩放，不能让内边距挤出单元格。
        return _ColumnPlan(minimum, low_sum, high_sum)
    if width >= high_sum:
        return _ColumnPlan([value + (width - high_sum) / grid.column_count for value in preferred], low_sum, high_sum)
    ratio = (width - low_sum) / (high_sum - low_sum)
    return _ColumnPlan([low + ratio * (high - low) for low, high in zip(minimum, preferred)], low_sum, high_sum)


def _cell_widths(cell, width, style, styles, build_paragraph, build_image, depth, spatial, prepared) -> tuple[float, float]:
    """测量单元格的真实最小宽度和自然宽度，不保存参与 wrap 的可变对象。"""
    flows = _cell_flowables(
        cell.tag,
        max_width=max(1.0, width - 4),
        style=style,
        styles=styles,
        build_paragraph=build_paragraph,
        build_image=build_image,
        depth=depth,
        spatial=spatial,
        prepared=prepared,
        measure=True,
    )
    if len(flows) == 1 and isinstance(flows[0], Paragraph) and prepared.cell(cell.tag).unstyled:
        measured = _simple_cjk_widths(flows[0], prepared)
        if measured is not None:
            return measured
    min_width = natural_width = 0.0
    for flow in flows:
        if isinstance(flow, Paragraph):
            measured_minimum = _paragraph_minimum_width(flow)
            flow.wrap(_NATURAL_MEASURE_WIDTH, 1e9)
            min_width = max(min_width, measured_minimum)
            natural_width = max([natural_width, *flow.getActualLineWidths0()])
        elif isinstance(flow, _SpatialTable):
            min_width = max(min_width, flow.column_plan.minimum)
            natural_width = max(natural_width, flow.column_plan.preferred)
        else:
            measured_width, _ = flow.wrap(width, 1e9)
            min_width = max(min_width, measured_width if isinstance(flow, Image) else flow.minWidth())
            natural_width = max(natural_width, measured_width)
    return min_width, natural_width


def _simple_cjk_widths(paragraph: Paragraph, prepared: PdfTableContent) -> tuple[float, float] | None:
    """对不会发生断行的简单 CJK 内容直接测宽，保留 ReportLab 的逐字符累加和余量还原。"""
    style = paragraph.style
    if (
        style.wordWrap != "CJK"
        or paragraph.bulletText
        or style.endDots
        or any(getattr(style, name, 0) for name in ("leftIndent", "rightIndent", "firstLineIndent"))
        or getattr(paragraph, "_splitpara", False)
        or any(
            hasattr(fragment, "cbDefn") or hasattr(fragment, "lineBreak") or type(getattr(fragment, "text", None)) is not str
            for fragment in paragraph.frags
        )
    ):
        return None
    minimum = total = 0.0
    for fragment in paragraph.frags:
        for character in fragment.text:
            width = prepared.character_width(fragment.fontName, fragment.fontSize, character)
            if not isfinite(width) or width < 0:
                return None
            total += width
            if total > _NATURAL_MEASURE_WIDTH:
                return None
            if not character.isspace():
                minimum = max(minimum, width)
    # getActualLineWidths0 使用 width - extraSpace，不能直接返回 total 而改变浮点舍入。
    return minimum, _NATURAL_MEASURE_WIDTH - (_NATURAL_MEASURE_WIDTH - total)


def _paragraph_minimum_width(paragraph: Paragraph) -> float:
    """CJK 段落按真实可断开的字符计最小列宽，同时保留行内公式的完整宽度。"""
    if paragraph.style.wordWrap != "CJK":
        return paragraph.minWidth()
    widths = [0.0]
    for fragment in paragraph.frags:
        image = getattr(fragment, "cbDefn", None)
        if image is not None:
            widths.append(float(image.width))
        text = getattr(fragment, "text", "")
        widths.extend(pdfmetrics.stringWidth(char, fragment.fontName, fragment.fontSize) for char in text if not char.isspace())
    return max(widths)


def _html_cell_spans(cell: Tag) -> list[InlineSpan]:
    """把单元格中非图片、非嵌套表内容转换为严格 InlineSpan。"""
    spans: list[InlineSpan] = []
    for child in cell.children:
        spans.extend(_html_node_spans(child, styles=(), allow_links=True))
    if not spans:
        return []
    try:
        return parse_inline_spans(spans)
    except (TypeError, ValidationError, ValueError) as exc:
        raise PdfTableError("HTML table cell inline content is invalid") from exc


def _html_node_spans(node: object, *, styles: tuple[InlineStyle, ...], allow_links: bool) -> list[InlineSpan]:
    """递归解析安全 HTML 富文本标签，忽略活动内容与独立视觉节点。"""
    if isinstance(node, NavigableString):
        text = str(node)
        return [TextSpan(type="text", content=text, styles=list(styles))] if text else []
    if not isinstance(node, Tag):
        return []
    name = (node.name or "").lower()
    if name in _SKIPPED_TAGS or name in {"img", "table"}:
        return []
    if name == "br":
        return [TextSpan(type="text", content="\n", styles=list(styles))]
    if name == "eq":
        content = node.get_text()
        return [EquationInlineSpan(type="equation_inline", content=content)] if content.strip() else []
    if name == "code":
        content = node.get_text()
        return [CodeInlineSpan(type="code_inline", content=content)] if content else []
    style_name: InlineStyle | None = {
        "b": "bold",
        "strong": "bold",
        "i": "italic",
        "em": "italic",
        "u": "underline",
        "s": "strikethrough",
        "del": "strikethrough",
        "sup": "superscript",
        "sub": "subscript",
    }.get(name)
    child_styles = tuple(dict.fromkeys((*styles, style_name))) if style_name is not None else styles
    if name == "a" and allow_links:
        children = [
            span
            for child in node.children
            for span in _html_node_spans(child, styles=child_styles, allow_links=False)
            if not isinstance(span, HyperlinkSpan)
        ]
        target = sanitize_hyperlink_target(
            node.get("href"),
            allowed_schemes=OFFICE_EXTERNAL_HYPERLINK_SCHEMES,
            allow_relative=True,
            allow_fragment=True,
        )
        if target is not None and children:
            try:
                return [HyperlinkSpan(type="hyperlink", url=target, content=children)]  # type: ignore[arg-type]
            except ValidationError:
                pass
        return children
    spans = [span for child in node.children for span in _html_node_spans(child, styles=child_styles, allow_links=allow_links)]
    if name in _BLOCK_TAGS and spans and not _spans_end_with_newline(spans):
        spans.append(TextSpan(type="text", content="\n"))
    return spans


def _spans_end_with_newline(spans: list[InlineSpan]) -> bool:
    """判断当前 span 序列是否已经以普通文本换行结束。"""
    return bool(spans and isinstance(spans[-1], TextSpan) and spans[-1].content.endswith("\n"))


def _column_widths(total_width: float, column_count: int) -> list[float]:
    """把可用宽度确定性地均分到全部逻辑列。"""
    if column_count <= 0:
        raise PdfTableError("Table must contain at least one column")
    base = total_width / column_count
    return [base for _ in range(column_count)]


__all__ = [
    "HtmlTableCell",
    "HtmlTableGrid",
    "MAX_NESTED_TABLE_DEPTH",
    "PdfTableError",
    "build_pdf_tables",
    "parse_html_tables",
]
