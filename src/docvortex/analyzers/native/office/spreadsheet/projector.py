"""XLS 与 XLSX 复用的中立工作表投影器。"""

from __future__ import annotations

import collections
import html
from bisect import bisect_left, bisect_right
from collections.abc import Callable, Iterable, Iterator
from operator import itemgetter
from typing import Any, Final

from loguru import logger
from openpyxl.cell.rich_text import CellRichText
from openpyxl.workbook.workbook import Workbook
from openpyxl.worksheet.worksheet import Worksheet

from .....errors import ResourceLimitError
from .....schema import BlockType
from ..._shared.hyperlink import OFFICE_EXTERNAL_HYPERLINK_SCHEMES, sanitize_hyperlink_target
from .....content.spans import text_spans
from .html import EQUATION_BOOKENDS, render_spreadsheet_table
from .models import AnchoredBlock, DataRegion, ExcelCell, ExcelTable, FormulaMap, SheetImage
from .region_discovery import (
    ConnectedRegion,
    IndexedSemanticContent,
    discover_connected_regions,
    discover_sparse_regions,
    keep_maximal_by_semantic_sets,
    native_region_contract_unchanged,
    select_best_gap_candidate,
    select_sparse_regions,
)

_DEFAULT_DISCOVER_CONNECTED_REGIONS = discover_connected_regions
_DEFAULT_SELECT_BEST_GAP_CANDIDATE = select_best_gap_candidate

MAX_MATERIALIZED_GRID_SLOTS: Final = 1_000_000
_MAX_SHEET_ROWS: Final = 1_048_576
_MAX_SHEET_COLS: Final = 16_384
# 仅当超出实际内容边界的纯空合并尾端达到该跨度时，即使整边覆盖也强制裁剪。
_MAX_UNTRIMMED_MERGE_OVERHANG: Final = 64
_MergeRange = tuple[int, int, int, int]


def _is_valid_sheet_position(pos: tuple[int, int]) -> bool:
    """检查从零开始的行列坐标是否位于 Excel 工作表内。"""
    return 0 <= pos[0] < _MAX_SHEET_ROWS and 0 <= pos[1] < _MAX_SHEET_COLS


def _raw_merge_ranges(sheet: Worksheet) -> Iterator[_MergeRange]:
    """统一以从零开始的闭区间表示合并范围。"""
    for merged in sheet.merged_cells.ranges:
        yield merged.min_row - 1, merged.max_row - 1, merged.min_col - 1, merged.max_col - 1


def _intervals_cover(occupied: list[int], intervals: Iterable[tuple[int, int]]) -> bool:
    """沿已排序的区间跳过覆盖的坐标，发现首个空隙即结束。"""
    index = 0
    for start, end in intervals:
        if start > occupied[index]:
            return False
        index = bisect_right(occupied, end, lo=index)
        if index == len(occupied):
            return True
    return False


class _SheetContent:
    """索引当前工作表的稀疏值和素材，供边界、合并裁剪与各区域共用。"""

    def __init__(self, sheet: Worksheet, images: dict[tuple[int, int], list[str]], equations: FormulaMap) -> None:
        """按行索引实际内容，排除 openpyxl 的空单元格与合并占位。"""
        self.sheet = sheet
        positions = {
            pos
            for cell in sheet._cells.values()
            if cell.value is not None and _is_valid_sheet_position(pos := (cell.row - 1, cell.column - 1))
        }
        positions.update(pos for pos, media in images.items() if media and _is_valid_sheet_position(pos))
        positions.update(pos for pos, eqs in equations.items() if eqs and _is_valid_sheet_position(pos))
        self.cols_by_row: dict[int, list[int]] = collections.defaultdict(list)
        for row, col in sorted(positions):
            self.cols_by_row[row].append(col)
        self.rows = sorted(self.cols_by_row)
        self.cols = sorted({col for _, col in positions})
        self.merge_ends_by_row: dict[int, list[tuple[int, int, int]]] = collections.defaultdict(list)
        self.materialization_bounds: tuple[int, int] | None = None
        self._materialization_lookup: _MergedCellLookup | None = None
        self.ranges = self._normalize_merges(list(_raw_merge_ranges(sheet)))
        self.merge_rows = sorted(self.merge_ends_by_row)
        for ends in self.merge_ends_by_row.values():
            ends.sort()

    def positions_in(self, top: int, bottom: int, left: int, right: int) -> Iterator[tuple[int, int]]:
        """二分定位区域内有内容的行列，避免逐区域扫描全表或展开空网格。"""
        for i in range(bisect_left(self.rows, top), bisect_right(self.rows, bottom)):
            row = self.rows[i]
            cols = self.cols_by_row[row]
            for j in range(bisect_left(cols, left), bisect_right(cols, right)):
                yield row, cols[j]

    def _normalize_merges(self, ranges: list[_MergeRange]) -> list[_MergeRange]:
        """按全表边界剔除外部空合并和超长尾部，短尾留给各区域独立裁剪。"""
        if not ranges or not self.rows:
            return ranges
        min_row, max_row = self.rows[0], self.rows[-1]
        min_col, max_col = self.cols[0], self.cols[-1]
        reach_row, reach_col = max_row, max_col
        for top, bottom, left, right in ranges:
            if bottom < min_row or top > max_row or right < min_col or left > max_col:
                continue
            if bottom - max_row < _MAX_UNTRIMMED_MERGE_OVERHANG:
                reach_row = max(reach_row, bottom)
            if right - max_col < _MAX_UNTRIMMED_MERGE_OVERHANG:
                reach_col = max(reach_col, right)
        result = []
        clipped_rows = clipped_cols = False
        for top, bottom, left, right in ranges:
            outside_content = bottom < min_row or top > max_row or right < min_col or left > max_col
            if outside_content and not (min_row <= top <= bottom <= reach_row and min_col <= left <= right <= reach_col):
                continue
            if (top < min_row or left < min_col) and next(self.positions_in(top, bottom, left, right), None) is None:
                top, left = max(top, min_row), max(left, min_col)
            self.merge_ends_by_row[top].append((left, bottom, right))
            if bottom - max_row >= _MAX_UNTRIMMED_MERGE_OVERHANG:
                clipped_rows = True
                bottom = max_row
            if right - max_col >= _MAX_UNTRIMMED_MERGE_OVERHANG:
                clipped_cols = True
                right = max_col
            result.append((top, bottom, left, right))
        if clipped_rows or clipped_cols:
            last_row = max(max_row, max(r[1] for r in result))
            last_col = max(max_col, max(r[3] for r in result))
            if (clipped_rows and last_row > max_row) or (clipped_cols and last_col > max_col):
                self.materialization_bounds = last_row, last_col
        return result

    def extended_merge_lookup(self) -> _MergedCellLookup:
        """短合并撑开工作表边界时，在该边界内恢复长合并的覆盖、隐藏格和锚点跨度。"""
        if self._materialization_lookup is None:
            assert self.materialization_bounds is not None
            last_row, last_col = self.materialization_bounds
            ranges = (
                (row, min(bottom, last_row), col, min(right, last_col))
                for row, ends in self.merge_ends_by_row.items()
                for col, bottom, right in ends
            )
            self._materialization_lookup = _MergedCellLookup(self.sheet, ranges)
        return self._materialization_lookup

    def merge_tail_limit(self, region: ConnectedRegion, occupied: int, *, vertical: bool) -> int:
        """按行列二分定位区域内的原始合并尾端；出现超长尾时，以短合并能支持的最远位置为限。"""
        edge = region.row_end if vertical else region.col_end
        cutoff = occupied + _MAX_UNTRIMMED_MERGE_OVERHANG
        oversized = edge >= cutoff
        short_end = occupied
        for i in range(bisect_left(self.merge_rows, region.row_start), bisect_right(self.merge_rows, region.row_end)):
            ends = self.merge_ends_by_row[self.merge_rows[i]]
            start = bisect_left(ends, region.col_start, key=itemgetter(0))
            stop = bisect_right(ends, region.col_end, key=itemgetter(0))
            for j in range(start, stop):
                _, bottom, right = ends[j]
                end = bottom if vertical else right
                if end >= cutoff:
                    oversized = True
                else:
                    short_end = max(short_end, end)
        return min(edge, short_end) if oversized else edge


