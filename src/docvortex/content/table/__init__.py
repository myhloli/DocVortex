"""表格解析与续表关系。"""

from __future__ import annotations

import json
from typing import Any

from ..._bridge import invoke
from .models import MAX_HEADER_ROWS, BlockDict, PageInfoDict, RenderedCellSegment, RowMetrics, RowSignature, TableMergeState


class _Rows(list):
    """保留 SDK 表格句柄，切片或外部传入的行可单独解析。"""

    def __init__(self, rows, table):
        """按表格原顺序暴露行序列。"""
        super().__init__(rows)
        self._table = table
        self._source = tuple(map(str, rows))


def _table(rows):
    """复用未改变的原始表格，避免已修改的行持有过期布局。"""
    if isinstance(rows, _Rows) and tuple(map(str, rows)) == rows._source:
        return rows._table
    return invoke("table_state", "<table>" + "".join(map(str, rows)) + "</table>", MAX_HEADER_ROWS)


def build_table_state_from_html(html: str, max_header_rows: int = MAX_HEADER_ROWS) -> TableMergeState | None:
    """使用 Rust 表格状态生成行信息与布局指标。"""
    table = invoke("table_state", html, max_header_rows)
    if table is None:
        return None
    values = json.loads(table.view())
    # 旧公开接口允许调用方直接访问并修改 Tag。只在请求该对象时创建 DOM。
    from bs4 import BeautifulSoup

    soup = BeautifulSoup(html, "html.parser")
    tbody = soup.find("tbody") or soup.find("table")
    rows = _Rows(soup.find_all("tr"), table)
    headers, metrics = values["front"]
    signatures = [RowSignature(n, tuple(w), tuple(h), tuple(text), tuple(display)) for n, w, h, text, display in headers]
    first = {i: RowMetrics(**v) for i, v in enumerate(metrics)}
    tail = {int(i): set(v) for i, v in values["tail"].items()}
    return TableMergeState(
        None,
        None,
        soup,
        tbody,
        rows,
        values["total_cols"],
        signatures,
        first,
        RowMetrics(**values["last_data_row_metrics"]),
        values["row_effective_cols"],
        tail,
    )


def build_row_rendered_cell_segments(
    rows, target_row_index: int, initial_occupied: dict[int, set[int]] | None = None
) -> list[RenderedCellSegment]:
    """按实际跨行关系恢复单元格区间。"""
    table = _table(rows)
    if table is None:
        return []
    return [RenderedCellSegment(**s) for s in json.loads(table.segments(target_row_index, initial_occupied))]


def calculate_row_rendered_segments(rows, target_row_index: int) -> int:
    """计算目标行的可见单元格段数。"""
    table = _table(rows)
    return table.count(target_row_index) if table is not None else 0


def expand_header_count_by_rowspan(rows, header_count: int) -> int:
    """把跨行表头涉及的行纳入计数。"""
    table = _table(rows)
    return table.expand(header_count) if table is not None else header_count


def detect_table_headers(state1: TableMergeState, state2: TableMergeState, max_header_rows: int = MAX_HEADER_ROWS):
    """比较两个表格的表头与行签名。"""
    return _table(state1.rows).headers(_table(state2.rows), max_header_rows)


def can_merge_by_structure(
    current_state: TableMergeState, previous_state: TableMergeState, current_bbox: Any = None, previous_bbox: Any = None
) -> bool:
    """使用行布局和可选坐标判断表格连续性。"""
    return _table(current_state.rows).mergeable(_table(previous_state.rows), current_bbox, previous_bbox)


def merge_table_content(previous_table: BlockDict, current_table: BlockDict) -> BlockDict | None:
    """返回独立的合并块或不能合并的空结果。"""
    return json.loads(invoke("merge_tables", json.dumps(previous_table), json.dumps(current_table)))


def merge_table(page_info_list: list[PageInfoDict]) -> None:
    """保留调用者的页面列表，应用原生续表标记。"""
    updated = json.loads(invoke("merge_tables", json.dumps(page_info_list), None))
    for page, new in zip(page_info_list, updated, strict=True):
        page.update(new)
