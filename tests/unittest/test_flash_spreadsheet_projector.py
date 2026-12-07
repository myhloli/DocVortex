from __future__ import annotations

import random
from io import BytesIO
from xml.etree import ElementTree as ET
from zipfile import ZipFile

import pytest
from _ooxml_mtef_test_utils import M_NS, XDR_NS, _rewrite_zip
from _span_test_utils import inline
from bs4 import BeautifulSoup
from openpyxl import Workbook
from openpyxl.cell.rich_text import CellRichText, TextBlock
from openpyxl.cell.text import InlineFont
from openpyxl.drawing.image import Image as XlsxImage
from openpyxl.styles import Alignment, Font, GradientFill, PatternFill
from openpyxl.worksheet.worksheet import Worksheet
from PIL import Image

from docvortex.analyzers.native import XlsxModel
from docvortex.analyzers.native.office.spreadsheet import region_discovery
from docvortex.analyzers.native.office.spreadsheet.html import render_spreadsheet_table
from docvortex.analyzers.native.office.spreadsheet.models import AnchoredBlock, ExcelCell, ExcelTable, SheetImage
from docvortex.analyzers.native.office.spreadsheet.projector import SpreadsheetProjector
from docvortex.analyzers.native.office.xls.xls_converter import _XlsPageBuilder
from docvortex.analyzers.native.office.xlsx import xlsx_converter as xlsx_converter_module
from docvortex.analyzers.native.office.xlsx.xlsx_converter import XlsxConverter
from docvortex.errors import ResourceLimitError
from docvortex.schema import BlockType


@pytest.mark.parametrize(
    ("fill", "background"),
    [
        (PatternFill(), None),
        (PatternFill(patternType="solid", fgColor="FF99CCFF"), "#99CCFF"),
        (PatternFill(patternType="darkGrid", fgColor="FF99CCFF"), None),
        (GradientFill(stop=("FFFFFF", "99CCFF")), None),
        (GradientFill(type="path", stop=("FFFFFF", "99CCFF")), None),
    ],
    ids=["none", "solid", "pattern", "linear-gradient", "path-gradient"],
)
def test_cell_fill_preserves_content_and_supported_styles(fill: PatternFill | GradientFill, background: str | None) -> None:
    """验证不同填充经过 StyleProxy 后均能提取内容，渐变不影响字体、对齐或纯色支持。"""
    workbook = Workbook()
    sheet = workbook.active
    assert sheet is not None
    sheet["A1"] = 240
    sheet["A1"].fill = fill
    sheet["A1"].font = Font(b=True, i=True, color="FF112233")
    sheet["A1"].alignment = Alignment(horizontal="center", vertical="top")
    styles = SpreadsheetProjector()._extract_cell_style(sheet["A1"])
    expected = {
        "font-weight": "bold",
        "font-style": "italic",
        "color": "#112233",
        "text-align": "center",
        "vertical-align": "top",
    }
    if background is not None:
        expected["background-color"] = background
    assert styles == expected

    # 单格也会经过样式提取；通过公共入口锁定 issue 中的最小失败路径。
    stream = BytesIO()
    workbook.save(stream)
    pages = XlsxModel().predict(BytesIO(stream.getvalue()))
    assert pages == [[{"type": BlockType.TEXT, "content": inline("240")}]]


def test_xlsx_mixed_fills_preserve_all_sheets_and_merged_cells() -> None:
    """验证两类渐变与纯色混用时仍输出全部工作表、单元格内容和合并跨度。"""
    workbook = Workbook()
    sheet = workbook.active
    assert sheet is not None
    sheet.title = "Mixed"
    sheet.append(["linear", "path", "solid"])
    sheet.append(["merged", None, "plain"])
    sheet.merge_cells("A2:B2")
    sheet["A1"].fill = GradientFill(stop=("FFFFFF", "99CCFF"))
    sheet["B1"].fill = GradientFill(type="path", stop=("FFFFFF", "99CCFF"))
    sheet["C1"].fill = PatternFill(patternType="solid", fgColor="FF99CCFF")
    sheet["A2"].fill = GradientFill(stop=("FFFFFF", "99CCFF"))
    workbook.create_sheet("Following")["A1"] = "still parsed"
    stream = BytesIO()
    workbook.save(stream)

    pages = XlsxModel().predict(BytesIO(stream.getvalue()))
    assert len(pages) == 2
    table = next(block for block in pages[0] if block["type"] == BlockType.TABLE)
    soup = BeautifulSoup(table["content"], "html.parser")
    cells = soup.find_all(["th", "td"])
    assert [cell.get_text() for cell in cells] == ["linear", "path", "solid", "merged", "plain"]
    assert cells[3]["colspan"] == "2"
    assert pages[1][-1] == {"type": BlockType.TEXT, "content": inline("still parsed")}