class _MergedCellLookup:
    """按行缓存合并单元格范围，避免解析时反复扫描 openpyxl 合并区域。"""

    def __init__(self, sheet: Worksheet, normalized_ranges: Iterable[_MergeRange] | None = None) -> None:
        """从工作表合并区域构建 0-based 坐标索引。"""
        self._merged_row_intervals: dict[int, list[tuple[int, int]]] = collections.defaultdict(list)
        self._hidden_row_intervals: dict[int, list[tuple[int, int]]] = collections.defaultdict(list)
        self._anchor_spans: dict[tuple[int, int], tuple[int, int]] = {}

        ranges = _raw_merge_ranges(sheet) if normalized_ranges is None else normalized_ranges
        for min_row, max_row, min_col, max_col in ranges:
            self._anchor_spans[(min_row, min_col)] = (
                max_row - min_row + 1,
                max_col - min_col + 1,
            )

            for row in range(min_row, max_row + 1):
                self._merged_row_intervals[row].append((min_col, max_col))
                hidden_start_col = min_col + 1 if row == min_row else min_col
                if hidden_start_col <= max_col:
                    self._hidden_row_intervals[row].append((hidden_start_col, max_col))

        for intervals in self._merged_row_intervals.values():
            intervals.sort()
        for intervals in self._hidden_row_intervals.values():
            intervals.sort()

    @staticmethod
    def _contains_interval(
        row_intervals: dict[int, list[tuple[int, int]]],
        row: int,
        col: int,
    ) -> bool:
        """判断 0-based 坐标是否落入指定行的任一列区间。"""
        for start_col, end_col in row_intervals.get(row, []):
            if start_col <= col <= end_col:
                return True
            if start_col > col:
                break
        return False

    def contains_merged_cell(self, row: int, col: int) -> bool:
        """判断 0-based 坐标是否属于任一合并区域。"""
        return self._contains_interval(self._merged_row_intervals, row, col)

    def is_hidden_merged_cell(self, row: int, col: int) -> bool:
        """判断 0-based 坐标是否为合并区域内非左上角的隐藏格。"""
        return self._contains_interval(self._hidden_row_intervals, row, col)

    def get_anchor_span(self, row: int, col: int) -> tuple[int, int]:
        """返回合并区域左上角坐标对应的 rowspan/colspan，非合并锚点返回 1x1。"""
        return self._anchor_spans.get((row, col), (1, 1))


