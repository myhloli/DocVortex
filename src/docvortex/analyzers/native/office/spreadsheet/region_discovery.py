"""电子表格数据区域发现的格式中立洪水填充与 gap 候选评分算法。"""

from __future__ import annotations

import collections
import operator
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass
from itertools import chain
from typing import TypeAlias


ContentPredicate: TypeAlias = Callable[[int, int], bool]
SpanLookup: TypeAlias = Callable[[int, int], tuple[int, int]]
RegionFactory: TypeAlias = Callable[[int], list["ConnectedRegion"]]

AUTO_GAP_TOLERANCE_CANDIDATES: tuple[int, ...] = (0, 1, 2)
AUTO_GAP_TOLERANCE_PREFERENCE: dict[int, int] = {1: 0, 0: 1, 2: 2}
AUTO_GAP_TOLERANCE_PREFERENCE_MARGIN = 0.15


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


def discover_connected_regions(
    has_content: ContentPredicate,
    start_positions: Sequence[tuple[int, int]],
    max_row: int,
    max_col: int,
    gap_tolerance: int,
) -> list[ConnectedRegion]:
    """按阅读顺序对未访问内容格洪水填充，返回各起点的连通区域。"""
    visited: set[tuple[int, int]] = set()
    regions: list[ConnectedRegion] = []
    for start_row, start_col in start_positions:
        if (start_row, start_col) in visited:
            continue
        region = _flood_fill_region(has_content, start_row, start_col, max_row, max_col, gap_tolerance)
        visited.update(region.cells)
        regions.append(region)
    return regions


def _flood_fill_region(
    has_content: ContentPredicate,
    start_row: int,
    start_col: int,
    max_row: int,
    max_col: int,
    gap_tolerance: int,
) -> ConnectedRegion:
    """使用洪水填充（BFS）策略确定一个表格区域的连通格与包围盒。

    四方向邻居在容忍距离内可跨越空白格连接内容，遇到已属于当前区域的
    坐标立即停止该方向扩展，保证同一方向只桥接最近的内容格。
    """
    queue: collections.deque[tuple[int, int]] = collections.deque([(start_row, start_col)])
    table_cells: set[tuple[int, int]] = {(start_row, start_col)}

    min_r, max_r = start_row, start_row
    min_c, max_c = start_col, start_col

    def in_bounds_content(r: int, c: int) -> bool:
        """先做包围盒级越界拦截，再委托调用方的语义内容判定。"""
        if r < 0 or c < 0 or r > max_row or c > max_col:
            return False
        return has_content(r, c)

    while queue:
        curr_r, curr_c = queue.popleft()

        min_r = min(min_r, curr_r)
        max_r = max(max_r, curr_r)
        min_c = min(min_c, curr_c)
        max_c = max(max_c, curr_c)

        directions = [
            (0, 1),  # 右
            (0, -1),  # 左
            (1, 0),  # 下
            (-1, 0),  # 上
        ]

        for dr, dc in directions:
            # 在容忍距离范围内逐步检查邻居（优先检查最近的）。
            for step in range(1, gap_tolerance + 2):
                nr, nc = curr_r + (dr * step), curr_c + (dc * step)

                if (nr, nc) in table_cells:
                    break  # 已属于当前表格，不跨越继续查找。

                if in_bounds_content(nr, nc):
                    table_cells.add((nr, nc))
                    queue.append((nr, nc))
                    # 在该方向找到连接点，停止扩展间隔。
                    break

    return ConnectedRegion(
        cells=frozenset(table_cells),
        row_start=min_r,
        row_end=max_r,
        col_start=min_c,
        col_end=max_c,
    )


def count_max_consecutive_true(flags: Sequence[bool]) -> int:
    """返回布尔序列中最长连续真值长度。"""
    max_count = 0
    current = 0
    for flag in flags:
        if flag:
            current += 1
            max_count = max(max_count, current)
        else:
            current = 0
    return max_count


def _build_region_content_mask(
    region: ConnectedRegion,
    has_semantic_content: ContentPredicate,
    span_at: SpanLookup,
) -> list[list[bool]]:
    """构造包含合并跨度的区域语义内容掩码。"""
    mask = [[False for _ in range(region.num_cols)] for _ in range(region.num_rows)]
    for row in range(region.row_start, region.row_end + 1):
        for col in range(region.col_start, region.col_end + 1):
            if not has_semantic_content(row, col):
                continue
            row_span, col_span = span_at(row, col)
            for row_idx in range(row, min(row + row_span, region.row_end + 1)):
                for col_idx in range(col, min(col + col_span, region.col_end + 1)):
                    mask[row_idx - region.row_start][col_idx - region.col_start] = True
    return mask


