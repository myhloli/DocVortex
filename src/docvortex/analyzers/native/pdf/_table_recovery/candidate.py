"""Native PDF 表格候选的网格校验、字符落格和 HTML 序列化。"""

from __future__ import annotations

import html
from collections.abc import Callable
from dataclasses import dataclass

from .....schema import BBox
from .contracts import NativeTableCandidate, NativeTableCandidateSource, NativeTableCell, NativeTableGlyph, NativeTableText
from .text import build_cell_text, build_cell_text_parts, cell_writing_angle

MIN_TEXT_CAPTURE = 0.98


@dataclass(frozen=True, slots=True)
class GridCellSpec:
    """保存尚未回填文本的逻辑网格单元格。"""

    row: int
    col: int
    rowspan: int
    colspan: int
    bbox: BBox


@dataclass(frozen=True, slots=True)
class _GridSpecIndex:
    """保存规则网格的原子轨道和原子格到逻辑单元格映射。"""

    x_tracks: tuple[float, ...]
    y_tracks: tuple[float, ...]
    owners: tuple[tuple[int, ...], ...]


def _validate_grid_specs(
    rows: int,
    cols: int,
    specs: tuple[GridCellSpec, ...],
    *,
    allow_single_row: bool = False,
    allow_single_column: bool = False,
) -> bool:
    """校验逻辑单元格完整覆盖矩形网格且没有重叠。"""

    minimum_rows = 1 if allow_single_row else 2
    minimum_cols = 1 if allow_single_column else 2
    if rows < minimum_rows or cols < minimum_cols or (rows == 1 and cols == 1) or not specs:
        return False
    occupied = [[False for _ in range(cols)] for _ in range(rows)]
    for spec in specs:
        if (
            spec.row < 0
            or spec.col < 0
            or spec.rowspan < 1
            or spec.colspan < 1
            or spec.row + spec.rowspan > rows
            or spec.col + spec.colspan > cols
            or spec.bbox[2] <= spec.bbox[0]
            or spec.bbox[3] <= spec.bbox[1]
        ):
            return False
        for row_index in range(spec.row, spec.row + spec.rowspan):
            for col_index in range(spec.col, spec.col + spec.colspan):
                if occupied[row_index][col_index]:
                    return False
                occupied[row_index][col_index] = True
    return all(all(row) for row in occupied)


def _choose_cell_for_glyph(glyph: NativeTableGlyph, specs: tuple[GridCellSpec, ...]) -> tuple[int | None, bool]:
    """由原生落格内核选择唯一单元格，并保留边界歧义标记。"""
    from ....._compute_backend import get_native

    return get_native().assign_cells([glyph.bbox], [spec.bbox for spec in specs], None)[0]


def _build_grid_spec_index(
    rows: int,
    cols: int,
    specs: tuple[GridCellSpec, ...],
) -> _GridSpecIndex | None:
    """从完整矩形网格规格恢复原子轨道，供大表快速落格。"""

    x_values: list[list[float]] = [[] for _ in range(cols + 1)]
    y_values: list[list[float]] = [[] for _ in range(rows + 1)]
    owners = [[-1 for _ in range(cols)] for _ in range(rows)]
    for index, spec in enumerate(specs):
        x_values[spec.col].append(spec.bbox[0])
        x_values[spec.col + spec.colspan].append(spec.bbox[2])
        y_values[spec.row].append(spec.bbox[1])
        y_values[spec.row + spec.rowspan].append(spec.bbox[3])
        for row in range(spec.row, spec.row + spec.rowspan):
            for col in range(spec.col, spec.col + spec.colspan):
                owners[row][col] = index
    if any(not values for values in (*x_values, *y_values)) or any(owner < 0 for row in owners for owner in row):
        return None
    x_tracks = tuple(sum(values) / len(values) for values in x_values)
    y_tracks = tuple(sum(values) / len(values) for values in y_values)
    if any(current <= previous for previous, current in zip(x_tracks, x_tracks[1:])) or any(
        current <= previous for previous, current in zip(y_tracks, y_tracks[1:])
    ):
        return None
    return _GridSpecIndex(
        x_tracks=x_tracks,
        y_tracks=y_tracks,
        owners=tuple(tuple(row) for row in owners),
    )


def _choose_cell_for_glyph_indexed(
    glyph: NativeTableGlyph, specs: tuple[GridCellSpec, ...], index: _GridSpecIndex
) -> tuple[int | None, bool]:
    """把已有原子轨道交给原生内核，保持索引与完整落格相同的语义。"""
    from ....._compute_backend import get_native

    return get_native().assign_cells(
        [glyph.bbox], [spec.bbox for spec in specs], (index.x_tracks, index.y_tracks, index.owners)
    )[0]