class SpreadsheetProjector:
    """把 openpyxl 工作表投影为稳定的分页 model-list。"""

    def __init__(
        self,
        *,
        treat_singleton_as_text: bool = True,
        gap_tolerance: int | None = None,
        include_hidden_sheets: bool = False,
    ) -> None:
        """保存工作表投影配置并初始化无格式专属依赖的运行状态。"""
        self.treat_singleton_as_text = treat_singleton_as_text
        self.gap_tolerance = gap_tolerance
        self.include_hidden_sheets = include_hidden_sheets
        self._reset_projection_state()

    def _reset_projection_state(self) -> None:
        """重置工作簿、分页和逐 sheet 的共享投影状态。"""
        self._materialized_grid_slots = 0
        self._sheet_content: _SheetContent | None = None
        self.workbook: Workbook | None = None
        self.pages: list[list[dict[str, Any]]] = []
        self.cur_page: list[dict[str, Any]] = []
        self.math_map: FormulaMap = {}
        self.sheet_images: list[SheetImage] = []
        self.table_image_map: dict[tuple[int, int], list[str]] = collections.defaultdict(list)
        self._merged_cell_lookup_cache: dict[int, _MergedCellLookup] = {}

    def _prepare_sheet_assets(self, sheet: Worksheet) -> None:
        """准备普通公式和图片，并构建表格单元格使用的媒体映射。"""
        self.math_map = self._map_math_formulas_to_cells(sheet)
        self.sheet_images = self._collect_sheet_images(sheet)
        self.table_image_map = collections.defaultdict(list)
        for image in self.sheet_images:
            row, col = image.anchor
            if row is None or col is None:
                continue
            if image.latex:
                self.table_image_map[(row, col)].append(EQUATION_BOOKENDS.format(EQ=image.latex))
            elif image.image_base64:
                self.table_image_map[(row, col)].append(f'<img src="{image.image_base64}" />')

    def _convert_sheet(self, sheet: Worksheet) -> None:
        """按表格、图表、附加素材和独立图片的稳定顺序投影一个工作表。"""
        self._prepare_sheet_assets(sheet)
        used_cells, visual_artifacts = self._find_tables_in_sheet(sheet)
        visual_artifacts.extend(self._find_charts_in_sheet(sheet))
        visual_artifacts.extend(self._find_additional_visual_artifacts(used_cells))
        for _, _, block in sorted(
            visual_artifacts,
            key=lambda item: (item[0][0], item[0][1], item[1]),
        ):
            self.cur_page.append(block)
        self._find_images_in_sheet(used_cells)

    def _map_math_formulas_to_cells(self, sheet: Worksheet) -> FormulaMap:
        """返回当前工作表按 0-based cell anchor 分组的公式。"""
        return {}

    def _collect_sheet_images(self, sheet: Worksheet) -> list[SheetImage]:
        """返回当前工作表按 anchor 排序的图片或图片公式。"""
        return []

    def _find_charts_in_sheet(self, sheet: Worksheet) -> list[AnchoredBlock]:
        """返回当前工作表的格式专属图表 blocks。"""
        return []

    def _find_additional_visual_artifacts(
        self,
        used_cells: set[tuple[int, int]],
    ) -> list[AnchoredBlock]:
        """返回未被表格吸收的格式专属公式或图片 blocks。"""
        return []

    def _resolve_cell_image(self, raw_cell_text: str) -> str:
        """解析格式专属的单元格图片函数，默认不产生媒体。"""
        return ""

    def _iter_sheets_to_convert(self) -> Iterator[Worksheet]:
        """按工作簿顺序遍历允许输出的可见工作表。"""
        if self.workbook is None:
            return

        for sheet in self.workbook.worksheets:
            if not self.include_hidden_sheets and sheet.sheet_state != Worksheet.SHEETSTATE_VISIBLE:
                logger.debug(f"跳过隐藏工作表：{sheet.title}")
                continue
            yield sheet

    @staticmethod
    def _build_sheet_title_block(sheet_title: str) -> dict:
        """构造工作表标题块，复用 Office 标题渲染链路输出 Markdown 标题。"""
        return {
            "type": BlockType.PARAGRAPH_TITLE,
            "level": 2,
            "content": text_spans(sheet_title),
        }

    @staticmethod
    def _should_emit_sheet_titles(pages: list[list[dict]]) -> bool:
        """仅当存在多个非空输出 sheet 时才添加标题，避免单表或空表噪声。"""
        return sum(1 for page in pages if page) > 1

    def _prepend_sheet_titles(self, sheet_pages: list[tuple[str, list[dict]]]) -> None:
        """将 sheet 标题插入每个非空 page 开头，不参与表格/图表视觉排序。"""
        for sheet_title, page in sheet_pages:
            if not page:
                continue
            page.insert(0, self._build_sheet_title_block(sheet_title))

    def _get_block_sort_anchor(self, row: int | None, col: int | None) -> tuple[int, int]:
        """把缺失 anchor 稳定放到全部有效工作表坐标之后。"""
        if row is None or col is None:
            return (10**9, 10**9)
        return row, col

    def _build_block_from_excel_table(self, excel_table: ExcelTable) -> dict:
        """按 singleton 规则把表格 IR 投影为文本或表格 block。"""
        if self.treat_singleton_as_text and len(excel_table.data) == 1 and self._can_render_singleton_as_text(excel_table):
            return {
                "type": BlockType.TEXT,
                "content": text_spans(excel_table.data[0].text),
            }

        return {
            "type": BlockType.TABLE,
            "content": render_spreadsheet_table(excel_table),
        }

    def _find_tables_in_sheet(self, sheet: Worksheet) -> tuple[set[tuple[int, int]], list[tuple[tuple[int, int], int, dict]]]:
        """发现当前 sheet 表格并返回已吸收 cell 与锚定 blocks。"""
        used_cells = set()
        visual_artifacts = []
        if self.workbook is not None:
            tables = self._find_data_tables(sheet)  # 检测工作表中的所有数据表格

            for order, excel_table in enumerate(tables):
                # Record used cells
                anchor_c, anchor_r = excel_table.anchor
                for cell in excel_table.data:
                    source_row, source_col = self._resolve_excel_cell_source_position(
                        excel_table.anchor,
                        cell,
                    )
                    used_cells.add((source_row, source_col))

                visual_artifacts.append(
                    (
                        self._get_block_sort_anchor(anchor_r, anchor_c),
                        order,
                        self._build_block_from_excel_table(excel_table),
                    )
                )

        return used_cells, visual_artifacts

    def _build_excel_cell(
        self,
        sheet: Worksheet,
        display_row: int,
        display_col: int,
        source_row: int,
        source_col: int,
        row_span: int = 1,
        col_span: int = 1,
    ) -> ExcelCell:
        """把源工作表单元格完整物化为中立 ExcelCell。"""
        cell = sheet._cells.get((source_row + 1, source_col + 1))
        if cell is None:
            return ExcelCell(
                row=display_row,
                col=display_col,
                text="",
                row_span=row_span,
                col_span=col_span,
                media=list(self.table_image_map.get((source_row, source_col), [])),
                equations=list(self.math_map.get((source_row, source_col), [])),
                source_row=source_row,
                source_col=source_col,
            )
        raw_cell_text = str(cell.value) if cell.value is not None else ""
        cell_text = ""
        text_is_html = False
        media_content = []
        if "DISPIMG" in raw_cell_text:
            cell_image = self._resolve_cell_image(raw_cell_text)
            if cell_image:
                media_content.append(cell_image)
        else:
            cell_text, text_is_html = self._cell_value_to_html(cell)
        media_content.extend(self.table_image_map.get((source_row, source_col), []))

        return ExcelCell(
            row=display_row,
            col=display_col,
            text=cell_text,
            row_span=row_span,
            col_span=col_span,
            styles=self._extract_cell_style(cell),
            media=media_content,
            equations=list(self.math_map.get((source_row, source_col), [])),
            text_is_html=text_is_html,
            source_row=source_row,
            source_col=source_col,
        )

    def _build_synthetic_table_from_sheet_selection(self, sheet: Worksheet, rows: list[int], cols: list[int]) -> ExcelTable:
        """把指定源行列选择物化为紧凑的表格 IR。"""
        self._charge_materialized_grid_slots(len(rows) * len(cols))
        selected_coords = {(row, col) for row in rows for col in cols}
        hidden_merge_cells = set()
        merge_spans = {}

        for mr in sheet.merged_cells.ranges:
            top_left = (mr.min_row - 1, mr.min_col - 1)
            if top_left not in selected_coords:
                continue

            selected_rows = [row for row in rows if mr.min_row - 1 <= row <= mr.max_row - 1]
            selected_cols = [col for col in cols if mr.min_col - 1 <= col <= mr.max_col - 1]
            if not selected_rows or not selected_cols:
                continue

            merge_spans[top_left] = (len(selected_rows), len(selected_cols))
            for row in selected_rows:
                for col in selected_cols:
                    if (row, col) != top_left:
                        hidden_merge_cells.add((row, col))

        data = []
        for display_row, source_row in enumerate(rows):
            for display_col, source_col in enumerate(cols):
                if (source_row, source_col) in hidden_merge_cells:
                    continue

                row_span, col_span = merge_spans.get((source_row, source_col), (1, 1))
                data.append(
                    self._build_excel_cell(
                        sheet,
                        display_row,
                        display_col,
                        source_row,
                        source_col,
                        row_span=row_span,
                        col_span=col_span,
                    )
                )

        return ExcelTable(
            anchor=(cols[0], rows[0]),
            num_rows=len(rows),
            num_cols=len(cols),
            data=data,
        )

    def _resolve_excel_cell_source_position(
        self,
        table_anchor: tuple[int, int],
        excel_cell: ExcelCell | None,
        row: int | None = None,
        col: int | None = None,
    ) -> tuple[int, int]:
        """优先使用显式源坐标，否则通过表格 anchor 还原源坐标。"""
        if excel_cell is not None:
            if excel_cell.source_row is not None and excel_cell.source_col is not None:
                return excel_cell.source_row, excel_cell.source_col
            row = excel_cell.row
            col = excel_cell.col

        if row is None or col is None:
            raise ValueError("row and col must be provided when excel_cell is None")

        return table_anchor[1] + row, table_anchor[0] + col

    def _can_render_singleton_as_text(self, excel_table: ExcelTable) -> bool:
        """判断单格表是否可安全降级为普通文本 block。"""
        cell = excel_table.data[0]
        return cell.row_span == 1 and cell.col_span == 1 and not cell.media and not cell.text_is_html and not cell.equations

    def _cell_has_semantic_content(self, excel_table: ExcelTable, cell: ExcelCell) -> bool:
        """判断单元格是否包含文本、媒体或公式语义。"""
        return bool(cell.text.strip() or any(media.strip() for media in cell.media) or cell.equations)

    def _get_table_semantic_positions(self, excel_table: ExcelTable) -> set[tuple[int, int]]:
        """返回表格内具有语义内容的源工作表坐标。"""
        semantic_positions = set()
        for cell in excel_table.data:
            if not self._cell_has_semantic_content(excel_table, cell):
                continue
            semantic_positions.add(
                self._resolve_excel_cell_source_position(
                    excel_table.anchor,
                    excel_cell=cell,
                )
            )
        return semantic_positions

    def _filter_semantic_subset_tables(self, tables: list[ExcelTable]) -> list[ExcelTable]:
        """删除语义坐标严格包含于其它候选的重复表格。"""
        semantic_sets = [self._get_table_semantic_positions(table) for table in tables]
        return [tables[index] for index in keep_maximal_by_semantic_sets(semantic_sets)]

    def _sheet_semantic_predicates(
        self, sheet: Worksheet
    ) -> tuple[Callable[[int, int], bool], Callable[[int, int], tuple[int, int]]]:
        """构造 gap 评分使用的语义内容与合并跨度查询。

        语义判断与 _build_excel_cell 物化结果保持一致：普通值取非空白文本，
        DISPIMG 公式仅在解析出媒体时算内容，另叠加锚定图片与公式映射。
        """
        merged_lookup = self._get_merged_cell_lookup(sheet)

        def has_semantic_content(row: int, col: int) -> bool:
            """判断源坐标是否含文本、媒体或公式语义。"""
            cell = sheet._cells.get((row + 1, col + 1))
            if cell is not None and cell.value is not None:
                raw_text = str(cell.value)
                if "DISPIMG" in raw_text:
                    resolved_image = self._resolve_cell_image(raw_text)
                    if resolved_image and resolved_image.strip():
                        return True
                elif raw_text.strip():
                    return True
            if any(media.strip() for media in self.table_image_map.get((row, col), [])):
                return True
            return bool(self.math_map.get((row, col)))

        return IndexedSemanticContent(
            has_semantic_content, self._get_sheet_content(sheet).positions_in, row_major=True
        ), merged_lookup.get_anchor_span

    def _select_best_gap_candidate(self, sheet: Worksheet) -> tuple[int, float, list[ExcelTable]]:
        """按固定候选与偏好顺序选择最稳定的 gap tolerance。"""
        bounds: DataRegion = self._find_true_data_bounds(sheet)
        selected = None
        if self._supports_sparse_region_selection():
            merged_lookup = self._get_merged_cell_lookup(sheet)
            if self._supports_sparse_merged_lookup(merged_lookup):
                snapshot = self._snapshot_sheet_regions(sheet, bounds, merged_lookup, include_semantics=True)
                if snapshot is not None:
                    starts, points, rectangles, semantic_positions, spans = snapshot
                    selected = select_sparse_regions(
                        starts,
                        points,
                        rectangles,
                        list(semantic_positions),
                        spans,
                        bounds.max_row - 1,
                        bounds.max_col - 1,
                        include_kept=False,
                    )
                    # 原生层已返回独立区域，先释放输入快照，避免与后续 ExcelCell 物化共同占用峰值内存。
                    del snapshot, starts, points, rectangles, semantic_positions, spans
        if selected is None:
            # DISPIMG 的失败/矢量回退会产生逐次诊断，保留原候选顺序与逐格解析访问。
            has_semantic_content, span_at = self._sheet_semantic_predicates(sheet)
            gap_tolerance, penalty, best_regions = select_best_gap_candidate(
                lambda tolerance: self._discover_sheet_regions(sheet, bounds, tolerance),
                has_semantic_content,
                span_at,
            )
        else:
            gap_tolerance, penalty, best_regions, _ = selected
        merged_lookup = self._get_merged_cell_lookup(sheet)
        # 评分用的原始文本/媒体语义与富文本物化后的语义不同，必须保留全部候选物化后再做子集过滤。
        tables = self._filter_semantic_subset_tables(
            [self._materialize_region(sheet, region, merged_lookup) for region in best_regions]
        )
        return gap_tolerance, penalty, tables

    def _supports_sparse_region_selection(self) -> bool:
        """仅在被批处理替代的发现与语义钩子未被覆写时使用完整原生选择。"""
        if (
            not native_region_contract_unchanged()
            or discover_connected_regions is not _DEFAULT_DISCOVER_CONNECTED_REGIONS
            or select_best_gap_candidate is not _DEFAULT_SELECT_BEST_GAP_CANDIDATE
        ):
            return False
        return all(
            getattr(getattr(self, name), "__func__", None) is original
            for name, original in _DEFAULT_SPARSE_SELECTION_METHODS.items()
        )

    @staticmethod
    def _supports_sparse_merged_lookup(lookup: _MergedCellLookup) -> bool:
        """只读索引快照不得绕过调用方替换的合并覆盖或跨度查询。"""
        for name, original in _DEFAULT_MERGED_LOOKUP_METHODS.items():
            method = getattr(lookup, name, None)
            if getattr(method, "__func__", method) is not original:
                return False
        return True

    def _snapshot_sheet_regions(
        self,
        sheet: Worksheet,
        bounds: DataRegion,
        merged_lookup: _MergedCellLookup,
        *,
        include_semantics: bool,
    ) -> (
        tuple[
            list[tuple[int, int]],
            list[tuple[int, int]],
            list[tuple[int, int, int, int]],
            set[tuple[int, int]],
            list[tuple[int, int, int, int]],
        ]
        | None
    ):
        """一次提取稀疏连接证据和纯语义，遇到有解析副作用的 DISPIMG 保留回调路径。"""
        max_row, max_col = bounds.max_row - 1, bounds.max_col - 1
        starts = self._get_non_empty_cell_positions(sheet, bounds)
        points: list[tuple[int, int]] = []
        semantic_positions: set[tuple[int, int]] = set()
        for (source_row, source_col), cell in sheet._cells.items():
            row, col = source_row - 1, source_col - 1
            if cell.value is None or not (0 <= row <= max_row and 0 <= col <= max_col):
                continue
            points.append((row, col))
            if include_semantics:
                raw_text = str(cell.value)
                if "DISPIMG" in raw_text:
                    return None
                if raw_text.strip():
                    semantic_positions.add((row, col))
        rectangles = [
            (row, row, max(0, start_col), min(max_col, end_col))
            for row, intervals in merged_lookup._merged_row_intervals.items()
            if 0 <= row <= max_row
            for start_col, end_col in intervals
            if start_col <= max_col and end_col >= 0
        ]
        spans = []
        if include_semantics:
            for (row, col), media in self.table_image_map.items():
                if (
                    0 <= row <= max_row
                    and 0 <= col <= max_col
                    and (row, col) not in semantic_positions
                    and any(value.strip() for value in media)
                ):
                    semantic_positions.add((row, col))
            for (row, col), equations in self.math_map.items():
                if equations and 0 <= row <= max_row and 0 <= col <= max_col:
                    semantic_positions.add((row, col))
            spans = [
                (row, col, row_span, col_span)
                for (row, col), (row_span, col_span) in merged_lookup._anchor_spans.items()
                if 0 <= row <= max_row and 0 <= col <= max_col
            ]
        return starts, points, rectangles, semantic_positions, spans

    def _select_best_tables(self, sheet: Worksheet) -> list[ExcelTable]:
        """选择并记录当前工作表的最佳表格候选集合。"""
        gap_tolerance, penalty, tables = self._select_best_gap_candidate(sheet)
        logger.debug(
            "Selected gap_tolerance={} for sheet '{}' with penalty={:.4f}",
            gap_tolerance,
            sheet.title,
            penalty,
        )
        return tables

    def _find_images_in_sheet(self, used_cells: set[tuple[int, int]] | None = None) -> None:
        """输出没有被表格吸收且不是公式载体的独立图片。"""
        if self.workbook is not None:
            for image in self.sheet_images:
                r, c = image.anchor
                if used_cells and r is not None and c is not None and (r, c) in used_cells:
                    continue

                if image.latex:
                    continue
                if image.image_base64:
                    self.cur_page.append(
                        {
                            "type": BlockType.IMAGE,
                            "image_base64": image.image_base64,
                        }
                    )

    def _find_data_tables(self, sheet: Worksheet) -> list[ExcelTable]:
        """在 Excel 工作表中查找所有紧凑的矩形数据表格。

        参数：
            sheet: 待解析的 Excel 工作表。

        返回：
            表示所有数据表格的 ExcelTable 对象列表。
        """
        if not self._get_sheet_content(sheet).rows and self._supports_sparse_region_selection():
            # 没有任何起点时，避免为纯空合并工作表展开逐行查询索引。
            return []
        if self.gap_tolerance is None:
            return self._select_best_tables(sheet)
        return self._find_data_tables_with_gap(sheet, self.gap_tolerance)

    def _find_data_tables_with_gap(self, sheet: Worksheet, gap_tolerance: int) -> list[ExcelTable]:
        """按固定 gap 发现表格并移除语义子集候选。"""
        return self._filter_semantic_subset_tables(self._find_data_tables_with_gap_raw(sheet, gap_tolerance))

    def _find_data_tables_with_gap_raw(self, sheet: Worksheet, gap_tolerance: int) -> list[ExcelTable]:
        """在固定 gap_tolerance 下查找工作表中的所有数据表格。"""
        bounds: DataRegion = self._find_true_data_bounds(sheet)  # 获取真实数据边界
        merged_lookup = self._get_merged_cell_lookup(sheet)
        return [
            self._materialize_region(sheet, region, merged_lookup)
            for region in self._discover_sheet_regions(sheet, bounds, gap_tolerance)
        ]

    def _discover_sheet_regions(
        self,
        sheet: Worksheet,
        bounds: DataRegion,
        gap_tolerance: int,
    ) -> list[ConnectedRegion]:
        """对当前工作表按 gap_tolerance 洪水填充发现连通数据区域。"""
        merged_lookup = self._get_merged_cell_lookup(sheet)
        max_row, max_col = bounds.max_row - 1, bounds.max_col - 1

        if (
            type(gap_tolerance) is int
            and gap_tolerance in (0, 1, 2)
            and native_region_contract_unchanged()
            and discover_connected_regions is _DEFAULT_DISCOVER_CONNECTED_REGIONS
            and getattr(self._get_non_empty_cell_positions, "__func__", None)
            is _DEFAULT_SPARSE_SELECTION_METHODS["_get_non_empty_cell_positions"]
            and self._supports_sparse_merged_lookup(merged_lookup)
        ):
            snapshot = self._snapshot_sheet_regions(sheet, bounds, merged_lookup, include_semantics=False)
            assert snapshot is not None
            starts, points, rectangles, _, _ = snapshot
            return discover_sparse_regions(starts, points, rectangles, max_row, max_col, gap_tolerance)

        def has_content(row: int, col: int) -> bool:
            """检查指定单元格（0-based索引）是否有内容（有值或属于合并区域）。"""
            cell = sheet._cells.get((row + 1, col + 1))
            if cell is not None and cell.value is not None:
                return True
            return merged_lookup.contains_merged_cell(row, col)

        # 仅遍历已存在且有值的单元格，避免 iter_rows 在稀疏大表上创建大量空单元格。
        return discover_connected_regions(
            has_content,
            self._get_non_empty_cell_positions(sheet, bounds),
            max_row,
            max_col,
            gap_tolerance,
        )

    def _check_materialized_grid_slots(self, slots: int) -> None:
        """预检剩余工作簿预算，允许在展开图表来源坐标前拒绝超限请求。"""
        if slots < 0 or self._materialized_grid_slots > MAX_MATERIALIZED_GRID_SLOTS - slots:
            raise ResourceLimitError(f"Spreadsheet table exceeds max_materialized_grid_slots={MAX_MATERIALIZED_GRID_SLOTS}")

    def _charge_materialized_grid_slots(self, slots: int) -> None:
        """在表格实际开始物化时一次扣除行列乘积。"""
        self._check_materialized_grid_slots(slots)
        self._materialized_grid_slots += slots

    def _lookup_for_region_end(
        self, content: _SheetContent, bottom: int, right: int, lookup: _MergedCellLookup
    ) -> _MergedCellLookup:
        """仅在成表尾端超出全表内容边界时切换默认查询，保留调用方自定义的合并行为。"""
        if (
            content.materialization_bounds is not None
            and (bottom > content.rows[-1] or right > content.cols[-1])
            and self._merged_cell_lookup_cache.get(id(content.sheet)) is lookup
            and self._supports_sparse_merged_lookup(lookup)
            and "is_hidden_merged_cell" not in vars(lookup)
        ):
            return content.extended_merge_lookup()
        return lookup

    def _region_content_end(
        self, sheet: Worksheet, region: ConnectedRegion, merged_lookup: _MergedCellLookup
    ) -> tuple[int, int]:
        """按区域内有内容的行列裁剪尾端，保留有限且整边被合并覆盖的跨度。"""
        bottom, right = region.row_end, region.col_end
        if not sheet.merged_cells.ranges:
            return bottom, right
        rows: set[int] = set()
        cols: set[int] = set()
        content = self._get_sheet_content(sheet)
        for row, col in content.positions_in(region.row_start, bottom, region.col_start, right):
            rows.add(row)
            cols.add(col)
        if rows:
            max_col, max_row = max(cols), max(rows)
            merged_lookup = self._lookup_for_region_end(content, bottom, right, merged_lookup)
            if right > max_col:
                right = content.merge_tail_limit(region, max_col, vertical=False)
                for col in range(right, max_col, -1):
                    if all(merged_lookup.contains_merged_cell(row, col) for row in rows):
                        right = col
                        break
                else:
                    right = max_col
            if bottom > max_row:
                bottom = content.merge_tail_limit(region, max_row, vertical=True)
                sorted_cols = sorted(cols)
                sparse = self._supports_sparse_merged_lookup(merged_lookup)
                for row in range(bottom, max_row, -1):
                    if sparse:
                        covered = _intervals_cover(sorted_cols, merged_lookup._merged_row_intervals.get(row, []))
                    else:
                        covered = all(merged_lookup.contains_merged_cell(row, col) for col in sorted_cols)
                    if covered:
                        bottom = row
                        break
                else:
                    bottom = max_row
        return bottom, right

    def _materialize_region(
        self,
        sheet: Worksheet,
        region: ConnectedRegion,
        merged_lookup: _MergedCellLookup,
    ) -> ExcelTable:
        """把连通区域包围盒物化为紧凑的表格 IR，正确处理合并单元格。

        遍历发现区域的边界框（bbox 内部的空格作为空单元格保留，维持矩形布局），
        跳过被合并单元格遮蔽的坐标并把跨度挂到合并锚点上。
        """
        bottom, right = self._region_content_end(sheet, region, merged_lookup)
        merged_lookup = self._lookup_for_region_end(self._get_sheet_content(sheet), bottom, right, merged_lookup)
        num_rows, num_cols = bottom - region.row_start + 1, right - region.col_start + 1
        self._charge_materialized_grid_slots(num_rows * num_cols)
        data: list[ExcelCell] = []
        for source_row in range(region.row_start, bottom + 1):
            for source_col in range(region.col_start, right + 1):
                # 跳过被合并单元格遮蔽的单元格（非左上角）。
                if merged_lookup.is_hidden_merged_cell(source_row, source_col):
                    continue

                # 计算合并跨度（默认为 1x1）。
                row_span, col_span = merged_lookup.get_anchor_span(source_row, source_col)

                data.append(
                    self._build_excel_cell(
                        sheet,
                        source_row - region.row_start,
                        source_col - region.col_start,
                        source_row,
                        source_col,
                        row_span=min(row_span, bottom - source_row + 1),
                        col_span=min(col_span, right - source_col + 1),
                    )
                )

        return ExcelTable(
            anchor=(region.col_start, region.row_start),
            num_rows=num_rows,
            num_cols=num_cols,
            data=data,
        )

    def _get_non_empty_cell_positions(
        self,
        sheet: Worksheet,
        bounds: DataRegion,
    ) -> list[tuple[int, int]]:
        """按行列顺序返回真实边界内已有值单元格的 0-based 坐标。"""
        positions = []
        for cell in sheet._cells.values():
            if cell.value is None:
                continue
            if not (bounds.min_row <= cell.row <= bounds.max_row and bounds.min_col <= cell.column <= bounds.max_col):
                continue
            positions.append((cell.row - 1, cell.column - 1))
        return sorted(positions)

    def _get_sheet_content(self, sheet: Worksheet) -> _SheetContent:
        """同一张只读工作表的发现与物化共用稀疏内容索引。"""
        if self._sheet_content is None or self._sheet_content.sheet is not sheet:
            self._sheet_content = _SheetContent(sheet, self.table_image_map, self.math_map)
        return self._sheet_content

    def _find_true_data_bounds(self, sheet: Worksheet) -> DataRegion:
        """返回内容与裁剪后合并区域的 1-based 边界；定制查询沿用原始合并范围。"""
        content = self._get_sheet_content(sheet)
        ranges = content.ranges
        if (
            getattr(self._get_merged_cell_lookup, "__func__", None)
            is not _DEFAULT_SPARSE_SELECTION_METHODS["_get_merged_cell_lookup"]
        ):
            ranges = list(_raw_merge_ranges(sheet))
        if content.rows:
            top, bottom = content.rows[0], content.rows[-1]
            left, right = content.cols[0], content.cols[-1]
        elif ranges:
            top, bottom, left, right = ranges[0]
        else:
            return DataRegion(1, 1, 1, 1)
        for r1, r2, c1, c2 in ranges:
            top, bottom, left, right = min(top, r1), max(bottom, r2), min(left, c1), max(right, c2)
        return DataRegion(top + 1, bottom + 1, left + 1, right + 1)

    def _get_merged_cell_lookup(self, sheet: Worksheet) -> _MergedCellLookup:
        """获取工作表合并单元格缓存，同一轮转换内每个 sheet 只构建一次。"""
        cache_key = id(sheet)
        lookup = self._merged_cell_lookup_cache.get(cache_key)
        if lookup is None:
            lookup = _MergedCellLookup(sheet, self._get_sheet_content(sheet).ranges)
            self._merged_cell_lookup_cache[cache_key] = lookup
        return lookup

    @staticmethod
    def _escape_text_with_line_breaks(text: str) -> str:
        """转义文本并把平台换行统一投影为 HTML 换行。"""
        return html.escape(text).replace("\r\n", "\n").replace("\r", "\n").replace("\n", "<br>")

    @staticmethod
    def _get_cell_hyperlink_target(cell: Any) -> str:
        """读取单元格外链或工作簿内 location。"""
        hyperlink = getattr(cell, "hyperlink", None)
        if not hyperlink:
            return ""

        target = getattr(hyperlink, "target", None)
        if target:
            return str(target)

        location = getattr(hyperlink, "location", None)
        if location:
            return f"#{location}"

        return ""

    @staticmethod
    def _apply_inline_font_tags(text_html: str, inline_font: Any) -> str:
        """按 openpyxl 行内字体顺序包装可见 HTML 标签。"""
        if not text_html or inline_font is None:
            return text_html

        wrapped = text_html
        if getattr(inline_font, "strike", False) or getattr(inline_font, "u", None):
            wrapped = wrapped.replace(" ", "&nbsp;")
        vert_align = getattr(inline_font, "vertAlign", None)
        if vert_align == "superscript":
            wrapped = f"<sup>{wrapped}</sup>"
        elif vert_align == "subscript":
            wrapped = f"<sub>{wrapped}</sub>"

        if getattr(inline_font, "strike", False):
            wrapped = f"<s>{wrapped}</s>"
        if getattr(inline_font, "u", None):
            wrapped = f"<u>{wrapped}</u>"
        if getattr(inline_font, "i", False):
            wrapped = f"<em>{wrapped}</em>"
        if getattr(inline_font, "b", False):
            wrapped = f"<strong>{wrapped}</strong>"

        return wrapped

    def _cell_value_to_html(self, cell: Any) -> tuple[str, bool]:
        """把普通或富文本单元格转换为安全 HTML 与内容类型标记。"""
        if cell.value is None:
            return "", False

        safe_target = sanitize_hyperlink_target(
            self._get_cell_hyperlink_target(cell),
            allowed_schemes=OFFICE_EXTERNAL_HYPERLINK_SCHEMES,
            allow_relative=True,
            allow_fragment=True,
        )
        link_target = html.escape(safe_target, quote=True) if safe_target else ""

        if isinstance(cell.value, CellRichText):
            html_parts = []
            for part in cell.value:
                if hasattr(part, "text"):
                    part_text = self._escape_text_with_line_breaks(str(getattr(part, "text", "")))
                    html_parts.append(
                        self._apply_inline_font_tags(
                            part_text,
                            getattr(part, "font", None),
                        )
                    )
                else:
                    html_parts.append(self._escape_text_with_line_breaks(str(part)))

            rich_text_html = "".join(html_parts)
            if link_target and rich_text_html:
                rich_text_html = f'<a href="{link_target}">{rich_text_html}</a>'
            return rich_text_html, True

        plain_text = str(cell.value)
        if link_target and plain_text:
            escaped_text = self._escape_text_with_line_breaks(plain_text)
            return f'<a href="{link_target}">{escaped_text}</a>', True

        return plain_text, False

    def _extract_cell_style(self, cell: Any) -> dict[str, Any]:
        """从 openpyxl 单元格提取当前 IR 保留的可见样式。"""
        style: dict[str, Any] = {}
        if cell.font:
            if cell.font.b:
                style["font-weight"] = "bold"
            if cell.font.i:
                style["font-style"] = "italic"
            if cell.font.u:
                style["text-decoration"] = "underline"
            if cell.font.strike:
                style["text-decoration"] = "line-through"
            if cell.font.color and hasattr(cell.font.color, "rgb") and cell.font.color.rgb:
                # Color might be ARGB "FF000000"
                color = cell.font.color.rgb
                if isinstance(color, str) and len(color) == 8:
                    style["color"] = "#" + color[2:]
                elif isinstance(color, str):
                    style["color"] = "#" + color

        if cell.alignment:
            if cell.alignment.horizontal:
                style["text-align"] = cell.alignment.horizontal
            if cell.alignment.vertical:
                style["vertical-align"] = cell.alignment.vertical

        # 渐变填充没有 patternType；只提取既有纯色背景，其他填充仍保留内容及其余样式。
        fill = cell.fill
        if getattr(fill, "patternType", None) == "solid" and fill.fgColor:
            color = fill.fgColor.rgb
            if hasattr(fill.fgColor, "type") and fill.fgColor.type == "rgb" and color:
                if isinstance(color, str) and len(color) == 8:
                    style["background-color"] = "#" + color[2:]
        return style


_DEFAULT_SPARSE_SELECTION_METHODS = {
    name: getattr(SpreadsheetProjector, name)
    for name in (
        "_discover_sheet_regions",
        "_sheet_semantic_predicates",
        "_get_non_empty_cell_positions",
        "_get_merged_cell_lookup",
    )
}
_DEFAULT_MERGED_LOOKUP_METHODS = {
    name: getattr(_MergedCellLookup, name) for name in ("contains_merged_cell", "get_anchor_span", "_contains_interval")
}


__all__ = ["SpreadsheetProjector"]