def _cell(
    row: int,
    col: int,
    text: str,
    *,
    row_span: int = 1,
    col_span: int = 1,
    media: list[str] | None = None,
    equations: list[str] | None = None,
    text_is_html: bool = False,
    source_row: int | None = None,
    source_col: int | None = None,
) -> ExcelCell:
    """构造具有完整默认值的共享单元格测试对象。"""
    return ExcelCell(
        row=row,
        col=col,
        text=text,
        row_span=row_span,
        col_span=col_span,
        media=media or [],
        equations=equations or [],
        text_is_html=text_is_html,
        source_row=source_row,
        source_col=source_col,
    )


def test_shared_html_renderer_preserves_escape_merge_media_and_equation_order() -> None:
    """验证纯 renderer 保留转义、合并格以及文本媒体公式顺序。"""
    table = ExcelTable(
        anchor=(0, 0),
        num_rows=2,
        num_cols=2,
        data=[
            _cell(0, 0, "A&B"),
            _cell(
                0,
                1,
                "<strong>rich</strong>",
                media=['<img src="data:image/png;base64,AA==" />'],
                equations=["x+1"],
                text_is_html=True,
            ),
            _cell(1, 0, "merged", col_span=2),
        ],
    )

    rendered = render_spreadsheet_table(table)
    soup = BeautifulSoup(rendered, "html.parser")
    cells = soup.find_all(["th", "td"])

    assert "A&amp;B" in rendered
    rich_html = str(cells[1])
    assert rich_html.index("<strong>rich</strong>") < rich_html.index("<img") < rich_html.index("<eq>x+1</eq>")
    assert cells[2]["colspan"] == "2"
    assert len(soup.find_all("tr")) == 2


@pytest.mark.parametrize(
    ("media", "equations", "text_is_html"),
    [
        (["<img/>"], [], False),
        ([], ["x"], False),
        ([], [], True),
    ],
)
def test_singleton_with_structured_content_remains_table(
    media: list[str],
    equations: list[str],
    text_is_html: bool,
) -> None:
    """验证带媒体、公式或 HTML 的单格不会错误降级为文本。"""
    projector = SpreadsheetProjector()
    plain = ExcelTable(anchor=(0, 0), num_rows=1, num_cols=1, data=[_cell(0, 0, "plain")])
    structured = ExcelTable(
        anchor=(0, 0),
        num_rows=1,
        num_cols=1,
        data=[_cell(0, 0, "value", media=media, equations=equations, text_is_html=text_is_html)],
    )

    assert projector._build_block_from_excel_table(plain)["type"] == BlockType.TEXT
    assert projector._build_block_from_excel_table(structured)["type"] == BlockType.TABLE


def test_projector_materializes_safe_links_rich_text_media_and_equations() -> None:
    """验证单元格 IR 在渲染前已完整持有链接、富文本、媒体和公式。"""
    workbook = Workbook()
    sheet = workbook.active
    assert sheet is not None
    sheet["A1"] = "link"
    sheet["A1"].hyperlink = "https://example.test/path"
    sheet["B1"] = CellRichText([TextBlock(InlineFont(b=True), "Bold"), " plain"])
    projector = SpreadsheetProjector()
    projector.workbook = workbook
    projector.math_map = {(0, 1): ["x"]}
    projector.table_image_map[(0, 1)].append("<img/>")

    link_cell = projector._build_excel_cell(sheet, 0, 0, 0, 0)
    rich_cell = projector._build_excel_cell(sheet, 0, 1, 0, 1)

    assert link_cell.text == '<a href="https://example.test/path">link</a>'
    assert link_cell.text_is_html is True
    assert rich_cell.text == "<strong>Bold</strong> plain"
    assert rich_cell.media == ["<img/>"]
    assert rich_cell.equations == ["x"]


def test_gap_discovery_sparse_cells_and_merged_spans_are_stable() -> None:
    """验证 gap 候选、稀疏扫描和合并跨度沿用当前算法。"""
    workbook = Workbook()
    sheet = workbook.active
    assert sheet is not None
    sheet["A1"] = "left"
    sheet["C1"] = "right"
    projector = SpreadsheetProjector()
    projector.workbook = workbook

    gap_zero = projector._find_data_tables_with_gap_raw(sheet, 0)
    gap_one = projector._find_data_tables_with_gap_raw(sheet, 1)

    assert len(gap_zero) == 2
    assert [(table.num_rows, table.num_cols) for table in gap_one] == [(1, 3)]

    merged = workbook.create_sheet("Merged")
    merged["A1"] = "merged"
    merged.merge_cells("A1:B1")
    merged_table = projector._find_data_tables_with_gap_raw(merged, 0)[0]
    assert merged_table.data[0].col_span == 2

    sparse = workbook.create_sheet("Sparse")
    sparse["A1"] = "first"
    sparse.cell(row=1000, column=1000, value="last")
    initial_cell_count = len(sparse._cells)
    assert len(projector._find_data_tables_with_gap_raw(sparse, 0)) == 2
    assert len(sparse._cells) == initial_cell_count