def _is_real_singleton_region(region: ConnectedRegion, span_at: SpanLookup) -> bool:
    """判断候选是否是单格且不可进一步拆分的真实表格。"""
    if region.num_rows != 1 or region.num_cols != 1:
        return False
    row_span, col_span = span_at(region.row_start, region.col_start)
    return row_span == 1 and col_span == 1


_MAX_DENSE_SUMMARY_AREA = 65_536


@dataclass(frozen=True, slots=True)
class IndexedSemanticContent:
    """把逐格语义判定与其可枚举的位置索引绑定，包含包围盒内其它连通分量和素材。"""

    predicate: ContentPredicate
    positions_in: Callable[[int, int, int, int], Iterable[tuple[int, int]]]
    row_major: bool = False  # 仅对保证坐标严格递增且唯一的索引跳过顺序检查。

    def __call__(self, row: int, col: int) -> bool:
        """沿用原回调逐次判断 DISPIMG 等带解析副作用的内容。"""
        return self.predicate(row, col)


def merge_intervals(intervals: Iterable[tuple[int, int]]) -> list[tuple[int, int]]:
    """合并一维闭区间的重合或相邻部分，返回有序并集。"""
    merged: list[tuple[int, int]] = []
    for start, end in sorted(intervals):
        if merged and start <= merged[-1][1] + 1:
            merged[-1] = merged[-1][0], max(merged[-1][1], end)
        else:
            merged.append((start, end))
    return merged


def _interior_gaps(intervals: Iterable[tuple[int, int]], first: int, last: int) -> tuple[int, int]:
    """统计首尾边界之间未覆盖的坐标总数与最长连续空段。"""
    merged = merge_intervals(intervals)
    if count_max_consecutive_true is not _DEFAULT_NATIVE_REGION_FUNCTIONS["count_max_consecutive_true"]:
        blanks = [True] * max(last - first - 1, 0)
        for start, end in merged:
            lo, hi = max(start, first + 1), min(end + 1, last)
            if lo < hi:
                blanks[lo - first - 1 : hi - first - 1] = [False] * (hi - lo)
        return sum(blanks), count_max_consecutive_true(blanks)

    cursor = first + 1
    total = longest = 0
    for start, end in merged:
        gap = max(0, start - cursor)
        total += gap
        longest = max(longest, gap)
        cursor = max(cursor, end + 1)
    tail = max(0, last - cursor)
    return total + tail, max(longest, tail)


def _rectangle_union_area(rectangles: list[tuple[int, int, int, int]]) -> int:
    """沿行扫描半开矩形；压缩列端点的覆盖树按对数复杂度维护当前行带的并集宽度。"""
    if not rectangles:
        return 0
    columns = sorted({edge for _, _, left, right in rectangles for edge in (left, right)})
    index = {edge: i for i, edge in enumerate(columns)}
    counts = [0] * (4 * len(columns))
    widths = [0] * len(counts)

    def update(node: int, lo: int, hi: int, left: int, right: int, delta: int) -> None:
        """更新相交子段；祖先直接覆盖时取全宽，否则合计子段宽度。"""
        if left <= lo and hi <= right:
            counts[node] += delta
        else:
            middle = (lo + hi) // 2
            if left < middle:
                update(node * 2, lo, middle, left, right, delta)
            if right > middle:
                update(node * 2 + 1, middle, hi, left, right, delta)
        if counts[node]:
            widths[node] = columns[hi] - columns[lo]
        elif hi - lo == 1:
            widths[node] = 0
        else:
            widths[node] = widths[node * 2] + widths[node * 2 + 1]

    events = sorted(
        (row, index[left], index[right], delta)
        for top, bottom, left, right in rectangles
        for row, delta in ((top, 1), (bottom, -1))
    )
    area = 0
    previous = events[0][0]
    for row, left, right, delta in events:
        area += (row - previous) * widths[1]
        update(1, 0, len(columns) - 1, left, right, delta)
        previous = row
    return area


