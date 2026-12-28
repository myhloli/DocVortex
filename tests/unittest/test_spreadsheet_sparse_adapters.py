"""表格快照适配的语义分层、素材访问顺序和原生选区回归。"""

from types import MethodType
from unittest.mock import Mock

from openpyxl import Workbook
import pytest

from docvortex.analyzers.native.office.odf import table as odf_module
from docvortex.analyzers.native.office.odf.models import GridCell, TableGrid
from docvortex.analyzers.native.office.spreadsheet import projector as projector_module
from docvortex.analyzers.native.office.spreadsheet.projector import SpreadsheetProjector


def _projector() -> SpreadsheetProjector:
    """建立只含一个工作表的中立投影器，避免格式解析掩盖适配边界。"""
    projector = SpreadsheetProjector()
    projector.workbook = Workbook()
    return projector


def test_hyperlinked_whitespace_is_filtered_after_materialization(monkeypatch: pytest.MonkeyPatch) -> None:
    """空白链接在评分中无文本语义，但物化后有链接标记，不能套用原生预筛选下标。"""
    projector = _projector()
    sheet = projector.workbook.active
    sheet["A1"] = " "
    sheet["A1"].hyperlink = "https://example.test/whitespace"
    sheet["F10"] = "visible"
    original = projector_module.select_sparse_regions
    selections = []

    def observe(*args: object, include_kept: bool, image_cells=None) -> tuple:
        """记录原生评分筛选结果，确认格式适配最终仍按物化语义决定保留集合。"""
        assert include_kept is False and image_cells is None
        selected = original(*args, include_kept=include_kept)
        selections.append(selected)
        return selected

    monkeypatch.setattr(projector_module, "select_sparse_regions", observe)
    _, _, tables = projector._select_best_gap_candidate(sheet)

    assert len(selections) == 1
    assert selections[0][3] == []
    assert [table.anchor for table in tables] == [(0, 0), (5, 9)]
    assert tables[0].data[0].text == '<a href="https://example.test/whitespace"> </a>'


def test_hidden_merged_media_does_not_replace_materialized_semantics(monkeypatch: pytest.MonkeyPatch) -> None:
    """合并隐藏格媒体参与评分但不进入物化表，最终空语义表仍按旧规则过滤。"""
    projector = _projector()
    sheet = projector.workbook.active
    sheet["A1"] = " "
    sheet.merge_cells("A1:B1")
    sheet["F10"] = "visible"
    projector.table_image_map[(0, 1)] = ['<img src="hidden.png"/>']
    original = projector_module.select_sparse_regions
    snapshots = []
    selections = []

    def observe(*args: object, include_kept: bool, image_cells=None) -> tuple:
        """记录连接矩形、评分语义和跨度，核对三类证据没有提前合并。"""
        snapshots.append(args)
        assert include_kept is False and image_cells is None
        selected = original(*args, include_kept=include_kept)
        selections.append(selected)
        return selected

    monkeypatch.setattr(projector_module, "select_sparse_regions", observe)
    _, _, tables = projector._select_best_gap_candidate(sheet)

    assert snapshots[0][2] == [(0, 0, 0, 1)]
    assert set(snapshots[0][3]) == {(0, 1), (9, 5)}
    assert snapshots[0][4] == [(0, 0, 1, 2)]
    assert selections[0][3] == []
    assert [table.anchor for table in tables] == [(5, 9)]


def test_dispimg_keeps_candidate_and_materialization_access_order(monkeypatch: pytest.MonkeyPatch) -> None:
    """有失败副作用的图片函数保持三档评分和最终物化的原始访问顺序。"""
    projector = _projector()
    sheet = projector.workbook.active
    first, second = 'DISPIMG("first")', 'DISPIMG("second")'
    sheet["A1"] = first
    sheet["F10"] = second
    calls = []

    def missing_image(_projector: SpreadsheetProjector, text: str) -> str:
        """模拟每次都可能产生诊断的图片缺失路径。"""
        calls.append(text)
        return ""

    projector._resolve_cell_image = MethodType(missing_image, projector)
    select = Mock(wraps=projector_module.select_sparse_regions)
    monkeypatch.setattr(projector_module, "select_sparse_regions", select)
    _, _, tables = projector._select_best_gap_candidate(sheet)

    select.assert_called_once()
    assert calls == [first, second] * 4
    assert len(tables) == 2


def test_dispimg_failure_stops_selection_at_the_first_error() -> None:
    """读取嵌入图片失败时原异常直接传出，不再访问后续图片或物化网格。"""
    projector = _projector()
    sheet = projector.workbook.active
    sheet["A1"] = 'DISPIMG("first")'
    sheet["B1"] = 'DISPIMG("second")'
    error = OSError("image read failed")
    read = Mock(side_effect=error)
    projector._resolve_cell_image = read
    with pytest.raises(OSError) as caught:
        projector._select_best_gap_candidate(sheet)
    assert caught.value is error
    read.assert_called_once_with('DISPIMG("first")')
    assert projector._materialized_grid_slots == 0


def test_odf_snapshot_separates_covered_points_and_semantic_anchors(monkeypatch: pytest.MonkeyPatch) -> None:
    """ODS 覆盖占位参与连接但不变成语义起点，越界覆盖点也不会进入快照。"""
    grid = TableGrid(
        rows=[[GridCell(html="head", row_span=2, col_span=2), None, None], [None, None, None]],
        covered={(0, 1), (1, 0), (1, 1), (99, 99)},
    )
    select = Mock(wraps=odf_module.select_sparse_regions)
    monkeypatch.setattr(odf_module, "select_sparse_regions", select)

    regions = odf_module.split_table_regions(grid)

    starts, points, rectangles, semantic, spans, max_row, max_col = select.call_args.args
    assert starts == semantic == [(0, 0)]
    assert set(points) == {(0, 0), (0, 1), (1, 0), (1, 1)}
    assert rectangles == []
    assert spans == [(0, 0, 2, 2)]
    assert (max_row, max_col) == (1, 2)
    assert len(regions) == 1
    assert regions[0].width == 2
    assert regions[0].covered == {(0, 1), (1, 0), (1, 1)}


def test_odf_span_does_not_invent_missing_connected_placeholders(monkeypatch: pytest.MonkeyPatch) -> None:
    """直接构造的网格里跨度不隐式扩展连接点，只有显式 covered 才提供占位连接。"""
    grid = TableGrid(rows=[[GridCell(html="", col_span=3), None, None, GridCell(html="text")]])
    select = Mock(wraps=odf_module.select_sparse_regions)
    monkeypatch.setattr(odf_module, "select_sparse_regions", select)

    regions = odf_module.split_table_regions(grid)

    assert select.call_args.args[0] == [(0, 3)]
    assert set(select.call_args.args[1]) == {(0, 0), (0, 3)}
    assert select.call_args.args[2] == []
    assert select.call_args.args[4] == [(0, 0, 1, 3)]
    assert len(regions) == 1
    assert regions[0].rows[0][0].html == "text"