def test_semantic_subset_filter_keeps_only_maximal_table() -> None:
    """验证候选过滤只删除语义坐标严格属于另一候选的表格。"""
    projector = SpreadsheetProjector()
    subset = ExcelTable(
        anchor=(0, 0),
        num_rows=1,
        num_cols=1,
        data=[_cell(0, 0, "a", source_row=0, source_col=0)],
    )
    superset = ExcelTable(
        anchor=(0, 0),
        num_rows=1,
        num_cols=2,
        data=[
            _cell(0, 0, "a", source_row=0, source_col=0),
            _cell(0, 1, "b", source_row=0, source_col=1),
        ],
    )

    assert projector._filter_semantic_subset_tables([subset, superset]) == [superset]


def test_hidden_sheet_titles_and_standalone_images_remain_separate() -> None:
    """验证隐藏 sheet、非空页标题和未吸收图片继续遵守原边界。"""
    workbook = Workbook()
    first = workbook.active
    assert first is not None
    first.title = "First"
    hidden = workbook.create_sheet("Hidden")
    hidden.sheet_state = Worksheet.SHEETSTATE_HIDDEN
    workbook.create_sheet("Second")
    projector = SpreadsheetProjector()
    projector.workbook = workbook

    assert [sheet.title for sheet in projector._iter_sheets_to_convert()] == ["First", "Second"]
    sheet_pages = [("First", [{"type": BlockType.TEXT, "content": inline("a")}]), ("Empty", [])]
    projector._prepend_sheet_titles(sheet_pages)
    assert sheet_pages[0][1][0] == {
        "type": BlockType.PARAGRAPH_TITLE,
        "level": 2,
        "content": inline("First"),
    }
    assert sheet_pages[1][1] == []

    projector.cur_page = []
    projector.sheet_images = [
        SheetImage(anchor=(0, 0), image_base64="used"),
        SheetImage(anchor=(1, 0), latex="x"),
        SheetImage(anchor=(2, 0), image_base64="free"),
    ]
    projector._find_images_in_sheet({(0, 0)})
    assert projector.cur_page == [{"type": BlockType.IMAGE, "image_base64": "free"}]


class _OrderingProjector(SpreadsheetProjector):
    """为稳定排序测试提供不依赖表格发现的确定性 artifacts。"""

    def _find_tables_in_sheet(
        self,
        sheet: Worksheet,
    ) -> tuple[set[tuple[int, int]], list[AnchoredBlock]]:
        """返回一个位置较后的表格 block。"""
        return set(), [((1, 0), 0, {"type": BlockType.TABLE, "content": "table"})]

    def _find_charts_in_sheet(self, sheet: Worksheet) -> list[AnchoredBlock]:
        """返回与公式同 anchor 但优先级较后的 chart。"""
        return [((0, 1), 10, {"type": BlockType.CHART, "content": "chart"})]

    def _find_additional_visual_artifacts(
        self,
        used_cells: set[tuple[int, int]],
    ) -> list[AnchoredBlock]:
        """返回与 chart 同 anchor 但优先级更高的公式。"""
        return [((0, 1), 5, {"type": BlockType.EQUATION, "content": "equation"})]

    def _find_images_in_sheet(self, used_cells: set[tuple[int, int]] | None = None) -> None:
        """在几何排序完成后追加独立图片。"""
        self.cur_page.append({"type": BlockType.IMAGE, "image_base64": "image"})


def test_sheet_projection_sorts_artifacts_before_standalone_images() -> None:
    """验证排序键固定为 anchor、priority，独立图片最后输出。"""
    workbook = Workbook()
    sheet = workbook.active
    assert sheet is not None
    projector = _OrderingProjector()
    projector.workbook = workbook

    projector._convert_sheet(sheet)

    assert [block["type"] for block in projector.cur_page] == [
        BlockType.EQUATION,
        BlockType.CHART,
        BlockType.TABLE,
        BlockType.IMAGE,
    ]


def test_xls_and_xlsx_depend_only_on_shared_projector_contract() -> None:
    """验证最终继承关系和旧 XLSX 私有表格模型均已严格迁移。"""
    assert issubclass(_XlsPageBuilder, SpreadsheetProjector)
    assert issubclass(XlsxConverter, SpreadsheetProjector)
    assert XlsxConverter not in _XlsPageBuilder.__mro__
    assert not hasattr(xlsx_converter_module, "DataRegion")
    assert not hasattr(xlsx_converter_module, "ExcelCell")
    assert not hasattr(xlsx_converter_module, "ExcelTable")
    assert not hasattr(XlsxConverter, "excel_table_to_html")