def _sparse_coverage(
    region: ConnectedRegion, has_semantic_content: ContentPredicate, span_at: SpanLookup
) -> tuple[int, int, int, int]:
    """只存储有效语义跨度；单一区域的包围盒也可能包含不属于 region.cells 的锚点。"""
    if isinstance(has_semantic_content, IndexedSemanticContent):
        positions = has_semantic_content.positions_in(region.row_start, region.row_end, region.col_start, region.col_end)
        if not has_semantic_content.row_major:
            # 自定义索引可能无序或含重复坐标；先按行主序去重，使回调顺序与稠密路径一致。
            positions = sorted(set(positions))
    else:
        # 自定义回调可能在任意空位产生语义，逐格查询但不分配二维掩码。
        positions = (
            (row, col)
            for row in range(region.row_start, region.row_end + 1)
            for col in range(region.col_start, region.col_end + 1)
        )
    rectangles = []
    multi_row_active = []
    active_intervals = []
    interval_index = 0
    same_row_covered_until = -1
    covered_rows: set[int] = set()
    covered_cols: set[int] = set()
    uncovered_units = 0
    previous_row = None
    for row, col in positions:
        if not has_semantic_content(row, col):
            continue
        height, width = span_at(row, col)
        height, width = operator.index(height), operator.index(width)
        if row != previous_row:
            # 之前行的纵向跨度只在换行时合并，当行新跨度只需记录最右端。
            multi_row_active = [rect for rect in multi_row_active if rect[1] > row]
            active_intervals = merge_intervals((left, right - 1) for _, _, left, right in multi_row_active)
            interval_index = 0
            same_row_covered_until = -1
            previous_row = row
        if height == width == 1:
            covered_rows.add(row)
            covered_cols.add(col)
            while interval_index < len(active_intervals) and active_intervals[interval_index][1] < col:
                interval_index += 1
            if col >= same_row_covered_until and (
                interval_index == len(active_intervals) or col < active_intervals[interval_index][0]
            ):
                uncovered_units += 1
            continue
        bottom = min(region.row_end + 1, row + height)
        right = min(region.col_end + 1, col + width)
        if bottom > row and right > col:
            rect = (row, bottom, col, right)
            rectangles.append(rect)
            same_row_covered_until = max(same_row_covered_until, right)
            if bottom > row + 1:
                multi_row_active.append(rect)

    row_intervals = chain(((r, r) for r in covered_rows), ((top, bottom - 1) for top, bottom, _, _ in rectangles))
    col_intervals = chain(((c, c) for c in covered_cols), ((left, right - 1) for _, _, left, right in rectangles))
    rows, row_gap = _interior_gaps(row_intervals, region.row_start, region.row_end)
    cols, col_gap = _interior_gaps(col_intervals, region.col_start, region.col_end)
    return _rectangle_union_area(rectangles) + uncovered_units, rows, cols, max(row_gap, col_gap)


def _dense_coverage(
    region: ConnectedRegion, has_semantic_content: ContentPredicate, span_at: SpanLookup
) -> tuple[int, int, int, int]:
    """小候选沿用原始掩码和逐行回调顺序，返回与稀疏统计一致的覆盖指标。"""
    content_mask = _build_region_content_mask(region, has_semantic_content, span_at)
    content_area = sum(sum(1 for flag in row if flag) for row in content_mask)

    interior_blank_rows = [not any(content_mask[row_idx]) for row_idx in range(1, max(region.num_rows - 1, 1))]
    interior_blank_cols = [
        not any(content_mask[row_idx][col_idx] for row_idx in range(region.num_rows))
        for col_idx in range(1, max(region.num_cols - 1, 1))
    ]
    if region.num_rows <= 2:
        interior_blank_rows = []
    if region.num_cols <= 2:
        interior_blank_cols = []

    interior_blank_row_count = sum(interior_blank_rows)
    interior_blank_col_count = sum(interior_blank_cols)
    max_consecutive_interior_blank_lines = max(
        count_max_consecutive_true(interior_blank_rows),
        count_max_consecutive_true(interior_blank_cols),
    )

    return content_area, interior_blank_row_count, interior_blank_col_count, max_consecutive_interior_blank_lines


