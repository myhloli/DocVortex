"""利用合并前的横线接缝，在已确认的线框表格内恢复无竖线的子列。"""

from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from itertools import accumulate, pairwise

from .candidate import GridCellSpec, build_candidate
from .contracts import NativeTableCandidate, NativeTableCell, NativeTableGlyph, NativeTableInput, NativeTableText
from .geometry import clamp, normalize_angle
from .vector import MAX_ATOMIC_CELLS, MAX_TRACKS_PER_AXIS, _drawing_bbox_to_table_local


def _row_seams(
    table: NativeTableInput, grid: NativeTableCandidate, height: float, tolerance: float
) -> dict[float, list[float]]:
    """将独立描边吸附到已确认的行底，同一条边重复绘制只计一次。"""
    bottoms = sorted({cell.bbox[3] for cell in grid.cells})
    angle = normalize_angle(table.angle)
    # 末行描边可能略超出检测框，只允许在已有行底附近取证。
    halo = clamp(0.25 * height, 1.0, 3.0)
    lines = defaultdict(set)
    for path in table.rectangles:
        if path.segment_count != 2 or not path.stroke_visible:
            continue
        box = _drawing_bbox_to_table_local(path.bbox, table.table_bbox, angle, halo)
        if box is None:
            continue
        left, top, right, bottom = box
        if right - left < height or bottom - top > tolerance:
            continue
        y = (top + bottom) / 2
        pos = bisect_left(bottoms, y)
        edge = min(bottoms[max(0, pos - 1) : pos + 1], key=lambda value: abs(value - y))
        if abs(edge - y) <= halo:
            lines[edge].add((left, right))

    seams = {}
    for edge, segments in lines.items():
        seams[edge] = [
            (end + start) / 2 for (_, end), (start, _) in pairwise(sorted(segments)) if abs(end - start) <= tolerance
        ]
    return seams


def _text_supports_seams(
    cells: list[NativeTableCell], cuts: tuple[float, ...], glyphs: dict[int, NativeTableGlyph], min_gap: float
) -> bool:
    """要求列界不切字、列间有净空，且至少两格同时填入多列，整组覆盖所有子列。"""
    used = set()
    multi_column_cells = 0
    for cell in cells:
        boxes = sorted((glyphs[i].bbox[0], glyphs[i].bbox[2]) for i in cell.source_char_indices)
        occupied = set()
        rightmost = cell.bbox[0]
        for left, right in boxes:
            slot = bisect_right(cuts, left)
            if slot != bisect_left(cuts, right):
                return False
            if occupied and slot not in occupied and left - rightmost < min_gap:
                return False
            occupied.add(slot)
            rightmost = max(rightmost, right)
        multi_column_cells += len(occupied) >= 2
        used.update(occupied)
    return multi_column_cells >= 2 and len(used) == len(cuts) + 1


def refine_column_seams(
    table: NativeTableInput, text: NativeTableText, grid: NativeTableCandidate
) -> NativeTableCandidate | None:
    """只拆底边在同一位置重复分段的格，其余格按原来的列范围保留跨度。"""
    if not table.rectangles or grid.rows < 2 or grid.text_capture < 1.0:
        return None
    height = text.median_glyph_height
    tolerance = clamp(0.08 * height, 0.5, 2.5)
    seams = _row_seams(table, grid, height, tolerance)
    groups = defaultdict(list)
    for cell in grid.cells:
        if cell.colspan != 1:
            continue
        left, _, right, bottom = cell.bbox
        cuts = tuple(x for x in seams.get(bottom, ()) if left + height < x < right - height)
        if cuts:
            groups[cell.col].append((cell, cuts))
    if not groups:
        return None

    glyphs = {g.source_index: g for g in text.glyphs}
    if len(glyphs) != len(text.glyphs):
        return None
    splits = {}
    widths = [1] * grid.cols
    for col, group in groups.items():
        cuts = group[0][1]
        if len(group) < 2 or any(
            len(other) != len(cuts) or any(abs(x - y) > tolerance for x, y in zip(cuts, other)) for _, other in group
        ):
            continue
        cells = [cell for cell, _ in group]
        if _text_supports_seams(cells, cuts, glyphs, text.median_glyph_width):
            widths[col] += len(cuts)
            splits.update(((cell.row, col), cuts) for cell in cells)
    cols = sum(widths)
    if not splits or cols >= MAX_TRACKS_PER_AXIS or grid.rows * cols > MAX_ATOMIC_CELLS:
        return None

    # 以原列号重映射跨度。分组标题和未分段的共享值仍覆盖整个原格。
    starts = list(accumulate(widths, initial=0))
    specs = []
    parents = []
    for index, cell in enumerate(grid.cells):
        left, top, right, bottom = cell.bbox
        cuts = splits.get((cell.row, cell.col), ())
        col = starts[cell.col]
        span = 1 if cuts else starts[cell.col + cell.colspan] - col
        for offset, (x0, x1) in enumerate(pairwise((left, *cuts, right))):
            specs.append(GridCellSpec(cell.row, col + offset, cell.rowspan, span, (x0, top, x1, bottom)))
            parents.append(index)

    refined = build_candidate(
        source=grid.source,
        rows=grid.rows,
        cols=cols,
        specs=tuple(specs),
        text=text,
        structure_support=grid.structure_support,
        row_stability=grid.row_stability,
        column_stability=grid.column_stability,
        issues=(*grid.issues, "evidence=repeated_column_seams"),
        use_grid_index=True,
    )
    if refined is None or refined.text_capture < 1.0:
        return None
    # 整表捕获率无法排除邻格间的字符迁移，逐字核对细分前的归属。
    old = {i: index for index, cell in enumerate(grid.cells) for i in cell.source_char_indices}
    new = {i: parent for parent, cell in zip(parents, refined.cells, strict=True) for i in cell.source_char_indices}
    return refined if old == new and len(new) == len(glyphs) else None