@pytest.mark.parametrize(
    ("merges", "values", "sheet_size", "size"),
    [
        (["A1:B1"], ["A1"], (1, 2), (1, 2)),
        (["A1:C1"], ["A1"], (1, 3), (1, 3)),
        (["A1:B2"], ["A1"], (2, 2), (2, 2)),
        (["A1:B1", "A2:B2"], ["A1", "A2"], (2, 2), (2, 2)),
        (["A1:D1", "A2:IV2", "A3:B3"], ["A1", "A2", "A3"], (3, 4), (3, 2)),
        (["A1:A2", "B1:B2"], ["A1", "B1"], (2, 2), (2, 2)),
        (["A1:A64"], ["A1"], (64, 1), (64, 1)),
        (["A1:A65"], ["A1"], (1, 1), (1, 1)),
        (["A1:IV1"], ["A1"], (1, 1), (1, 1)),
        (["A1:XFD1"], ["A1", "A2", "B2", "C2", "D2"], (2, 4), (2, 4)),
        (["A1:A50000"], ["A1"], (1, 1), (1, 1)),
        (["A1:A20"], ["A1", "B1", "B2"], (20, 2), (2, 2)),
        (["E1:XFD1"], ["A1", "B1", "C1", "D1"], (1, 4), (1, 4)),
    ],
)
def test_merge_bounds_before_gap_scoring(
    merges: list[str], values: list[str], sheet_size: tuple[int, int], size: tuple[int, int]
) -> None:
    """分别校验工作表发现边界与成表尺寸：长尾提前裁剪，短尾由区域覆盖决定。"""
    sheet = Workbook().active
    for coord in values:
        sheet[coord] = coord
    for ref in merges:
        sheet.merged_cells.add(ref)
    projector = SpreadsheetProjector()
    bounds = projector._find_true_data_bounds(sheet)
    assert (bounds.max_row, bounds.max_col) == sheet_size
    (table,) = projector._find_data_tables(sheet)
    assert (table.num_rows, table.num_cols) == size
    assert [cell.text for cell in table.data if cell.text] == values
    height, width = projector._get_merged_cell_lookup(sheet).get_anchor_span(0, 0)
    assert (table.data[0].row_span, table.data[0].col_span) == (min(height, size[0]), min(width, size[1]))
    assert all(cell.row + cell.row_span <= size[0] and cell.col + cell.col_span <= size[1] for cell in table.data)


def test_empty_merge_leading_edges_respect_sparse_assets() -> None:
    """空合并的左、上边界裁到内容区；带隐藏素材的合并保留原锚点。"""
    sheet = Workbook().active
    sheet["C3"] = "value"
    sheet.merged_cells.add("A3:B3")
    sheet.merged_cells.add("C1:C2")
    sheet.merged_cells.add("A4:B4")
    projector = SpreadsheetProjector()
    projector.table_image_map[(3, 1)] = ["image"]
    projector.math_map[(1, 3)] = ["x"]
    lookup = projector._get_merged_cell_lookup(sheet)
    assert not lookup.contains_merged_cell(2, 0)
    assert lookup.contains_merged_cell(2, 1)
    assert not lookup.contains_merged_cell(0, 2)
    assert lookup.contains_merged_cell(1, 2)
    assert lookup.get_anchor_span(3, 0) == (1, 2)


@pytest.mark.parametrize("vertical", [False, True])
def test_each_table_trims_its_own_merge_before_charging(vertical: bool) -> None:
    """远处独立表使工作表不能整体裁尾时，当前表仍按自己的内容边界计费。"""
    sheet = Workbook().active
    sheet["A1"] = "header"
    for pos in ["B1", "B2", "B3", "B4"] if vertical else ["A2", "B2", "C2", "D2"]:
        sheet[pos] = pos
    sheet.merge_cells("A1:A26" if vertical else "A1:Z1")
    sheet["AC30"] = "separate"
    projector = SpreadsheetProjector()
    first, second = projector._find_data_tables(sheet)
    size = (4, 2) if vertical else (2, 4)
    assert (first.num_rows, first.num_cols) == size
    assert (first.data[0].row_span, first.data[0].col_span) == ((4, 1) if vertical else (1, 4))
    assert second.anchor == (28, 29)
    assert projector._materialized_grid_slots == 9


def test_interior_missing_cells_keep_assets_without_writing_to_sheet() -> None:
    """投影空白与纯素材格时不向 worksheet 插入任何新对象。"""
    sheet = Workbook().active
    sheet.append(["a", "b", "c"])
    sheet["A2"] = "d"
    original = set(sheet._cells)
    projector = SpreadsheetProjector()
    projector.table_image_map[(1, 1)] = ["image"]
    projector.math_map[(1, 1)] = ["x"]
    (table,) = projector._find_data_tables(sheet)
    assert set(sheet._cells) == original
    assert table.data[-2] == _cell(1, 1, "", media=["image"], equations=["x"], source_row=1, source_col=1)
    assert table.data[-1] == _cell(1, 2, "", source_row=1, source_col=2)


def test_empty_sheet_with_merge_does_not_build_row_index() -> None:
    """只有合并声明而无起点的工作表沿用原边界，投影时无需创建行索引。"""
    sheet = Workbook().active
    sheet.merged_cells.add("A1:A65536")
    projector = SpreadsheetProjector()
    assert projector._find_true_data_bounds(sheet).max_row == 65536
    assert projector._find_data_tables(sheet) == []
    assert not projector._merged_cell_lookup_cache