def _summarize_single_region(
    region: ConnectedRegion,
    has_semantic_content: ContentPredicate,
    span_at: SpanLookup,
) -> dict[str, float | int | bool]:
    """按区域面积选择覆盖计算方式，保持候选评分字段与精度一致。"""
    table_area = region.num_rows * region.num_cols
    use_dense = (
        table_area <= _MAX_DENSE_SUMMARY_AREA
        or _build_region_content_mask is not _DEFAULT_NATIVE_REGION_FUNCTIONS["_build_region_content_mask"]
    )
    coverage = _dense_coverage if use_dense else _sparse_coverage
    content_area, interior_blank_row_count, interior_blank_col_count, max_consecutive_interior_blank_lines = coverage(
        region, has_semantic_content, span_at
    )
    blank_ratio = 1.0 - (content_area / max(table_area, 1))
    return {
        "table_area": table_area,
        "content_area": content_area,
        "blank_ratio": blank_ratio,
        "interior_blank_row_count": interior_blank_row_count,
        "interior_blank_col_count": interior_blank_col_count,
        "max_consecutive_interior_blank_lines": max_consecutive_interior_blank_lines,
        "real_singleton": _is_real_singleton_region(region, span_at),
    }


def summarize_connected_regions(
    regions: Sequence[ConnectedRegion],
    has_semantic_content: ContentPredicate,
    span_at: SpanLookup,
) -> dict[str, float | int]:
    """汇总一组 gap 候选区域的惩罚指标。"""
    table_count = len(regions)
    real_singleton_count = 0
    severe_separator_count = 0
    sparse_large_table_count = 0
    total_area = 0
    weighted_blank_numerator = 0.0
    total_interior_blank_lines = 0
    total_possible_interior_lines = 0
    row_intervals = []
    row_total = 0

    for region in regions:
        region_summary = _summarize_single_region(region, has_semantic_content, span_at)
        table_area = int(region_summary["table_area"])
        blank_ratio = float(region_summary["blank_ratio"])
        interior_blank_row_count = int(region_summary["interior_blank_row_count"])
        interior_blank_col_count = int(region_summary["interior_blank_col_count"])
        max_consecutive_interior_blank_lines = int(region_summary["max_consecutive_interior_blank_lines"])

        total_area += table_area
        weighted_blank_numerator += table_area * blank_ratio
        total_interior_blank_lines += interior_blank_row_count + interior_blank_col_count
        total_possible_interior_lines += max(region.num_rows - 2, 0) + max(region.num_cols - 2, 0)
        row_intervals.append((region.row_start, region.row_end))
        row_total += region.num_rows

        if bool(region_summary["real_singleton"]):
            real_singleton_count += 1
        if table_area >= 6 and blank_ratio > 0.35:
            sparse_large_table_count += 1
        if max_consecutive_interior_blank_lines >= 2:
            severe_separator_count += 1

    occupied_rows = sum(end - start + 1 for start, end in merge_intervals(row_intervals))
    row_overlap_excess_ratio = (row_total - occupied_rows) / max(occupied_rows, 1)

    return {
        "real_singleton_ratio": real_singleton_count / max(table_count, 1),
        "weighted_blank_ratio": weighted_blank_numerator / max(total_area, 1),
        "interior_blank_line_ratio": total_interior_blank_lines / max(total_possible_interior_lines, 1),
        "sparse_large_table_ratio": sparse_large_table_count / max(table_count, 1),
        "severe_separator_count": severe_separator_count,
        "row_overlap_excess_ratio": row_overlap_excess_ratio,
    }


def gap_candidate_penalty(summary: dict[str, float | int]) -> float:
    """按固定权重把一组区域形态指标折算为 gap 候选惩罚分。"""
    return (
        6.0 * int(summary["severe_separator_count"])
        + 2.5 * float(summary["interior_blank_line_ratio"])
        + 1.5 * float(summary["sparse_large_table_ratio"])
        + 1.0 * float(summary["real_singleton_ratio"])
        + 0.5 * float(summary["weighted_blank_ratio"])
        + 1.0 * float(summary["row_overlap_excess_ratio"])
    )