def _order_consistency(
    text: NativeTableText,
    assignments: dict[int, int],
    specs: tuple[GridCellSpec, ...],
    *,
    align_rowspans: bool = False,
) -> float:
    """衡量视觉行从左到右的顺序；已证实的跨行表头按共同覆盖的逻辑行比较。"""

    comparable = 0
    ordered_pairs = 0
    glyph_by_id = {glyph.glyph_id: glyph for glyph in text.glyphs}
    for row in text.rows:
        glyphs = sorted(
            (glyph_by_id[glyph_id] for glyph_id in row.glyph_ids if glyph_id in assignments),
            key=lambda glyph: (glyph.bbox[0], glyph.glyph_id),
        )
        logical_row = None
        if align_rowspans and glyphs:
            cells = [specs[assignments[g.glyph_id]] for g in glyphs]
            logical_row = max(c.row for c in cells)
            if any(c.row + c.rowspan <= logical_row for c in cells):
                return 0.0
        previous_position: tuple[int, int] | None = None
        for glyph in glyphs:
            spec = specs[assignments[glyph.glyph_id]]
            position = (spec.row if logical_row is None else logical_row), spec.col
            if previous_position is not None:
                comparable += 1
                if position >= previous_position:
                    ordered_pairs += 1
            previous_position = position
    return ordered_pairs / comparable if comparable else 1.0


def _count_split_tokens(
    text: NativeTableText,
    assignments: dict[int, int],
) -> int:
    """统计字符被分配到多个逻辑单元格的原子 token。"""

    split_count = 0
    for row in text.rows:
        for token in row.tokens:
            owners = {assignments[glyph_id] for glyph_id in token.glyph_ids if glyph_id in assignments}
            if len(owners) > 1:
                split_count += 1
    return split_count


def build_candidate(
    *,
    source: NativeTableCandidateSource,
    rows: int,
    cols: int,
    specs: tuple[GridCellSpec, ...],
    text: NativeTableText,
    structure_support: float,
    row_stability: float,
    column_stability: float,
    issues: tuple[str, ...] = (),
    allow_single_row: bool = False,
    allow_single_column: bool = False,
    require_atomic_tokens: bool = False,
    align_rowspans: bool = False,
    use_grid_index: bool = False,
    diagnostics: dict[str, object] | None = None,
) -> NativeTableCandidate | None:
    """校验网格、唯一分配字符并计算统一质量分。"""

    if not _validate_grid_specs(
        rows,
        cols,
        specs,
        allow_single_row=allow_single_row,
        allow_single_column=allow_single_column,
    ):
        if diagnostics is not None:
            diagnostics["candidate_rejection_gate"] = "grid_specs"
        return None
    assignments: dict[int, int] = {}
    cell_glyphs: list[list[NativeTableGlyph]] = [[] for _ in specs]
    ambiguous_count = 0
    grid_index = _build_grid_spec_index(rows, cols, specs) if use_grid_index else None
    from ....._compute_backend import get_native

    native = get_native()
    prepared_assignments = native.assign_cells(
        [glyph.bbox for glyph in text.glyphs],
        [spec.bbox for spec in specs],
        (grid_index.x_tracks, grid_index.y_tracks, grid_index.owners) if grid_index is not None else None,
    )
    for position, glyph in enumerate(text.glyphs):
        cell_index, ambiguous = prepared_assignments[position]
        if cell_index is None:
            continue
        assignments[glyph.glyph_id] = cell_index
        cell_glyphs[cell_index].append(glyph)
        ambiguous_count += int(ambiguous)

    glyph_count = len(text.glyphs)
    text_capture = len(assignments) / glyph_count if glyph_count else 0.0
    ambiguous_ratio = ambiguous_count / glyph_count if glyph_count else 0.0
    split_token_count = _count_split_tokens(text, assignments)
    if diagnostics is not None:
        diagnostics["token_split_count"] = split_token_count
        diagnostics["ambiguous_glyph_ratio"] = ambiguous_ratio
    if text_capture < MIN_TEXT_CAPTURE or ambiguous_ratio > 0.02:
        if diagnostics is not None:
            diagnostics["candidate_rejection_gate"] = "text_assignment"
        return None
    if require_atomic_tokens and split_token_count:
        if diagnostics is not None:
            diagnostics["candidate_rejection_gate"] = "token_split"
        return None
    if any(cell_writing_angle(glyphs) is None for glyphs in cell_glyphs):
        if diagnostics is not None:
            diagnostics["candidate_rejection_gate"] = "cell_writing_direction"
        return None
    cells = tuple(
        NativeTableCell(
            row=spec.row,
            col=spec.col,
            rowspan=spec.rowspan,
            colspan=spec.colspan,
            bbox=spec.bbox,
            content=build_cell_text(
                cell_glyphs[index],
                text.median_glyph_height,
                cell_bbox=spec.bbox,
            ),
            source_char_indices=tuple(
                source_index
                for _text, source_index in build_cell_text_parts(cell_glyphs[index], text.median_glyph_height)
                if source_index is not None
            )
            if any(glyph.writing_angle for glyph in cell_glyphs[index])
            else tuple(
                glyph.source_index
                for glyph in sorted(
                    cell_glyphs[index],
                    key=lambda item: (item.visual_row, item.bbox[0], item.glyph_id),
                )
            ),
        )
        for index, spec in enumerate(specs)
    )
    order_consistency = _order_consistency(text, assignments, specs, align_rowspans=align_rowspans)
    normalized_structure = max(0.0, min(1.0, structure_support))
    normalized_row = max(0.0, min(1.0, row_stability))
    normalized_column = max(0.0, min(1.0, column_stability))
    score = min(
        text_capture,
        normalized_structure,
        normalized_row,
        normalized_column,
        order_consistency,
    )
    if diagnostics is not None:
        diagnostics["candidate_rejection_gate"] = None
    return NativeTableCandidate(
        source=source,
        rows=rows,
        cols=cols,
        cells=cells,
        score=score,
        text_capture=text_capture,
        structure_support=normalized_structure,
        row_stability=normalized_row,
        column_stability=normalized_column,
        order_consistency=order_consistency,
        issues=issues,
    )