def test_finite_merges_past_row_or_col_255_are_preserved() -> None:
    """高坐标处的正常小合并（相对溢出远小于阈值）不得因绝对坐标大于 255 被误裁。"""
    sheet_row = Workbook().active
    sheet_row["A299"] = "k"
    sheet_row["B299"] = "v"
    sheet_row["A300"] = "footer"
    sheet_row.merge_cells("A300:B301")
    (table_row,) = SpreadsheetProjector()._find_data_tables(sheet_row)
    assert (table_row.num_rows, table_row.num_cols) == (3, 2)
    footer = next(cell for cell in table_row.data if cell.text == "footer")
    assert (footer.row_span, footer.col_span) == (2, 2)

    sheet_col = Workbook().active
    sheet_col["KO1"] = "wide-offset"
    sheet_col.merge_cells("KO1:KP1")
    (table_col,) = SpreadsheetProjector()._find_data_tables(sheet_col)
    assert (table_col.num_rows, table_col.num_cols) == (1, 2)
    assert (table_col.data[0].row_span, table_col.data[0].col_span) == (1, 2)


@pytest.mark.parametrize(
    ("merge", "other", "size", "anchor"), [("A1:B1", "A10", (1, 2), (0, 9)), ("A1:A2", "J1", (2, 1), (9, 0))]
)
def test_independent_table_keeps_short_merge(merge: str, other: str, size: tuple[int, int], anchor: tuple[int, int]) -> None:
    """孤立合并单元格即使在同表另一处有内容，仍保留跨度与表格块类型。"""
    sheet = Workbook().active
    sheet["A1"] = "title"
    sheet.merge_cells(merge)
    sheet[other] = "other"
    projector = SpreadsheetProjector()
    first, second = projector._find_data_tables(sheet)
    assert (first.num_rows, first.num_cols) == size
    assert (first.data[0].row_span, first.data[0].col_span) == size
    assert projector._build_block_from_excel_table(first)["type"] == BlockType.TABLE
    assert second.anchor == anchor
    assert projector._build_block_from_excel_table(second) == {"type": BlockType.TEXT, "content": inline("other")}


@pytest.mark.parametrize(
    ("merge", "other"),
    [("A1:A65", "D100"), ("A1:BM1", "D100"), ("A1:BM1", "CZ10"), ("A1:IV1", "J100"), ("A1:A500", "Z10")],
)
def test_long_merge_is_singleton_with_or_without_distant_cell(merge: str, other: str) -> None:
    """远端独立单元格不应改变长合并的尺寸、物化预算或正文块。"""
    for distant_cell in (None, other):
        sheet = Workbook().active
        sheet["A1"] = "title"
        sheet.merge_cells(merge)
        if distant_cell:
            sheet[distant_cell] = "other"
        projector = SpreadsheetProjector()
        tables = projector._select_best_tables(sheet)
        assert tables[0] == ExcelTable(
            anchor=(0, 0), num_rows=1, num_cols=1, data=[_cell(0, 0, "title", source_row=0, source_col=0)]
        )
        assert projector._build_block_from_excel_table(tables[0]) == {"type": BlockType.TEXT, "content": inline("title")}
        assert len(tables) == projector._materialized_grid_slots == (2 if distant_cell else 1)


@pytest.mark.parametrize("distant", [False, True])
def test_long_header_merge_matches_local_table_width(distant: bool) -> None:
    """单行超长表头只跨本表四列，远端内容不改变输出或预算。"""
    sheet = Workbook().active
    sheet["A1"] = "header"
    sheet.merge_cells("A1:IV1")
    for row in range(2, 6):
        sheet.append([f"{col}{row}" for col in "ABCD"])
    if distant:
        sheet["J100"] = "other"
    projector = SpreadsheetProjector()
    first, *others = projector._find_data_tables(sheet)
    assert (first.num_rows, first.num_cols) == (5, 4)
    block = projector._build_block_from_excel_table(first)
    assert block["type"] == BlockType.TABLE
    assert 'colspan="4"' in block["content"]
    assert [cell.text for cell in first.data] == ["header", *(f"{col}{row}" for row in range(2, 6) for col in "ABCD")]
    assert len(others) == int(distant)
    assert projector._materialized_grid_slots == 20 + len(others)


@pytest.mark.parametrize("vertical", [False, True])
@pytest.mark.parametrize("oversized", [False, True])
@pytest.mark.parametrize("distant", [False, True])
def test_partly_overlapping_merge_tails_keep_common_edge(vertical: bool, oversized: bool, distant: bool) -> None:
    """两个不同长度的合并应保留共同覆盖的最后一行或列。"""
    sheet = Workbook().active
    sheet["A1"] = "one"
    sheet["B1" if vertical else "A2"] = "two"
    merges = ("A1:A2", "B1:B256" if oversized else "B1:B3") if vertical else ("A1:B1", "A2:IV2" if oversized else "A2:C2")
    for merge in merges:
        sheet.merge_cells(merge)
    if distant:
        sheet["X20"] = "other"
    table, *others = SpreadsheetProjector()._find_data_tables(sheet)
    assert len(others) == int(distant)
    assert (table.num_rows, table.num_cols) == (2, 2)
    assert [(c.row_span, c.col_span) for c in table.data] == [((2, 1) if vertical else (1, 2))] * 2
    assert render_spreadsheet_table(table).count('rowspan="2"' if vertical else 'colspan="2"') == 2


