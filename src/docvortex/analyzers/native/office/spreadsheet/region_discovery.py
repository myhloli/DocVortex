"""电子表格的稀疏选区输入和原生结果适配。"""

from __future__ import annotations

from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass

from ....._compute_backend import get_native


@dataclass(frozen=True, slots=True)
class ConnectedRegion:
    """保存一次洪水填充得到的连通内容格集合及其包围盒。"""

    cells: frozenset[tuple[int, int]]
    row_start: int
    row_end: int
    col_start: int
    col_end: int

    @property
    def num_rows(self) -> int:
        """返回区域包围盒的行数。"""
        return self.row_end - self.row_start + 1

    @property
    def num_cols(self) -> int:
        """返回区域包围盒的列数。"""
        return self.col_end - self.col_start + 1


def merge_intervals(intervals: Iterable[tuple[int, int]]) -> list[tuple[int, int]]:
    """合并一维闭区间的重合或相邻部分，返回有序并集。"""
    merged: list[tuple[int, int]] = []
    for start, end in sorted(intervals):
        if merged and start <= merged[-1][1] + 1:
            merged[-1] = merged[-1][0], max(merged[-1][1], end)
        else:
            merged.append((start, end))
    return merged


def keep_maximal_by_semantic_sets(semantic_sets: Sequence[set[tuple[int, int]]]) -> list[int]:
    """返回语义坐标集不被其它候选严格包含的下标。"""
    return get_native().spreadsheet_keep_maximal_semantic_sets([list(points) for points in semantic_sets])


def _native_regions(records: list) -> list[ConnectedRegion]:
    """在 Python 返回边界恢复原有不可变区域类型及成员集合。"""
    return [ConnectedRegion(frozenset(cells), *bounds) for cells, bounds in records]


def discover_sparse_regions(
    starts: Sequence[tuple[int, int]],
    content_points: Sequence[tuple[int, int]],
    content_rectangles: Sequence[tuple[int, int, int, int]],
    max_row: int,
    max_col: int,
    gap_tolerance: int,
) -> list[ConnectedRegion]:
    """把稳定连接快照一次交给 Rust，避免在每个邻居位置跨语言调用。"""
    return _native_regions(
        get_native().spreadsheet_discover_regions(starts, content_points, content_rectangles, max_row, max_col, gap_tolerance)
    )


def select_sparse_regions(
    starts: Sequence[tuple[int, int]],
    content_points: Sequence[tuple[int, int]],
    content_rectangles: Sequence[tuple[int, int, int, int]],
    semantic_positions: Sequence[tuple[int, int]],
    spans: Sequence[tuple[int, int, int, int]],
    max_row: int,
    max_col: int,
    *,
    include_kept: bool = True,
    image_cells: tuple[set[tuple[int, int]], Callable[[int, int], bool]] | None = None,
) -> tuple[int, float, list[ConnectedRegion], list[int]]:
    """连续选择三档候选，子集索引仅适用于与评分共享同一语义点集的调用方。"""
    gap, penalty, regions, kept, _ = get_native().spreadsheet_select_regions(
        starts,
        content_points,
        content_rectangles,
        semantic_positions,
        spans,
        max_row,
        max_col,
        include_kept=include_kept,
        image_cells=image_cells,
    )
    return gap, penalty, _native_regions(regions), kept