def build_fully_assigned_table(
    specs: list[GridCellSpec],
    text: NativeTableText,
    evidence: str,
    *,
    allow_header_token_split: bool = False,
) -> NativeTableCandidate | None:
    """已由源规则独立证明的网格仍须完整、唯一地落字，保留正确的跨行阅读顺序。"""
    diagnostics = {}
    candidate = build_candidate(
        source="sparse_multiline",
        rows=max(spec.row + spec.rowspan for spec in specs),
        cols=max(spec.col + spec.colspan for spec in specs),
        specs=tuple(specs),
        text=text,
        structure_support=1.0,
        row_stability=1.0,
        column_stability=1.0,
        issues=(f"evidence={evidence}",),
        align_rowspans=True,
        require_atomic_tokens=not allow_header_token_split,
        use_grid_index=True,
        diagnostics=diagnostics,
    )
    if (
        candidate is None
        or candidate.text_capture < 1.0
        or candidate.order_consistency < 1.0
        or diagnostics.get("ambiguous_glyph_ratio", 1.0) > 0
    ):
        return None
    sources = [source for cell in candidate.cells for source in cell.source_char_indices]
    return candidate if len(sources) == len(set(sources)) == len(text.glyphs) else None


def serialize_candidate_html(candidate: NativeTableCandidate) -> str:
    """把合法候选序列化为稳定、转义且不猜测表头语义的 HTML。"""

    return serialize_native_table_html(candidate.rows, candidate.cells)


def serialize_native_table_html(
    rows: int,
    cells: tuple[NativeTableCell, ...],
    *,
    render_cell: Callable[[NativeTableCell], str] | None = None,
) -> str:
    """按稳定拓扑序列化表格，并允许调用方提供已安全转义的 cell 内容。"""

    cells_by_row: dict[int, list[NativeTableCell]] = {}
    for cell in cells:
        cells_by_row.setdefault(cell.row, []).append(cell)
    rendered_rows: list[str] = []
    for row_index in range(rows):
        rendered_cells: list[str] = []
        for cell in sorted(cells_by_row.get(row_index, []), key=lambda item: item.col):
            attributes = []
            if cell.rowspan > 1:
                attributes.append(f' rowspan="{cell.rowspan}"')
            if cell.colspan > 1:
                attributes.append(f' colspan="{cell.colspan}"')
            content = render_cell(cell) if render_cell is not None else html.escape(cell.content, quote=False)
            rendered_cells.append(f"<td{''.join(attributes)}>{content}</td>")
        rendered_rows.append(f"<tr>{''.join(rendered_cells)}</tr>")
    return f"<table><tbody>{''.join(rendered_rows)}</tbody></table>"


__all__ = [
    "GridCellSpec",
    "build_candidate",
    "serialize_candidate_html",
    "serialize_native_table_html",
]