@pytest.mark.parametrize(("image_pos", "math_pos"), [((-1, 0), (0, -1)), ((1_048_576, 0), (0, 16_384))])
def test_out_of_grid_positions_do_not_extend_bounds(image_pos: tuple[int, int], math_pos: tuple[int, int]) -> None:
    """越界单元格与素材不参与边界和物化，素材仍保留原映射。"""
    sheet = Workbook().active
    sheet.append(["a", "b"])
    projector = SpreadsheetProjector()
    sheet["XFE1"] = "outside Excel"
    projector.table_image_map[image_pos] = ["image"]
    projector.math_map[math_pos] = ["z"]
    bounds = projector._find_true_data_bounds(sheet)
    assert (bounds.min_row, bounds.max_row, bounds.min_col, bounds.max_col) == (1, 1, 1, 2)
    (table,) = projector._find_data_tables(sheet)
    assert [c.text for c in table.data] == ["a", "b"]
    assert projector.table_image_map[image_pos] == ["image"] and projector.math_map[math_pos] == ["z"]


@pytest.mark.parametrize(
    ("image_pos", "equation_pos"),
    [((-1, 0), (0, -1)), ((2**63, 0), (0, 16_384)), ((0, 16_384), (2**63, 0))],
)
def test_out_of_grid_xlsx_drawing_emits_standalone_image_and_equation(
    image_pos: tuple[int, int], equation_pos: tuple[int, int]
) -> None:
    """真实 drawing part 含越界坐标时，正文表格、独立图片与 OMML 都能导出。"""
    workbook = Workbook()
    sheet = workbook.active
    sheet.append(["a", "b"])
    png = BytesIO()
    Image.new("RGB", (2, 2), "red").save(png, "PNG")
    sheet.add_image(XlsxImage(png), "A1")
    stream = BytesIO()
    workbook.save(stream)
    part = "xl/drawings/drawing1.xml"
    with ZipFile(stream) as archive:
        drawing = ET.fromstring(archive.read(part))
    anchor = drawing.find(f"{{{XDR_NS}}}oneCellAnchor")
    anchor.find(f"{{{XDR_NS}}}from/{{{XDR_NS}}}row").text = str(image_pos[0])
    anchor.find(f"{{{XDR_NS}}}from/{{{XDR_NS}}}col").text = str(image_pos[1])
    formula = ET.SubElement(drawing, f"{{{XDR_NS}}}oneCellAnchor")
    marker = ET.SubElement(formula, f"{{{XDR_NS}}}from")
    ET.SubElement(marker, f"{{{XDR_NS}}}row").text = str(equation_pos[0])
    ET.SubElement(marker, f"{{{XDR_NS}}}col").text = str(equation_pos[1])
    math = ET.SubElement(formula, f"{{{M_NS}}}oMath")
    run = ET.SubElement(math, f"{{{M_NS}}}r")
    ET.SubElement(run, f"{{{M_NS}}}t").text = "z"
    source = _rewrite_zip(stream.getvalue(), {part: ET.tostring(drawing)}, {})
    (page,) = XlsxModel().predict(BytesIO(source))
    (table,) = [b for b in page if b["type"] == BlockType.TABLE]
    assert [c.get_text() for c in BeautifulSoup(table["content"], "html.parser").find_all(["th", "td"])] == ["a", "b"]
    assert any(b["type"] == BlockType.IMAGE and b["image_base64"] for b in page)
    assert any(b["type"] == BlockType.EQUATION and b["content"] == "z" for b in page)


def test_sparse_summary_matches_dense_with_overlaps_and_disconnected_assets(monkeypatch: pytest.MonkeyPatch) -> None:
    """覆盖重叠、裁边、非成员素材与连续空行的评分应逐字段匹配稠密掩码。"""
    sheet = Workbook().active
    sheet["D6"] = "first"
    sheet["F8"] = "overlap"
    sheet["IZ270"] = "clipped"
    projector = SpreadsheetProjector()
    projector.math_map[(151, 153)] = ["x"]
    semantic, _ = projector._sheet_semantic_predicates(sheet)
    spans = {(5, 3): (18, 11), (7, 5): (26, 42), (269, 259): (31, 22)}
    region = region_discovery.ConnectedRegion(frozenset(spans), 5, 270, 3, 261)

    def span_at(row, col):
        """只给三个锚点提供跨度，独立素材占一格。"""
        return spans.get((row, col), (1, 1))

    sparse = region_discovery._summarize_single_region(region, semantic, span_at)
    monkeypatch.setattr(region_discovery, "_MAX_DENSE_SUMMARY_AREA", region.num_rows * region.num_cols)
    assert sparse == region_discovery._summarize_single_region(region, semantic, span_at)
    assert sparse["content_area"] == 18 * 11 + 26 * 42 - 16 * 9 + 2 * 3 + 1