def select_best_gap_candidate(
    discover_with_tolerance: RegionFactory,
    has_semantic_content: ContentPredicate,
    span_at: SpanLookup,
) -> tuple[int, float, list[ConnectedRegion]]:
    """按固定候选与偏好顺序选择最稳定的 gap tolerance。"""
    candidates = []
    for gap_tolerance in AUTO_GAP_TOLERANCE_CANDIDATES:
        regions = discover_with_tolerance(gap_tolerance)
        summary = summarize_connected_regions(regions, has_semantic_content, span_at)
        candidates.append(
            {
                "gap_tolerance": gap_tolerance,
                "penalty": gap_candidate_penalty(summary),
                "regions": regions,
                **summary,
            }
        )

    min_penalty = min(float(candidate["penalty"]) for candidate in candidates)
    near_best_candidates = [
        candidate
        for candidate in candidates
        if float(candidate["penalty"]) <= (min_penalty + AUTO_GAP_TOLERANCE_PREFERENCE_MARGIN)
    ]

    best_candidate = min(
        near_best_candidates,
        key=lambda candidate: (
            int(candidate["severe_separator_count"]),
            AUTO_GAP_TOLERANCE_PREFERENCE[int(candidate["gap_tolerance"])],
            float(candidate["interior_blank_line_ratio"]),
            float(candidate["penalty"]),
        ),
    )
    return (
        int(best_candidate["gap_tolerance"]),
        float(best_candidate["penalty"]),
        best_candidate["regions"],
    )


def region_semantic_positions(region: ConnectedRegion, has_semantic_content: ContentPredicate) -> set[tuple[int, int]]:
    """返回区域包围盒内具有语义内容的坐标。"""
    return {
        (row, col)
        for row in range(region.row_start, region.row_end + 1)
        for col in range(region.col_start, region.col_end + 1)
        if has_semantic_content(row, col)
    }


def keep_maximal_by_semantic_sets(semantic_sets: Sequence[set[tuple[int, int]]]) -> list[int]:
    """返回语义坐标集不被其它候选严格包含的下标。"""
    from ....._compute_backend import get_native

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
    from ....._compute_backend import get_native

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
) -> tuple[int, float, list[ConnectedRegion], list[int]]:
    """连续选择三档候选，子集索引仅适用于与评分共享同一语义点集的调用方。"""
    from ....._compute_backend import get_native

    gap, penalty, regions, kept, _ = get_native().spreadsheet_select_regions(
        starts, content_points, content_rectangles, semantic_positions, spans, max_row, max_col, include_kept=include_kept
    )
    return gap, penalty, _native_regions(regions), kept


def native_region_contract_unchanged() -> bool:
    """只在既有候选配置和计算钩子保持默认时绕过 Python 回调编排。"""
    return (
        type(AUTO_GAP_TOLERANCE_CANDIDATES) is tuple
        and all(type(value) is int for value in AUTO_GAP_TOLERANCE_CANDIDATES)
        and AUTO_GAP_TOLERANCE_CANDIDATES == (0, 1, 2)
        and type(AUTO_GAP_TOLERANCE_PREFERENCE) is dict
        and all(type(key) is int and type(value) is int for key, value in AUTO_GAP_TOLERANCE_PREFERENCE.items())
        and AUTO_GAP_TOLERANCE_PREFERENCE == {1: 0, 0: 1, 2: 2}
        and type(AUTO_GAP_TOLERANCE_PREFERENCE_MARGIN) is float
        and AUTO_GAP_TOLERANCE_PREFERENCE_MARGIN == 0.15
        and all(globals()[name] is original for name, original in _DEFAULT_NATIVE_REGION_FUNCTIONS.items())
    )


_DEFAULT_NATIVE_REGION_FUNCTIONS = {
    name: globals()[name]
    for name in (
        "ConnectedRegion",
        "discover_connected_regions",
        "_flood_fill_region",
        "count_max_consecutive_true",
        "_build_region_content_mask",
        "_is_real_singleton_region",
        "_summarize_single_region",
        "summarize_connected_regions",
        "gap_candidate_penalty",
        "select_best_gap_candidate",
        "region_semantic_positions",
    )
}


__all__ = [
    "AUTO_GAP_TOLERANCE_CANDIDATES",
    "AUTO_GAP_TOLERANCE_PREFERENCE",
    "AUTO_GAP_TOLERANCE_PREFERENCE_MARGIN",
    "ConnectedRegion",
    "count_max_consecutive_true",
    "discover_connected_regions",
    "discover_sparse_regions",
    "gap_candidate_penalty",
    "keep_maximal_by_semantic_sets",
    "native_region_contract_unchanged",
    "region_semantic_positions",
    "select_best_gap_candidate",
    "select_sparse_regions",
    "summarize_connected_regions",
]