@pytest.mark.parametrize("dense", [False, True])
@pytest.mark.parametrize("merged", [False, True])
def test_sparse_coverage_only_sweeps_merges(dense: bool, merged: bool, monkeypatch: pytest.MonkeyPatch) -> None:
    """固定种子混排行内空隙、普通格和合并格；扫描线只处理合并跨度。"""
    rng = random.Random(42)
    region = region_discovery.ConnectedRegion(frozenset(), 0, 256, 0, 255)
    spans = {}
    for row in range(region.num_rows):
        for col in range(region.num_cols):
            if dense or rng.random() < 0.08:
                spans[row, col] = (rng.randint(1, 4), rng.randint(1, 5)) if merged and rng.random() < 0.05 else (1, 1)

    def has_content(row: int, col: int) -> bool:
        """返回该位置是否有生成的语义锚点。"""
        return (row, col) in spans

    def span_at(row: int, col: int) -> tuple[int, int]:
        """查询生成的锚点跨度。"""
        return spans[row, col]

    union_area = region_discovery._rectangle_union_area

    def check_rectangles(rectangles):
        """检查扫描线矩形数与实际合并跨度数一致。"""
        assert len(rectangles) == sum(span != (1, 1) for span in spans.values())
        return union_area(rectangles)

    monkeypatch.setattr(region_discovery, "_rectangle_union_area", check_rectangles)
    assert region_discovery._sparse_coverage(region, has_content, span_at) == region_discovery._dense_coverage(
        region, has_content, span_at
    )


def test_sparse_coverage_accepts_unordered_positions_and_integer_like_spans() -> None:
    """迟到的合并能覆盖先到的单格，重复坐标只计一次，超大跨度按区域裁剪。"""

    class HugeSpan:
        def __index__(self) -> int:
            """给出超过机器整数上限的合法行跨度。"""
            return 10**100

    points = [(0, 2), (0, 3), (0, 0), (0, 1), (0, 3)]
    semantic = region_discovery.IndexedSemanticContent(lambda row, col: True, lambda *bounds: iter(points))
    region = region_discovery.ConnectedRegion(frozenset(points), 0, 256, 0, 256)
    assert region_discovery._sparse_coverage(region, semantic, lambda row, col: (HugeSpan(), 3) if col == 0 else (1, 1)) == (
        772,
        0,
        252,
        252,
    )


def test_sparse_coverage_many_horizontal_merges(monkeypatch: pytest.MonkeyPatch) -> None:
    """每行一千个双列合并后跟普通格，验证四项指标一致且普通单格不进入矩形扫描。"""
    region = region_discovery.ConnectedRegion(frozenset(), 0, 11, 0, 5499)

    def has_content(row, col):
        """跳过每个双列合并的第二格。"""
        return col >= 2000 or col % 2 == 0

    def span_at(row, col):
        """为行首的锚点提供双列跨度。"""
        return (1, 2) if col < 2000 else (1, 1)

    expected = region_discovery._dense_coverage(region, has_content, span_at)
    assert expected == (66_000, 0, 0, 0)

    seen_rect_counts: list[int] = []
    original_union_area = region_discovery._rectangle_union_area

    def observed_union_area(rects: list[tuple[int, int, int, int]]) -> int:
        seen_rect_counts.append(len(rects))
        return original_union_area(rects)

    monkeypatch.setattr(region_discovery, "_rectangle_union_area", observed_union_area)
    assert region_discovery._sparse_coverage(region, has_content, span_at) == expected
    assert seen_rect_counts == [12_000]


def test_blank_merge_completing_short_table_edge_is_independent_of_distant_cells() -> None:
    """位于短合并覆盖范围内的空白输入合并格应被保留，不受远端无关格影响。"""
    outputs = []
    for distant in (False, True):
        sheet = Workbook().active
        sheet["A1"] = "Heading"
        sheet.merge_cells("A1:C1")
        sheet["A2"] = "Field"
        sheet.merge_cells("B2:C2")
        if distant:
            sheet["J20"] = "other"
        tables = SpreadsheetProjector()._find_data_tables(sheet)
        outputs.append((tables[0].num_rows, tables[0].num_cols, render_spreadsheet_table(tables[0])))
    assert outputs[0] == outputs[1]
    assert outputs[0][:2] == (2, 3)
    assert 'colspan="3"' in outputs[0][2]
    assert 'colspan="2"' in outputs[0][2]


def test_sparse_coverage_normalizes_unordered_and_duplicate_custom_index() -> None:
    """无序或含重复坐标的自定义索引按行主序去重后调用语义回调，与稠密路径一致。"""
    region = region_discovery.ConnectedRegion(frozenset(), 0, 256, 0, 256)
    seen: list[tuple[int, int]] = []

    def predicate(row: int, col: int) -> bool:
        seen.append((row, col))
        return (row, col) == (1, 1)

    semantic = region_discovery.IndexedSemanticContent(
        predicate,
        lambda *_: [(1, 1), (0, 0), (1, 1)],
        row_major=False,
    )
    result = region_discovery._sparse_coverage(region, semantic, lambda *_: (1, 1))
    assert seen == [(0, 0), (1, 1)]
    assert result == (1, 254, 254, 254)


def test_sparse_coverage_matches_dense_for_500_seeds() -> None:
    """随机区域混入重叠合并、隐藏语义格和裁边，逐项核对面积与空行列。"""
    for seed in range(500):
        rng = random.Random(seed)
        top, left = rng.randrange(5), rng.randrange(5)
        bottom, right = top + rng.randint(2, 18), left + rng.randint(2, 18)
        region = region_discovery.ConnectedRegion(frozenset(), top, bottom, left, right)
        spans = {(top, left): (3, 3), (top, left + 1): (1, 1), (top + 1, left): (3, 2)}
        for _ in range(rng.randrange(40)):
            pos = rng.randint(top, bottom), rng.randint(left, right)
            spans.setdefault(pos, (rng.randint(1, 6), rng.randint(1, 6)) if rng.random() < 0.3 else (1, 1))
        semantic = region_discovery.IndexedSemanticContent(lambda r, c: (r, c) in spans, lambda *_: sorted(spans))

        def span_at(row, col):
            """读取本轮生成的语义跨度。"""
            return spans[row, col]

        assert region_discovery._sparse_coverage(region, semantic, span_at) == region_discovery._dense_coverage(
            region, semantic, span_at
        ), seed


@pytest.mark.parametrize("size", [256, 257])
def test_separator_hook_receives_interior_blank_lines(size: int, monkeypatch: pytest.MonkeyPatch) -> None:
    """评分阈值两侧均将实际内部空行、空列交给替换后的连续空段回调。"""
    region = region_discovery.ConnectedRegion(frozenset(), 0, size - 1, 0, size - 1)
    seen = []

    def ignore_separators(flags):
        """记录回调收到的布尔序列并忽略所有分隔线。"""
        seen.append(list(flags))
        return 0

    monkeypatch.setattr(region_discovery, "count_max_consecutive_true", ignore_separators)
    summary = region_discovery.summarize_connected_regions([region], lambda r, c: (r, c) == (1, 2), lambda r, c: (2, 1))
    assert seen == [[i not in (1, 2) for i in range(1, size - 1)], [i != 2 for i in range(1, size - 1)]]
    assert summary["severe_separator_count"] == 0


def test_large_region_uses_replaced_content_mask(monkeypatch: pytest.MonkeyPatch) -> None:
    """超过默认稠密阈值后，替换的掩码仍决定实际覆盖面积和间隔。"""
    region = region_discovery.ConnectedRegion(frozenset(), 0, 256, 0, 255)

    def full_mask(region, *_):
        """将所有位置标记为有内容，用于区分掩码和原始语义回调。"""
        return [[True] * region.num_cols for _ in range(region.num_rows)]

    monkeypatch.setattr(region_discovery, "_build_region_content_mask", full_mask)
    summary = region_discovery._summarize_single_region(region, lambda *_: False, lambda *_: (1, 1))
    assert summary["content_area"] == 257 * 256
    assert summary["blank_ratio"] == summary["max_consecutive_interior_blank_lines"] == 0


@pytest.mark.parametrize("connected", [False, True])
def test_large_dispimg_candidate_only_charges_winning_grid(connected: bool, monkeypatch: pytest.MonkeyPatch) -> None:
    """强制走回调评分；超限包围盒落选时成功，胜出时才触发网格限额。"""
    sheet = Workbook().active
    if connected:
        for index in range(1, 1002):
            sheet.cell(1, index, "row")
            sheet.cell(index, 1, "col")
    else:
        for index in range(410):
            for offset in range(4):
                sheet.cell(1 + 2 * index, 1 + 3 * index + offset, "row")
    sheet["A1"] = 'DISPIMG("missing")'
    projector = SpreadsheetProjector()
    original = region_discovery._dense_coverage

    def bounded_dense_coverage(region, *args):
        """在可能发生大分配前验证稠密掩码的上限。"""
        assert region.num_rows * region.num_cols <= 65_536
        return original(region, *args)

    monkeypatch.setattr(region_discovery, "_dense_coverage", bounded_dense_coverage)
    if connected:
        with pytest.raises(ResourceLimitError, match="max_materialized_grid_slots"):
            projector._select_best_gap_candidate(sheet)
        assert projector._materialized_grid_slots == 0
    else:
        gap, _, tables = projector._select_best_gap_candidate(sheet)
        assert gap == 0
        assert len(tables) == 410
        assert projector._materialized_grid_slots == 410 * 4
