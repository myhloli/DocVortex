"""按空间关系检测并物化原生 PDF 公式块。"""

from __future__ import annotations

import re
import statistics
import unicodedata
from dataclasses import dataclass, replace
from contextvars import ContextVar
from functools import wraps
from typing import Any

from ....document.pdf._document import PDFPathInfo
from ....document.pdf.text._contracts import Char
from ....foundation._text import build_tagged_formula_content
from ....schema import BBox
from ...._compute_backend import get_native
from .geometry import (
    _bbox_area,
    _bbox_axis_overlap_ratio,
    _bbox_center_x,
    _bbox_center_y,
    _bbox_distance,
    _bbox_intersects,
    _bbox_overlap_in_first,
    _bbox_overlap_in_smaller,
    _bbox_union,
    _bbox_union_many,
    _clip_bbox,
    _coerce_bbox,
    _expand_bbox,
    _rotate_bbox_to_upright,
    _transform_axis_lines,
)
from .line_layout import (
    _connection_crosses_table,
    _infer_text_lanes,
    _line_effective_height,
    _line_style_scale,
    _line_tight_output_bbox,
    _lines_tight_output_bbox,
)
from .line_merging import _merge_dense_split_visual_row, _join_formula_visual_row, _merge_overlapping_inline_cluster
from .models import _AxisLine, _FormulaAnchor, _LineItem, _PageSource, _TextLane
from .native_text import _sanitize_pdf_control_text
from .text_roles import cyrillic_words, has_prose, prose_residue, publication_text
from .layout_evidence import build_layout_evidence
from .layout_diagnostics import block_glyphs, combined_line_ranges, retain_glyph_members, retain_line_members

# 部分嵌入字体使用私用区字形排印小数点，仅在两组十进制数字之间接受。
_NUMBER_SEPARATOR = r"[.．\-－\ue000-\uf8ff\U000f0000-\U000ffffd\U00100000-\U0010fffd]"
_FORMULA_NUMBER = (
    rf"[(（﹙]\s*(?:(?:[A-Za-z]\s*\.?\s*)?\d+(?:\s*{_NUMBER_SEPARATOR}\s*\d+)*\s*[a-z]?"
    r"|[ivx]{1,4}|[IVX]{1,4}|[Ⅰ-Ⅻⅰ-ⅻ]|\*)\s*[)）﹚]"
)
_FORMULA_NUMBER_SUFFIX_RE = re.compile(rf"^(?:(?P<prefix>.*[\s.…·•—\-]))?(?P<marker>{_FORMULA_NUMBER})$")
_FORMULA_NUMBER_MARKER_RE = re.compile(_FORMULA_NUMBER)
_FORMULA_OPERATOR_CHARS = frozenset("=<>≤≥≠≈∝∈∑∫√±×÷−")
_DISPLAY_ITEM = re.compile(r"^(?:\([a-zivx]+\)|\d+\.(?:\s|$))", re.I)
_ROW_OPERATORS = frozenset("=+−-≈≤≥<>·×→∝,")
_FORMULA_CROP_DELIMITER_RE = re.compile(r"[()\[\]{}]")


_FORMULA_PAGE_MARGIN_RATIO = 0.05
_VECTOR_FORMULA_COMPLEX_SEGMENTS = 8
_VECTOR_FORMULA_MIN_PATHS = 5
_VECTOR_FORMULA_MIN_COMPLEX_PATHS = 5
_VECTOR_FORMULA_MIN_COMPLEX_RATIO = 0.5
_VECTOR_FORMULA_NUMBER_MIN_PATHS = 3
_VECTOR_FORMULA_NUMBER_MAX_PATHS = 6

_FORMULA_TEXT_FEATURES = ContextVar("docvortex_formula_text_features", default=None)


def _formula_scope(function, fresh):
    """页面入口隔离纯文字特征，内部 canonical 重放复用相同不可变字符串的计算。"""

    @wraps(function)
    def scoped(*args, **kwargs):
        """仅缓存纯字符串特征；成员、字体和几何在每个阶段重新读取。"""
        current = _FORMULA_TEXT_FEATURES.get()
        token = _FORMULA_TEXT_FEATURES.set({} if fresh or current is None else current)
        try:
            return function(*args, **kwargs)
        finally:
            _FORMULA_TEXT_FEATURES.reset(token)

    return scoped


def _formula_page_scope(function):
    """独立调用建立页面上下文，处于同页完成阶段时复用纯文字特征。"""
    return _formula_scope(function, False)


def _formula_fresh_page_scope(function):
    """每页最终处理建立独立上下文，完成或异常后立即释放有界特征表。"""
    return _formula_scope(function, True)


def _formula_text_feature(function):
    """只按本次页面输入的普通字符串复用纯特征，文字修改后自然使用新键。"""

    @wraps(function)
    def feature(text):
        """自定义字符串和没有页面上下文的调用仍直接执行参考函数。"""
        cache = _FORMULA_TEXT_FEATURES.get()
        if cache is None or type(text) is not str:
            return function(text)
        key = (function, text)
        if key not in cache:
            if len(cache) >= 4096:
                cache.pop(next(iter(cache)))
            cache[key] = function(text)
        return cache[key]

    return feature


@dataclass(slots=True)
class _VectorPathComponent:
    """保存同栏邻接 Path 形成的矢量组件。"""

    lane_index: int
    path_infos: list[PDFPathInfo]
    bbox: BBox


@dataclass(slots=True)
class _VectorFormulaCandidate:
    """保存已通过主体校验、等待吸收横线和编号的矢量公式。"""

    lane_index: int
    bbox: BBox
    path_source_indices: set[int]
    has_number: bool = False
    text_number: _LineItem | None = None


def _build_vector_formula_blocks(
    source: _PageSource,
    container_blocks: list[dict[str, Any]],
    claimed_line_indices: set[int],
) -> tuple[list[dict[str, Any]], set[int]]:
    """从根层填充 Path 构建空内容公式，并唯一认领可提取的公式编号。"""

    available_lines = [line for line in source.lines if line.angle == 0 and line.source_index not in claimed_line_indices]
    if len(available_lines) < 3 or not source.path_infos:
        return [], set()

    line_geometry = [(line, line.bbox) for line in available_lines]
    effective_heights = [_line_effective_height(line, bbox) for line, bbox in line_geometry]
    median_height = statistics.median(effective_heights) if effective_heights else 0.0
    if median_height <= 0:
        return [], set()
    lanes = [
        lane
        for lane in _infer_text_lanes(line_geometry, source.page_size[0], median_height)
        if not lane.is_span and len(lane.lines) >= 3
    ]
    if not lanes:
        return [], set()

    components = _build_vector_path_components(
        source.path_infos,
        lanes,
        median_height,
    )
    container_bboxes = [bbox for block in container_blocks if (bbox := _coerce_bbox(block.get("bbox"))) is not None]
    inline_sources = {
        id(component): _inline_vector_formula_prose_sources(
            component, lanes[component.lane_index], median_height, container_bboxes
        )
        for component in components
    }
    candidates = [
        _VectorFormulaCandidate(
            lane_index=component.lane_index,
            bbox=component.bbox,
            path_source_indices={item.source_index for item in component.path_infos},
        )
        for component in components
        if inline_sources[id(component)]
        or _is_vector_formula_core(
            component,
            lanes[component.lane_index],
            median_height,
            source.page_size,
            container_bboxes,
        )
    ]
    if not candidates:
        return [], set()

    _attach_vector_formula_rules(candidates, components, median_height)
    _attach_vector_formula_path_numbers(candidates, components, lanes, median_height)
    claimed_number_indices = _attach_vector_formula_text_numbers(
        candidates,
        lanes,
        median_height,
        claimed_line_indices,
    )
    _join_open_vector_equation_rows(candidates, components, available_lines, median_height)

    padding = min(1.5, 0.1 * median_height)
    blocks: list[dict[str, Any]] = []
    for candidate in sorted(candidates, key=lambda item: (item.bbox[1], item.bbox[0])):
        padded_bbox = _clip_bbox(
            (
                candidate.bbox[0] - padding,
                candidate.bbox[1] - padding,
                candidate.bbox[2] + padding,
                candidate.bbox[3] + padding,
            ),
            source.page_size,
        )
        if padded_bbox is None:
            continue
        paths = [path for path in source.path_infos if path.source_index in candidate.path_source_indices]
        math_evidence = candidate.has_number or _vector_has_math_evidence(paths, padded_bbox, available_lines, median_height)
        decoration_shape = _vector_has_decoration_shape(paths)
        edge = (
            _bbox_center_y(padded_bbox) < 0.085 * source.page_size[1]
            or _bbox_center_y(padded_bbox) > 0.90 * source.page_size[1]
        )
        publication_regions = source.publication_bboxes + [line.bbox for line in available_lines if publication_text(line.text)]
        publication = any(
            _bbox_distance(bounds, padded_bbox) <= 8 * median_height
            or _bbox_axis_overlap_ratio(bounds, padded_bbox, axis="y") >= 0.5
            for bounds in publication_regions
        )
        blocks.append(
            {
                "type": "image" if edge and decoration_shape and publication and not math_evidence else "equation",
                "bbox": padded_bbox,
                "angle": 0,
                "content": "",
                "_vector_shape": _vector_shape_signature(paths, padded_bbox),
                "_vector_edge_decoration": edge and decoration_shape and not math_evidence,
            }
        )
        if not blocks[-1]["_vector_edge_decoration"]:
            blocks[-1].pop("_vector_shape")
            blocks[-1].pop("_vector_edge_decoration")
        if source.collect_layout_diagnostics and candidate.text_number is not None:
            retain_line_members(blocks[-1], (candidate.text_number,), enabled=True)
        hosts = {
            index
            for component in components
            if set(path.source_index for path in component.path_infos) <= candidate.path_source_indices
            for index in inline_sources[id(component)]
        }
        if hosts:
            blocks[-1]["_inline_formula_prose_sources"] = hosts
    return blocks, claimed_number_indices


def _inline_vector_formula_prose_sources(component, lane, em, containers) -> set[int]:
    """原生正文两侧留给复杂矢量字形的槽位可保留公式裁图；单字装饰和容器内标签排除。"""
    box, paths = component.bbox, component.path_infos
    width, height = box[2] - box[0], box[3] - box[1]
    if (
        not 0.45 * em <= height <= 1.6 * em
        or width > 0.45 * (lane.right - lane.left)
        or any(_bbox_overlap_in_smaller(box, bounds) >= 0.1 for bounds in containers)
        or any(path.fill_rgba is not None and max(path.fill_rgba[:3]) - min(path.fill_rgba[:3]) > 20 for path in paths)
    ):
        return set()
    complex_paths = [path for path in paths if path.segment_count >= 20]
    scripted = any(
        (
            large.bbox[3] - large.bbox[1] >= 1.4 * (small.bbox[3] - small.bbox[1])
            and abs(_bbox_center_y(large.bbox) - _bbox_center_y(small.bbox)) >= 0.1 * em
            and -0.2 * em <= small.bbox[0] - large.bbox[2] <= 0.5 * em
        )
        or (
            0.3 * em <= min(large.bbox[3] - large.bbox[1], small.bbox[3] - small.bbox[1])
            and max(large.bbox[3] - large.bbox[1], small.bbox[3] - small.bbox[1]) <= 0.6 * em
            and abs(large.bbox[0] - small.bbox[0]) <= 0.15 * em
            and abs(_bbox_center_y(large.bbox) - _bbox_center_y(small.bbox)) >= 0.5 * em
        )
        for large in complex_paths
        for small in complex_paths
        if large is not small
    )
    if not (len(complex_paths) >= 8 and width >= 3 * em or len(complex_paths) >= 2 and width <= 2 * em and scripted):
        return set()
    neighbors = [
        line
        for line, bounds in lane.lines
        if line.angle == 0
        and line.semantic_type is None
        and not line.caption_start
        and line.font_signature is not None
        and 0.85 <= _line_effective_height(line, bounds) / em <= 1.15
        and _bbox_axis_overlap_ratio(bounds, box, axis="y") >= 0.5
        and _bbox_overlap_in_smaller(bounds, box) < 0.1
    ]
    left = [line for line in neighbors if 0 <= box[0] - line.bbox[2] <= 0.8 * em]
    right = [line for line in neighbors if 0 <= line.bbox[0] - box[2] <= 0.8 * em]
    hosts = left + right
    if (
        not hosts
        or len(left) > 1
        or len(right) > 1
        or len(re.findall(r"\b[A-Za-z]{2,}\b", " ".join(line.text for line in hosts))) < 4
    ):
        return set()
    if not left and (
        not right
        or not right[0].text.lstrip().startswith((",", ".", ";", ":", ")"))
        or any(line.bbox[2] < box[0] for line in neighbors)
    ):
        return set()
    if not right and (
        not left or left[0].bbox[2] - left[0].bbox[0] < 0.65 * (lane.right - lane.left) or box[2] < lane.right - em
    ):
        return set()
    return {line.source_index for line in hosts}


def _join_open_vector_equation_rows(candidates, components, text_lines, em) -> None:
    """短左式末尾居中扁平运算字形加紧接长右式确认跨行等式，正文和独立编号阻断合并。"""
    for first in list(candidates):
        if first not in candidates or first.has_number:
            continue
        box = first.bbox
        glyphs = [
            path for component in components for path in component.path_infos if path.source_index in first.path_source_indices
        ]
        if not glyphs or not 8 * em <= box[2] - box[0] <= 15 * em:
            continue
        last = max(glyphs, key=lambda path: path.bbox[2]).bbox
        if (
            not 0.65 * em <= last[2] - last[0] <= 1.2 * em
            or not 0.12 * em <= last[3] - last[1] <= 0.4 * em
            or last[2] - last[0] < 2.5 * (last[3] - last[1])
            or abs(_bbox_center_y(last) - _bbox_center_y(box)) > 0.2 * em
        ):
            continue
        following = [
            second
            for second in candidates
            if second is not first
            and not second.has_number
            and second.lane_index == first.lane_index
            and abs(second.bbox[0] - box[0]) <= 0.5 * em
            and 0 <= second.bbox[1] - box[3] <= 1.3 * em
            and second.bbox[2] - second.bbox[0] >= 3 * (box[2] - box[0])
            and not any(
                box[3] < _bbox_center_y(line.bbox) < second.bbox[1]
                and _bbox_axis_overlap_ratio(line.bbox, second.bbox, axis="x") >= 0.2
                for line in text_lines
            )
        ]
        if len(following) == 1:
            second = following[0]
            first.bbox = _bbox_union(box, second.bbox)
            first.path_source_indices.update(second.path_source_indices)
            candidates.remove(second)


def _vector_shape_signature(paths: list[PDFPathInfo], bbox: BBox) -> tuple:
    """保存与颜色及绝对位置无关的路径结构，避免同位置的不同图形被当成重复装饰。"""
    width, height = max(0.1, bbox[2] - bbox[0]), max(0.1, bbox[3] - bbox[1])
    return tuple(
        sorted(
            (
                path.segment_count,
                path.fill_visible,
                path.stroke_visible,
                round((path.bbox[0] - bbox[0]) / width, 2),
                round((path.bbox[1] - bbox[1]) / height, 2),
                round((path.bbox[2] - bbox[0]) / width, 2),
                round((path.bbox[3] - bbox[1]) / height, 2),
            )
            for path in paths
        )
    )


def _vector_has_decoration_shape(paths: list[PDFPathInfo]) -> bool:
    """混合图案字标或多行等高字标提供装饰形证据；仍须出版上下文或跨页重复且无数学证据。"""
    heights = [p.bbox[3] - p.bbox[1] for p in paths if p.bbox[3] > p.bbox[1]]
    if len(heights) < 5:
        return False
    typical = statistics.median(heights)
    rows: list[list[PDFPathInfo]] = []
    for path in sorted(paths, key=lambda item: _bbox_center_y(item.bbox)):
        if (
            rows
            and abs(_bbox_center_y(path.bbox) - statistics.median(_bbox_center_y(p.bbox) for p in rows[-1])) <= 0.2 * typical
        ):
            rows[-1].append(path)
        else:
            rows.append([path])
    wordmark = 2 <= len(rows) <= 3 and all(len(row) >= 4 for row in rows) and max(heights) <= 1.5 * min(heights)
    small = sorted(heights)[len(heights) // 4]
    large = sorted(heights)[3 * len(heights) // 4]
    overlaps = sum(_bbox_overlap_in_smaller(a.bbox, b.bbox) >= 0.25 for i, a in enumerate(paths) for b in paths[i + 1 :])
    large_paths = [p for p in paths if p.bbox[3] - p.bbox[1] >= large]
    irregular = (
        len(large_paths) >= 3 and max(p.bbox[3] for p in large_paths) - min(p.bbox[3] for p in large_paths) >= 0.6 * large
    )
    return wordmark or small > 0 and large >= 2 * small and (overlaps >= 2 or irregular)


def _vector_has_math_evidence(paths: list[PDFPathInfo], bbox: BBox, lines: list[_LineItem], em: float) -> bool:
    """公式编号、可读数学内容和上下居中的分数结构优先于任何装饰判断。"""
    if any(
        (
            _standalone_formula_number_marker(line.text)
            or _formula_line_has_math_operator(line.text)
            and not _has_sentence_words(line.text)
        )
        and _bbox_distance(line.bbox, bbox) <= 2 * em
        for line in lines
    ):
        return True
    rules = [p.bbox for p in paths if p.bbox[3] - p.bbox[1] <= 0.2 * em and p.bbox[2] - p.bbox[0] >= 0.4 * em]
    for rule in rules:
        neighbors = [p.bbox for p in paths if abs(_bbox_center_x(p.bbox) - _bbox_center_x(rule)) <= 0.25 * (rule[2] - rule[0])]
        if any(0 <= rule[1] - b[3] <= em for b in neighbors) and any(0 <= b[1] - rule[3] <= em for b in neighbors):
            return True
    return False


def classify_repeated_vector_decorations(pages) -> None:
    """跨页同时核对结构签名和归一化几何，只重标缺少数学证据的装饰形候选。"""
    groups = {}
    for index, page in enumerate(pages):
        for block in page.fixed_blocks:
            if not block.get("_vector_edge_decoration") or not block.get("_vector_shape"):
                continue
            bounds = tuple(round(v / page.page_size[i % 2], 2) for i, v in enumerate(block["bbox"]))
            groups.setdefault((block["_vector_shape"], bounds), []).append((index, block))
    for members in groups.values():
        if len({index for index, _ in members}) >= 2:
            for _, block in members:
                block["type"] = "image"


def _build_vector_path_components(
    path_infos: list[PDFPathInfo],
    lanes: list[_TextLane],
    median_height: float,
) -> list[_VectorPathComponent]:
    """按文本栏带筛选矢量字形，并用空间网格生成局部连通组件。"""

    members_by_lane: dict[int, list[PDFPathInfo]] = {}
    for path_info in path_infos:
        if path_info.form_depth != 0 or not path_info.fill_visible or path_info.stroke_visible:
            continue
        lane_index = _assign_vector_path_lane(path_info.bbox, lanes, median_height)
        if lane_index is None:
            continue
        if not _is_vector_formula_path_member(
            path_info.bbox,
            lanes[lane_index],
            median_height,
        ):
            continue
        members_by_lane.setdefault(lane_index, []).append(path_info)

    components: list[_VectorPathComponent] = []
    for lane_index, members in members_by_lane.items():
        components.extend(
            _connect_vector_path_members(
                members,
                lane_index,
                median_height,
            )
        )
    return sorted(
        components,
        key=lambda item: (item.bbox[1], item.bbox[0], item.path_infos[0].source_index),
    )


def _assign_vector_path_lane(
    bbox: BBox,
    lanes: list[_TextLane],
    median_height: float,
) -> int | None:
    """按中心点和水平覆盖率把 Path 唯一分配给一个正文栏带。"""

    center_x = _bbox_center_x(bbox)
    path_width = max(0.1, bbox[2] - bbox[0])
    tolerance = 0.75 * median_height
    matches: list[tuple[float, float, int]] = []
    for lane_index, lane in enumerate(lanes):
        if not lane.left - tolerance <= center_x <= lane.right + tolerance:
            continue
        overlap = max(0.0, min(bbox[2], lane.right) - max(bbox[0], lane.left))
        coverage = overlap / path_width
        lane_center = (lane.left + lane.right) / 2.0
        matches.append((-coverage, abs(center_x - lane_center), lane_index))
    return min(matches)[2] if matches else None


def _is_vector_formula_path_member(
    bbox: BBox,
    lane: _TextLane,
    median_height: float,
) -> bool:
    """保留小字形轮廓和细横线，过滤跨栏或过大的普通矢量对象。"""

    width = bbox[2] - bbox[0]
    height = bbox[3] - bbox[1]
    lane_width = max(0.1, lane.right - lane.left)
    is_glyph = width <= 3.0 * median_height and height <= 3.0 * median_height
    is_formula_rule = height <= 0.2 * median_height and width <= lane_width + median_height
    return is_glyph or is_formula_rule


def _connect_vector_path_members(
    members: list[PDFPathInfo],
    lane_index: int,
    median_height: float,
) -> list[_VectorPathComponent]:
    """用扩张 bbox 的网格邻接和并查集连接同栏 Path，避免全量两两比较。"""

    if not members:
        return []
    ordered = sorted(members, key=lambda item: item.source_index)
    parents = list(range(len(ordered)))

    def find(index: int) -> int:
        """查找并压缩一个 Path 的并查集根节点。"""

        while parents[index] != index:
            parents[index] = parents[parents[index]]
            index = parents[index]
        return index

    def merge(first: int, second: int) -> None:
        """合并两个相交扩张框所属的连通分量。"""

        first_root = find(first)
        second_root = find(second)
        if first_root != second_root:
            parents[second_root] = first_root

    margin = 0.5 * median_height
    cell_size = max(1.0, median_height)
    expanded_bboxes = [_expand_bbox(item.bbox, margin) for item in ordered]
    grid: dict[tuple[int, int], list[int]] = {}
    seen_pairs: set[tuple[int, int]] = set()
    for index, bbox in enumerate(expanded_bboxes):
        start_x = int(bbox[0] // cell_size)
        end_x = int(bbox[2] // cell_size)
        start_y = int(bbox[1] // cell_size)
        end_y = int(bbox[3] // cell_size)
        for cell_x in range(start_x, end_x + 1):
            for cell_y in range(start_y, end_y + 1):
                cell = (cell_x, cell_y)
                for other_index in grid.get(cell, []):
                    pair = (other_index, index)
                    if pair in seen_pairs:
                        continue
                    seen_pairs.add(pair)
                    if _bbox_intersects(bbox, expanded_bboxes[other_index]):
                        merge(index, other_index)
                grid.setdefault(cell, []).append(index)

    grouped: dict[int, list[PDFPathInfo]] = {}
    for index, path_info in enumerate(ordered):
        grouped.setdefault(find(index), []).append(path_info)
    return [
        _VectorPathComponent(
            lane_index=lane_index,
            path_infos=group,
            bbox=_bbox_union_many([item.bbox for item in group]),
        )
        for group in grouped.values()
    ]


def _is_vector_formula_core(
    component: _VectorPathComponent,
    lane: _TextLane,
    median_height: float,
    page_size: tuple[float, float],
    container_bboxes: list[BBox],
) -> bool:
    """按复杂度、尺寸、正文碰撞和容器优先级校验公式主体组件。"""

    path_count = len(component.path_infos)
    complex_count = sum(item.segment_count >= _VECTOR_FORMULA_COMPLEX_SEGMENTS for item in component.path_infos)
    if (
        path_count < _VECTOR_FORMULA_MIN_PATHS
        or complex_count < _VECTOR_FORMULA_MIN_COMPLEX_PATHS
        and not (complex_count >= 4 and _vector_has_math_evidence(component.path_infos, component.bbox, [], median_height))
        or complex_count / path_count < _VECTOR_FORMULA_MIN_COMPLEX_RATIO
    ):
        return False

    bbox = component.bbox
    width = bbox[2] - bbox[0]
    height = bbox[3] - bbox[1]
    if not (width >= 2.5 * median_height and 0.6 * median_height <= height <= 8.0 * median_height and width >= 1.4 * height):
        return False
    if _is_formula_component_in_page_margin(bbox, page_size[1]):
        return False
    if any(_bbox_overlap_in_smaller(bbox, container_bbox) >= 0.5 for container_bbox in container_bboxes):
        return False
    return not any(_vector_formula_collides_with_text(bbox, line, line_bbox, median_height) for line, line_bbox in lane.lines)


def _is_formula_component_in_page_margin(bbox: BBox, page_height: float) -> bool:
    """仅当公式组件完全落在页面顶部或底部边缘带时排除。"""

    margin = _FORMULA_PAGE_MARGIN_RATIO * page_height
    return bbox[3] <= margin or bbox[1] >= page_height - margin


def _vector_formula_collides_with_text(
    formula_bbox: BBox,
    line: _LineItem,
    line_bbox: BBox,
    median_height: float,
) -> bool:
    """排除覆盖正文或紧贴正文同行的 Path 组件，独立公式编号除外。"""

    if _standalone_formula_number_marker(line.text) is not None:
        return False
    if _bbox_overlap_in_first(formula_bbox, line_bbox) >= 0.2:
        return True
    horizontal_gap = max(
        formula_bbox[0] - line_bbox[2],
        line_bbox[0] - formula_bbox[2],
        0.0,
    )
    return _bbox_axis_overlap_ratio(formula_bbox, line_bbox, axis="y") >= 0.5 and horizontal_gap <= median_height


def _attach_vector_formula_rules(
    candidates: list[_VectorFormulaCandidate],
    components: list[_VectorPathComponent],
    median_height: float,
) -> None:
    """把靠近公式主体且横向覆盖充分的孤立细横线唯一并入主体。"""

    used_sources = {source_index for candidate in candidates for source_index in candidate.path_source_indices}
    for component in components:
        component_sources = {item.source_index for item in component.path_infos}
        if component_sources & used_sources or not all(
            item.bbox[3] - item.bbox[1] <= 0.2 * median_height for item in component.path_infos
        ):
            continue
        matches = [
            (
                _bbox_distance(candidate.bbox, component.bbox),
                abs(_bbox_center_y(candidate.bbox) - _bbox_center_y(component.bbox)),
                candidate_index,
            )
            for candidate_index, candidate in enumerate(candidates)
            if candidate.lane_index == component.lane_index
            and _bbox_distance(candidate.bbox, component.bbox) <= 0.5 * median_height
            and _bbox_axis_overlap_ratio(candidate.bbox, component.bbox, axis="x") >= 0.5
        ]
        if not matches:
            continue
        candidate = candidates[min(matches)[2]]
        candidate.bbox = _bbox_union(candidate.bbox, component.bbox)
        candidate.path_source_indices.update(component_sources)
        used_sources.update(component_sources)


def _attach_vector_formula_path_numbers(
    candidates: list[_VectorFormulaCandidate],
    components: list[_VectorPathComponent],
    lanes: list[_TextLane],
    median_height: float,
) -> None:
    """把栏右缘的小型复杂 Path 组件作为公式编号并入唯一主体。"""

    used_sources = {source_index for candidate in candidates for source_index in candidate.path_source_indices}
    for component in components:
        component_sources = {item.source_index for item in component.path_infos}
        local_number = _is_local_vector_number(component, median_height)
        if component_sources & used_sources or not (
            local_number
            or _is_vector_formula_number_component(
                component,
                lanes[component.lane_index],
                median_height,
            )
        ):
            continue
        matches = _vector_formula_number_matches(
            component.bbox,
            component.lane_index,
            candidates,
            median_height,
        )
        if not matches:
            continue
        if local_number and not _is_vector_formula_number_component(component, lanes[component.lane_index], median_height):
            matches = [match for match in matches if match[2] <= 4]
            if not matches:
                continue
        candidate = candidates[min(matches)[3]]
        candidate.bbox = _bbox_union(candidate.bbox, component.bbox)
        candidate.path_source_indices.update(component_sources)
        candidate.has_number = True
        used_sources.update(component_sources)


def _is_local_vector_number(component: _VectorPathComponent, em: float) -> bool:
    """独立小组件两端同尺度的狭长轮廓提供括号编号证据，允许编号紧随短公式而不在栏右缘。"""
    paths = sorted(component.path_infos, key=lambda path: path.bbox[0])
    if not 3 <= len(paths) <= 6 or not all(path.segment_count >= _VECTOR_FORMULA_COMPLEX_SEGMENTS for path in paths):
        return False
    first, last = paths[0].bbox, paths[-1].bbox
    return (
        0.5 * em <= component.bbox[2] - component.bbox[0] <= 2 * em
        and 0.6 * em <= component.bbox[3] - component.bbox[1] <= 1.5 * em
        and all(bounds[3] - bounds[1] >= 2.5 * (bounds[2] - bounds[0]) for bounds in (first, last))
        and abs(first[1] - last[1]) <= 0.15 * em
        and abs(first[3] - last[3]) <= 0.15 * em
        and abs(first[2] - first[0] - (last[2] - last[0])) <= 0.15 * em
    )


def _is_vector_formula_number_component(
    component: _VectorPathComponent,
    lane: _TextLane,
    median_height: float,
) -> bool:
    """识别位于栏右缘、尺寸接近正文行高的全复杂路径编号组件。"""

    path_count = len(component.path_infos)
    bbox = component.bbox
    width = bbox[2] - bbox[0]
    height = bbox[3] - bbox[1]
    return (
        _VECTOR_FORMULA_NUMBER_MIN_PATHS <= path_count <= _VECTOR_FORMULA_NUMBER_MAX_PATHS
        and all(item.segment_count >= _VECTOR_FORMULA_COMPLEX_SEGMENTS for item in component.path_infos)
        and 0.5 * median_height <= width <= 2.0 * median_height
        and 0.6 * median_height <= height <= 1.4 * median_height
        and abs(lane.right - bbox[2]) <= 1.5 * median_height
    )


def _vector_formula_number_matches(
    number_bbox: BBox,
    lane_index: int,
    candidates: list[_VectorFormulaCandidate],
    median_height: float,
    *,
    allow_left: bool = False,
) -> list[tuple[float, float, float, int]]:
    """返回编号可关联的公式主体及稳定排序分值。"""

    matches: list[tuple[float, float, float, int]] = []
    for candidate_index, candidate in enumerate(candidates):
        if candidate.has_number or candidate.lane_index != lane_index:
            continue
        vertical_overlap = _bbox_axis_overlap_ratio(candidate.bbox, number_bbox, axis="y")
        left_number = (
            allow_left and number_bbox[2] <= candidate.bbox[0] and candidate.bbox[0] - number_bbox[2] <= 3 * median_height
        )
        if (number_bbox[0] < candidate.bbox[2] and not left_number) or vertical_overlap < 0.6:
            continue
        center_distance = abs(_bbox_center_y(candidate.bbox) - _bbox_center_y(number_bbox))
        horizontal_gap = candidate.bbox[0] - number_bbox[2] if left_number else max(0.0, number_bbox[0] - candidate.bbox[2])
        matches.append((-vertical_overlap, center_distance, horizontal_gap / max(0.1, median_height), candidate_index))
    return matches


def _attach_vector_formula_text_numbers(
    candidates: list[_VectorFormulaCandidate],
    lanes: list[_TextLane],
    median_height: float,
    claimed_line_indices: set[int],
) -> set[int]:
    """关联可提取的独立公式编号并认领其文本身份，防止重复输出。"""

    claimed: set[int] = set()
    for lane_index, lane in enumerate(lanes):
        for line, bbox in sorted(lane.lines, key=lambda item: (item[1][1], item[1][0])):
            if line.source_index in claimed_line_indices or not _FORMULA_NUMBER_MARKER_RE.fullmatch(line.text.strip()):
                continue
            width = bbox[2] - bbox[0]
            height = bbox[3] - bbox[1]
            at_right = (
                0.5 * median_height <= width <= 2.0 * median_height
                and 0.6 * median_height <= height <= 1.4 * median_height
                and abs(lane.right - bbox[2]) <= 1.5 * median_height
            )
            at_left = (
                0.5 * median_height <= width <= 4.0 * median_height
                and 0.6 * median_height <= height <= 1.4 * median_height
                and abs(lane.left - bbox[0]) <= 1.5 * median_height
                and line.semantic_type is None
            )
            if not (at_right or at_left):
                continue
            matches = _vector_formula_number_matches(
                bbox,
                lane_index,
                candidates,
                median_height,
                allow_left=at_left,
            )
            if at_left and not at_right:
                # 左侧近编号只能有一个同栏、同高度的数学主体，防止普通条目误绑相邻公式。
                matches = [match for match in matches if candidates[match[3]].bbox[0] >= bbox[2]]
                if len(matches) != 1:
                    continue
            if not matches:
                continue
            candidate = candidates[min(matches)[3]]
            candidate.bbox = _bbox_union(candidate.bbox, bbox)
            candidate.has_number = True
            claimed.add(line.source_index)
            candidate.text_number = line
    return claimed


@_formula_text_feature
def _standalone_formula_number_marker(text: str) -> str | None:
    """仅接受整行由圆括号公式编号构成的文本，不接纳带正文前缀的后缀。"""

    parts = _split_trailing_formula_number(text)
    if parts is None:
        return None
    prefix, marker = parts
    return marker if not prefix else None


_PIECEWISE_CONDITION = re.compile(r"(?:otherwise|else|if|for|where)(?:[.,]?|\s+.{1,42})$", re.I)


def _piecewise_condition_members(lines):
    """释放字形前，用高左括号、另一分支和同行的逗号定位分段函数条件词。"""
    conditions = [
        line
        for line in lines
        if not line.angle and len(line.text.strip()) <= 48 and _PIECEWISE_CONDITION.fullmatch(line.text.strip())
    ]
    evidence = {}
    for word in conditions:
        first = next((c for c in word.chars if c["char"].strip()), None)
        if not first or not first.get("origin"):
            continue
        x, baseline = first["origin"]
        em = _line_effective_height(word, word.bbox)
        # 另一支须在相同条件列起始，避免将邻段句首或下一公式解释为条件。
        peers = [
            other
            for other in lines
            if other is not word
            and not other.angle
            and re.match(r"(?:if|for|where|else|otherwise)\b", other.text.strip())
            and abs(other.bbox[0] - x) <= 0.5 * em
            and 0.7 * em < abs(_bbox_center_y(other.bbox) - _bbox_center_y(word.bbox)) <= 4 * em
        ]
        if not peers:
            continue
        braces = [
            (line, box)
            for line in lines
            if not line.angle and line.bbox[0] < x
            for char in line.chars
            if (box := char.get("tight_bbox"))
            and (
                char["char"] in {"{", "(", "[", "⎨", "⎧"}
                or (
                    box[3] - box[1] >= max(2.2 * em, 2 * (box[2] - box[0]))
                    and any(
                        not lhs.angle
                        and lhs.text.rstrip().endswith("=")
                        and 0 <= box[0] - lhs.bbox[2] <= 1.5 * em
                        and box[1] <= _bbox_center_y(lhs.bbox) <= box[3]
                        for lhs in lines
                    )
                )
            )
            and box[3] - box[1] >= 1.8 * em
            and box[2] < x
            and box[1] <= baseline <= box[3]
            and any(box[1] <= _bbox_center_y(peer.bbox) <= box[3] for peer in peers)
        ]
        for brace, box in sorted(braces, key=lambda item: -item[1][2]):
            endings = [
                (line, char)
                for line in lines
                if not line.angle and line.bbox[0] < x
                for char in line.chars
                if char["char"] == ","
                and char.get("origin")
                and box[2] <= char["origin"][0] < x
                and abs(char["origin"][1] - baseline) <= 0.15 * em
            ]
            if len(endings) == 1:
                branch, comma = endings[0]
                tail = "".join(
                    c["char"]
                    for c in branch.chars
                    if c.get("origin")
                    and abs(c["origin"][1] - baseline) <= 0.15 * em
                    and box[2] <= c["origin"][0] <= comma["origin"][0]
                ).strip()
                if len(tail) >= 2:
                    evidence[word.source_index] = brace.source_index, branch.source_index, tail
                    break
    return evidence or None


def _capture_formula_crop_ink(lines: list[_LineItem]) -> dict[int, tuple[str, BBox, bool]] | None:
    """在释放字符前，仅为有异常定界符的页面保存可验证的行墨迹。"""
    inflated = set()
    for line in lines:
        if line.angle or not _FORMULA_CROP_DELIMITER_RE.search(line.text):
            continue
        for char in line.chars:
            if char.get("char") not in {"(", ")", "[", "]", "{", "}"} or char.get("is_generated"):
                continue
            tight = _coerce_bbox(char.get("tight_bbox"))
            loose = _coerce_bbox(char.get("loose_bbox") or char.get("bbox"))
            if tight and loose and 2 * (tight[3] - tight[1]) <= loose[3] - loose[1]:
                inflated.add(line.source_index)
                break
    if not inflated:
        return None

    evidence = {}
    for line in lines:
        if line.angle:
            continue
        boxes = [
            _coerce_bbox(char.get("tight_bbox"))
            for char in line.chars
            if char.get("char", "").strip() and not char.get("is_generated")
        ]
        if boxes and None not in boxes:
            evidence[line.source_index] = (line.text, _bbox_union_many(boxes), line.source_index in inflated)
    return evidence


def _tighten_spatial_formula_crop(
    block: dict[str, Any],
    members: list[tuple[_LineItem, BBox]],
    anchor_line: _LineItem,
    crop_ink: dict[int, tuple[str, BBox, bool]],
) -> None:
    """仅在无编号空间公式的松框吞入邻行正文时收紧纵向裁图。"""
    if anchor_line.angle or _split_trailing_formula_number(anchor_line.text):
        return
    ids = {line.source_index for line, _bbox in members}
    if not any(crop_ink.get(index, (None, None, False))[2] for index in ids):
        return
    ink = []
    for line, _bbox in members:
        evidence = crop_ink.get(line.source_index)
        if evidence is None or evidence[0] != line.text or _standalone_formula_number_marker(line.text):
            return
        ink.append(evidence[1])
    old = block.get("_tight_output_bbox", block["bbox"])
    top = max(old[1], min(box[1] for box in ink) - 0.75)
    bottom = min(old[3], max(box[3] for box in ink) + 0.75)
    if not old[1] <= top < bottom <= old[3]:
        return
    for index, (text, box, _) in crop_ink.items():
        if index in ids or min(old[2], box[2]) - max(old[0], box[0]) < 0.15 * (old[2] - old[0]):
            continue
        cut = max(min(top, box[3]) - max(old[1], box[1]), min(old[3], box[3]) - max(bottom, box[1]))
        if cut >= 0.4 * (box[3] - box[1]) and _has_sentence_words(text):
            block["_tight_output_bbox"] = (old[0], top, old[2], bottom)
            return


def _exclude_numbered_formula_prose_edges(members, anchor, em):
    """右侧编号带只保留实际算式；左上方独立冒号引句、左下方另起的编号标题归还正文。"""
    math = [
        line.ink_bbox or box for line, box in members if line is not anchor and "=" in unicodedata.normalize("NFKC", line.text)
    ]
    if not math:
        return members
    axis = _bbox_union_many(math)
    kept = []
    for line, box in members:
        ink = line.ink_bbox or box
        text = unicodedata.normalize("NFKC", line.text.strip())
        lead = text.endswith(":") and ink[2] < axis[0] and ink[3] <= axis[1] - 0.6 * em
        heading = re.fullmatch(r"\d{1,2}[^\w\s]\s*[\u3400-\u9fff]{2,12}", text) and ink[1] >= axis[3] + 0.4 * em
        if line is not anchor and ink[0] < axis[0] - em and re.search(r"[\u3400-\u9fff]", text) and (lead or heading):
            continue
        kept.append((line, box))
    return kept


def _isolated_display_above_inline_fraction(members, hosts):
    """正文夹住下方分式时，从误连的成员中保留有独立墨迹带的完整上行等式。"""
    host_top = min((host.ink_bbox or host.bbox)[1] for host in hosts)
    upper = min(members, key=lambda line: (line.ink_bbox or line.bbox)[1])
    box = upper.ink_bbox or upper.bbox
    if "=" not in unicodedata.normalize("NFKC", upper.text) or box[3] >= host_top - 0.5 * _line_effective_height(
        upper, upper.bbox
    ):
        return None
    rest = _bbox_union_many([line.ink_bbox or line.bbox for line in members if line is not upper])
    if box[3] >= rest[1]:
        return None
    if any(host.bbox[2] <= rest[0] + 2 for host in hosts) and any(host.bbox[0] >= rest[2] - 2 for host in hosts):
        return upper
    return None


@_formula_page_scope
def _build_formula_like_blocks(
    lines: list[_LineItem],
    table_bboxes: list[BBox],
    page_size: tuple[float, float],
    *,
    drawing_lines: list[_AxisLine] | None = None,
    crop_ink: dict[int, tuple[str, BBox, bool]] | None = None,
    piecewise_conditions: dict[int, tuple[int, int, str]] | None = None,
    terminal_rows=None,
    visual_bboxes=(),
) -> tuple[list[dict[str, Any]], list[_LineItem]]:
    """仅依据栏带、右侧短锚点和空间连通关系聚合公式状区域。"""

    blocks, claimed_source_indices = _build_split_visual_row_formula_blocks(
        lines,
        table_bboxes,
        page_size,
    )
    paragraph_lines: list[_LineItem] = []
    for angle in sorted({line.angle for line in lines}):
        angle_geometry = [
            (line, _rotate_bbox_to_upright(line.bbox, page_size, angle))
            for line in lines
            if line.angle == angle and line.source_index not in claimed_source_indices
        ]
        if len(angle_geometry) < 2:
            continue
        effective_heights = [_line_effective_height(line, bbox) for line, bbox in angle_geometry]
        median_height = statistics.median(effective_heights) if effective_heights else 1.0
        local_page_width = page_size[1] if angle in {90, 270} else page_size[0]
        local_page_height = page_size[0] if angle in {90, 270} else page_size[1]
        local_horizontal_rules = [
            rule.bbox
            for rule in _transform_axis_lines(
                drawing_lines or [],
                page_size,
                angle,
            )
            if rule.orientation == "horizontal"
        ]
        lanes = _infer_text_lanes(angle_geometry, local_page_width, median_height)
        for lane in lanes:
            if lane.is_span:
                continue
            lane.lines.sort(key=lambda item: (item[1][1], item[1][0], item[0].source_index))
            dominant_body_font = _infer_formula_body_font(
                lane,
                median_height,
            )
            for line, bbox in list(lane.lines):
                if not _is_single_line_numbered_formula(
                    (line, bbox),
                    lane,
                    median_height,
                ):
                    continue
                members = _expand_single_line_numbered_formula_members(
                    (line, bbox),
                    lane,
                    claimed_source_indices,
                    table_bboxes,
                    dominant_body_font,
                    median_height,
                )
                block = _formula_members_to_block(
                    members,
                    page_size,
                    angle,
                    include_member_ids=True,
                    anchor_source_index=line.source_index,
                )
                if block is None:
                    continue
                blocks.append(block)
                claimed_source_indices.update(member_line.source_index for member_line, _member_bbox in members)
            lane.lines = [item for item in lane.lines if item[0].source_index not in claimed_source_indices]
            for line, bbox in list(lane.lines):
                if (
                    (
                        line.compact_formula_cluster
                        and not _compact_cluster_has_nearby_number_anchor(
                            (line, bbox),
                            lane,
                            median_height,
                        )
                        and _is_isolated_compact_formula_cluster(
                            (line, bbox),
                            lane,
                            median_height,
                        )
                    )
                    or _is_isolated_unnumbered_formula_line(
                        (line, bbox),
                        lane,
                        median_height,
                        dominant_body_font,
                    )
                ) and not _is_formula_component_in_page_margin(
                    bbox,
                    local_page_height,
                ):
                    content = _sanitize_pdf_control_text(
                        line.text,
                        preserve_newlines=False,
                    ).strip()
                    if not content:
                        continue
                    block = {
                        "type": "equation",
                        "bbox": line.bbox,
                        "angle": angle,
                        "content": content,
                        "_formula_members": [line.source_index],
                    }
                    tight_output_bbox = _line_tight_output_bbox(
                        line,
                        page_size,
                    )
                    if tight_output_bbox is not None:
                        block["_tight_output_bbox"] = tight_output_bbox
                    blocks.append(block)
                    claimed_source_indices.add(line.source_index)
            lane.lines = [item for item in lane.lines if item[0].source_index not in claimed_source_indices]
            if len(lane.lines) < 2:
                continue
            anchors = _find_formula_spatial_anchors(
                lane,
                median_height,
                dominant_body_font,
            )
            if not anchors:
                continue
            anchor_centers = [_bbox_center_y(anchor.bbox) for anchor in anchors]
            lane_top = min(bbox[1] for _line, bbox in lane.lines)
            lane_bottom = max(bbox[3] for _line, bbox in lane.lines)
            for anchor_index, anchor in enumerate(anchors):
                anchor_line = anchor.line
                if anchor_line.source_index in claimed_source_indices or anchor_line.reference_start is not None:
                    continue
                band_top = lane_top
                band_bottom = lane_bottom
                if anchor_index > 0:
                    band_top = max(
                        band_top,
                        (anchor_centers[anchor_index - 1] + anchor_centers[anchor_index]) / 2.0,
                    )
                if anchor_index + 1 < len(anchors):
                    band_bottom = min(
                        band_bottom,
                        (anchor_centers[anchor_index] + anchor_centers[anchor_index + 1]) / 2.0,
                    )
                members = _grow_formula_spatial_component(
                    lane,
                    anchor,
                    band_top,
                    band_bottom,
                    claimed_source_indices,
                    table_bboxes,
                    dominant_body_font,
                    median_height,
                )
                if _standalone_formula_number_marker(anchor_line.text) and any(c.isspace() for c in anchor_line.text.strip()):
                    # 右缘序号不能越过上下正文；按墨迹而非字体框确定分数线两侧的成员。
                    anchor_box = anchor_line.ink_bbox or anchor_line.bbox
                    blockers = [box for line, box in members if _substantial_formula_prose(line.text)]
                    if blockers and not angle:
                        top = max((box[3] for box in blockers if box[3] < anchor_box[1]), default=None)
                        bottom = min((box[1] for box in blockers if box[1] > anchor_box[3]), default=None)
                        if top is not None and bottom is not None:
                            members = [(line, box) for line, box in members if top <= _bbox_center_y(box) <= bottom]
                if not angle and _standalone_formula_number_marker(anchor_line.text):
                    members = _exclude_numbered_formula_prose_edges(members, anchor_line, median_height)
                has_isolated_numbered_fraction = _formula_component_has_isolated_numbered_fraction(
                    members,
                    lane,
                    median_height,
                    local_horizontal_rules,
                )
                if (
                    _formula_component_has_left_prose(
                        members,
                        lane,
                        median_height,
                    )
                    and not has_isolated_numbered_fraction
                ):
                    for member_line, _member_bbox in members:
                        member_line.paragraph_formula_context = True
                    if _fragmented_left_prose(members, lane, median_height):
                        paragraph_lines.append(_merge_paragraph_formula_members(members, page_size, median_height))
                        claimed_source_indices.update(line.source_index for line, _bbox in members)
                    continue
                if len(members) < 2:
                    continue
                if (
                    len(members) == 2
                    and _bbox_axis_overlap_ratio(
                        members[0][1],
                        members[1][1],
                        axis="y",
                    )
                    < 0.2
                    and not any(
                        _is_wide_tagged_formula_member(
                            anchor_line,
                            member_line,
                            member_bbox,
                            max(0.1, lane.right - lane.left),
                        )
                        for member_line, member_bbox in members
                        if member_line is not anchor_line
                    )
                ):
                    continue
                component_bbox = _bbox_union_many([member_bbox for _member_line, member_bbox in members])
                # 普通文字的重印可把首尾拆成两个空间锚点，须有本区分数线或数学符号才作公式。
                if all(re.fullmatch(r"[\u3400-\u9fff\s]+", member.text) for member, _ in members) and not any(
                    _bbox_intersects(rule, component_bbox) for rule in local_horizontal_rules
                ):
                    continue
                if _is_formula_component_in_page_margin(
                    component_bbox,
                    local_page_height,
                ):
                    continue
                block = _formula_members_to_block(
                    members,
                    page_size,
                    angle,
                    include_member_ids=True,
                    anchor_source_index=anchor_line.source_index,
                )
                if block is None:
                    continue
                if crop_ink:
                    _tighten_spatial_formula_crop(block, members, anchor_line, crop_ink)
                # 多行空间锚点只能认领自己的成员；独立字行纵贯多个基线时不可整块裁出。
                tight = block.get("_tight_output_bbox", block["bbox"])
                if not angle and tight[3] - tight[1] > 3 * median_height and not has_isolated_numbered_fraction:
                    member_ids = set(block["_formula_members"])
                    enclosed = [
                        other.ink_bbox or other.bbox
                        for other in lines
                        if other.angle == angle
                        and other.source_index not in member_ids
                        and (other.ink_bbox or other.bbox)[2] - (other.ink_bbox or other.bbox)[0] >= 3 * median_height
                        and _bbox_overlap_in_first(other.ink_bbox or other.bbox, tight) >= 0.8
                    ]
                    if any(
                        abs(_bbox_center_y(a) - _bbox_center_y(b)) > 2 * median_height
                        and _bbox_axis_overlap_ratio(a, b, axis="x") >= 0.45
                        for i, a in enumerate(enclosed)
                        for b in enclosed[i + 1 :]
                    ):
                        continue
                blocks.append(block)
                claimed_source_indices.update(line.source_index for line, _bbox in members)

    recovered, recovered_indices = _build_mixed_body_display_formulas(
        [line for line in lines if line.source_index not in claimed_source_indices],
        table_bboxes,
        page_size,
    )
    blocks.extend(recovered)
    claimed_source_indices.update(recovered_indices)
    # 两次紧邻的连通重放不改写字符、字体或原生变量证据，同次页面输入只求值一次。
    detached_prose_flags = {id(line): _detached_math_line_has_prose(line) for line in lines}
    detached_blocks, detached_sources = _recover_detached_display_components(
        [line for line in lines if line.source_index not in claimed_source_indices],
        table_bboxes,
        page_size,
        _prose_flags=detached_prose_flags,
    )
    blocks.extend(detached_blocks)
    claimed_source_indices.update(detached_sources)
    # 完整二维带只替换缺失成员或重复切割；已有完整公式保留原编号和成员序列。
    whole_blocks, _whole_sources = _recover_detached_display_components(
        lines,
        table_bboxes,
        page_size,
        drawing_lines=drawing_lines,
        visual_bboxes=visual_bboxes,
        _prose_flags=detached_prose_flags,
    )
    accepted_wholes = set()
    for whole in whole_blocks:
        members = set(whole.get("_formula_members", []))
        intersecting = [block for block in blocks if members.intersection(block.get("_formula_members", []))]
        previous_members = {index for block in intersecting for index in block.get("_formula_members", [])}
        if sum("\\tag{" in block["content"] for block in intersecting) > 1:
            continue
        if len(intersecting) == 1 and members <= previous_members:
            continue
        if any(not set(block.get("_formula_members", [])) <= members for block in intersecting):
            continue
        if _new_formula_block_collision(whole.get("_tight_output_bbox", whole["bbox"]), intersecting, blocks, 0.25):
            continue
        blocks = [block for block in blocks if block not in intersecting]
        blocks.append(whole)
        accepted_wholes.add(id(whole))
        claimed_source_indices.update(members)
    # 小公式同样检查正文宿主，避免回填时把连续段落拆成独立裁图。
    retained = []
    for block in blocks:
        member_ids = set(block.get("_formula_members", []))
        bbox = block.get("_tight_output_bbox", block["bbox"])
        hosts = [
            line
            for line in lines
            if line.source_index not in member_ids
            and not (
                piecewise_conditions
                and line.source_index in piecewise_conditions
                and set(piecewise_conditions[line.source_index][:2]) <= member_ids
            )
            and line.angle == block.get("angle", 0)
            and _has_sentence_words(line.text)
            and not re.fullmatch(r"(?:and|or|where|which implies)", line.text.strip(), re.I)
            and line.source_index not in claimed_source_indices
            and line.ink_bbox is not None
            and _bbox_axis_overlap_ratio(bbox, line.ink_bbox or line.bbox, axis="y") >= 0.25
            and max(0.0, bbox[0] - line.bbox[2], line.bbox[0] - bbox[2]) <= 3 * _line_effective_height(line, line.bbox)
        ]
        if hosts and len(member_ids) > 1:
            # 位于正文基线上方的独立括注是上一印刷行的组成部分，正文不能认领整个双行图式。
            annotations = [
                line.ink_bbox or line.bbox
                for line in lines
                if line.source_index in member_ids
                and re.fullmatch(r"(?:[−－-]?\d+\s+)?[(（][A-Za-zＡ-Ｚａ-ｚ]{1,3}[)）]", line.text.strip())
            ]
            hosts = [
                host
                for host in hosts
                if not any(
                    box[3] < (host.ink_bbox or host.bbox)[1] and bbox[0] <= _bbox_center_x(box) <= bbox[2]
                    for box in annotations
                )
            ]
        if member_ids and hosts and "\\tag{" not in block["content"] and not block.get("_spatial_display_band"):
            if len(member_ids) > 1:
                members = [line for line in lines if line.source_index in member_ids]
                display_line = _isolated_display_above_inline_fraction(members, hosts)
                if display_line is not None:
                    display = _formula_members_to_block(
                        [(display_line, display_line.ink_bbox or display_line.bbox)],
                        page_size,
                        display_line.angle,
                        anchor_source_index=display_line.source_index,
                        include_member_ids=True,
                    )
                    if display:
                        retained.append(display)
                        member_ids.remove(display_line.source_index)
            claimed_source_indices.difference_update(member_ids)
            # 横跨两条独立宿主行的成员仍回到正文，但不能作为一个自然段的传递合并种子。
            shared_row = max((host.ink_bbox or host.bbox)[1] for host in hosts) < min(
                (host.ink_bbox or host.bbox)[3] for host in hosts
            )
            aligned_hosts = max(host.bbox[0] for host in hosts) - min(host.bbox[0] for host in hosts) <= _line_effective_height(
                hosts[0], hosts[0].bbox
            )
            crosses_hosts = (
                not shared_row
                and aligned_hosts
                and any(
                    all(
                        _bbox_axis_overlap_ratio(line.ink_bbox or line.bbox, host.ink_bbox or host.bbox, axis="y") >= 0.5
                        for host in hosts
                    )
                    for line in lines
                    if line.source_index in member_ids
                )
            )
            for line in lines:
                if line.source_index in member_ids:
                    line.paragraph_formula_context = not crosses_hosts
                    line.formula_candidate_only = False
                    line.compact_formula_cluster = False
        else:
            retained.append(block)
    blocks = retained
    anchored_blocks, anchored_sources = _recover_number_anchored_inline_display(
        [line for line in lines if line.source_index not in claimed_source_indices],
        table_bboxes,
        page_size,
    )
    blocks.extend(anchored_blocks)
    claimed_source_indices.update(anchored_sources)
    em = statistics.median(_line_effective_height(line, line.bbox) for line in lines) if lines else 10.0
    for block in blocks:
        core = block.get("_tight_output_bbox", block["bbox"])
        for line in lines:
            if line.source_index in claimed_source_indices or line.ink_bbox is None:
                continue
            text = line.text.strip()
            ink = line.ink_bbox
            if (
                len(text) > 20
                or _has_sentence_words(text)
                or not (len(text) <= 2 or _formula_line_has_math_operator(text))
                or not core[0] <= _bbox_center_x(ink) <= core[2]
                or _bbox_distance(core, ink) > 0.7 * em
            ):
                continue
            if any(
                other.source_index != line.source_index
                and _has_sentence_words(other.text)
                and _bbox_axis_overlap_ratio(ink, other.ink_bbox or other.bbox, axis="y") >= 0.4
                and _bbox_distance(ink, other.ink_bbox or other.bbox) <= em
                for other in lines
            ):
                continue
            expanded = _bbox_union(core, ink)
            if id(block) in accepted_wholes and _new_formula_block_collision(expanded, [block], blocks, 0.25):
                continue
            block["bbox"] = _bbox_union(block["bbox"], line.bbox)
            block["_tight_output_bbox"] = expanded
            block["content"] += "\n" + text
            block.setdefault("_formula_members", []).append(line.source_index)
            retain_line_members(block, [line], enabled=bool(line.layout_glyph_ranges))
            claimed_source_indices.add(line.source_index)
    _recover_fraction_chains(lines, blocks, claimed_source_indices, drawing_lines, [*table_bboxes, *visual_bboxes], page_size)
    bands, _ = _build_spatial_numbered_bands(lines, table_bboxes, page_size, drawing_lines or [])
    recovered_band_ids = set()
    for band in bands:
        bbox = band.get("_tight_output_bbox", band["bbox"])
        overlaps = [
            block for block in blocks if _bbox_overlap_in_smaller(bbox, block.get("_tight_output_bbox", block["bbox"])) >= 0.5
        ]
        if _keep_enclosing_formula(band, bbox, overlaps):
            continue
        # 只补齐缺失成员，既有完整公式的内容、裁图和顺序保持原结果。
        ids = set(band["_formula_members"]).union(*(block.get("_formula_members", []) for block in overlaps))
        members = [(line, line.ink_bbox or line.bbox) for line in lines if line.source_index in ids]
        if not members:
            continue
        merged = _formula_members_to_block(
            members, page_size, 0, anchor_source_index=band["_formula_members"][-1], include_member_ids=True
        )
        if merged:
            blocks = [block for block in blocks if not any(block is old for old in overlaps)]
            blocks.append(merged)
            claimed_source_indices.update(ids)
            recovered_band_ids.update(ids)
    _attach_formula_domain_suffixes(blocks, lines, claimed_source_indices, table_bboxes, page_size)
    if piecewise_conditions:
        for line in lines:
            if line.source_index in claimed_source_indices or line.source_index not in piecewise_conditions:
                continue
            brace, branch, tail = piecewise_conditions[line.source_index]
            for block in blocks:
                if {brace, branch}.issubset(block.get("_formula_members", ())) and block["content"].count(tail) == 1:
                    bounds = _bbox_union(block.get("_tight_output_bbox", block["bbox"]), line.ink_bbox or line.bbox)
                    if _new_formula_block_collision(bounds, (block,), blocks, 0.01, check_growth=True):
                        if not _claim_matching_branch_condition(block, line, tail, blocks, lines, bounds):
                            continue
                    before, after = block["content"].split(tail, 1)
                    separator = "\n" if after and not after[0].isspace() and not after.startswith("\\tag{") else ""
                    block["content"] = before + tail + " " + line.text.strip() + separator + after
                    block["bbox"] = _bbox_union(block["bbox"], line.bbox)
                    if "_tight_output_bbox" in block:
                        block["_tight_output_bbox"] = _bbox_union(block["_tight_output_bbox"], line.ink_bbox or line.bbox)
                    retain_line_members(block, [line], enabled=bool(line.layout_glyph_ranges))
                    block["_formula_members"].append(line.source_index)
                    claimed_source_indices.add(line.source_index)
                    break
    _claim_enclosed_math_accents(blocks, lines, claimed_source_indices)
    _join_coincident_display_fragments(blocks, lines, page_size)
    paragraph_lines = [line for line in paragraph_lines if line.source_index not in recovered_band_ids]
    if terminal_rows:
        paragraph_lines = _release_terminal_rows(
            terminal_rows, lines, blocks, claimed_source_indices, paragraph_lines, page_size
        )
    paragraph_lines.extend(
        _release_inline_equations(
            blocks, lines, claimed_source_indices, [*table_bboxes, *visual_bboxes], page_size, drawing_lines or []
        )
    )
    for block in blocks:
        block.pop("_formula_members", None)
    remaining_lines = [
        line
        for line in lines
        if line.source_index not in claimed_source_indices
        and (not line.formula_candidate_only or line.paragraph_formula_context)
    ]
    return blocks, remaining_lines + paragraph_lines


def _claim_matching_branch_condition(owner, lower, tail, blocks, lines, bounds):
    """上一支条件已单独成式时，用已认领的同行逗号确认其归属，连同末支一次检查整框。"""
    if lower.text.strip().rstrip(".,").casefold() not in {"otherwise", "else"}:
        return False
    before, after = owner["content"].split(tail, 1)
    if before.count(",") != 1:
        return False
    em = _line_effective_height(lower, lower.bbox)
    lower_box = lower.ink_bbox or lower.bbox
    peers = [
        b
        for b in blocks
        if b is not owner
        and len(b.get("_formula_members", ())) == 1
        and re.fullmatch(r"(?:if|for|where)\s+[^,;\n]+", b["content"].strip(), re.I)
        and _bbox_intersects(bounds, b.get("_tight_output_bbox", b["bbox"]))
    ]
    if len(peers) != 1:
        return False
    peer = peers[0]
    box = peer.get("_tight_output_bbox", peer["bbox"])
    if abs(box[0] - lower_box[0]) > 0.5 * em or not 0 < lower_box[1] - box[3] <= 2 * em:
        return False
    commas = [
        line.ink_bbox or line.bbox
        for line in lines
        if line.source_index in owner["_formula_members"] and line.text.strip() == ","
    ]
    if not any(comma[2] <= box[0] and abs(_bbox_center_y(comma) - _bbox_center_y(box)) <= 0.5 * em for comma in commas):
        return False
    union = _bbox_union(bounds, box)
    if _new_formula_block_collision(union, (owner, peer), blocks, 0.01, check_growth=True):
        return False
    owner["content"] = before.replace(",", ", " + peer["content"].strip(), 1) + tail + after
    owner["bbox"] = _bbox_union(owner["bbox"], peer["bbox"])
    owner["_tight_output_bbox"] = union
    owner["_formula_members"].extend(peer["_formula_members"])
    retain_glyph_members(owner, block_glyphs({"content": [owner, peer]}))
    blocks.remove(peer)
    return True


def _claim_enclosed_math_accents(blocks, lines, claimed):
    """将紧贴公式数字的根号横划和松框定界符归还给唯一数学宿主。"""
    digits = {line.source_index: line.ink_bbox or line.bbox for line in lines if line.text.strip().isdecimal()}
    for line in lines:
        ink = line.ink_bbox
        if line.source_index in claimed or not line.paragraph_formula_context or line.angle or not ink:
            continue
        height = ink[3] - ink[1]
        if height <= 0:
            continue
        if not (height < 0.25 * (ink[2] - ink[0]) or line.bbox[3] - line.bbox[1] >= 2 * height):
            continue
        owners = [
            block
            for block in blocks
            if not block.get("angle")
            and block.get("_tight_output_bbox")
            and len(block.get("_formula_members", ())) > 1
            and ink[2] - ink[0] <= 1.5 * (block["_tight_output_bbox"][3] - block["_tight_output_bbox"][1])
            and _bbox_overlap_in_first(ink, block["_tight_output_bbox"]) >= 0.8
            and any(
                i in digits
                and _bbox_axis_overlap_ratio(ink, digits[i], axis="x") >= 0.7
                and _bbox_distance(ink, digits[i]) <= 0.4 * (digits[i][3] - digits[i][1])
                and block["_tight_output_bbox"][3] - block["_tight_output_bbox"][1] <= 3 * (digits[i][3] - digits[i][1])
                for i in block["_formula_members"]
            )
        ]
        if len(owners) != 1:
            continue
        owner = owners[0]
        bounds = _bbox_union(ink, owner["_tight_output_bbox"])
        if _new_formula_block_collision(bounds, (owner,), blocks, 0.01, check_growth=True):
            continue
        owner["bbox"] = _bbox_union(owner["bbox"], line.bbox)
        owner["_tight_output_bbox"] = bounds
        owner["content"] = _join_equation_content(owner["content"], line.text)
        owner["_formula_members"].append(line.source_index)
        retain_line_members(owner, [line], enabled=bool(line.layout_glyph_ranges))
        claimed.add(line.source_index)


def _join_coincident_display_fragments(blocks, lines, page_size):
    """起点重合且在宽高两维包住另一裁图的无编号公式，用连续且互斥的源成员核实归属。"""
    candidates = [
        block
        for block in blocks
        if not block.get("angle")
        and len(block.get("_formula_members", ())) >= 3
        and "\\tag{" not in block["content"]
        and block.get("_tight_output_bbox")
    ]
    if len(candidates) < 2:
        return
    consumed = set()
    for i, first in enumerate(candidates):
        for second in candidates[i + 1 :]:
            if id(first) in consumed or id(second) in consumed:
                continue
            inner, outer = sorted((first, second), key=lambda b: _bbox_area(b["_tight_output_bbox"]))
            a, b = inner["_tight_output_bbox"], outer["_tight_output_bbox"]
            if max(abs(a[0] - b[0]), abs(a[1] - b[1])) > 1 or not (a[2] + 1 < b[2] and a[3] + 1 < b[3]):
                continue
            left, right = set(inner["_formula_members"]), set(outer["_formula_members"])
            ids = left | right
            if left & right or max(ids) - min(ids) + 1 != len(ids):
                continue
            members = [(line, line.ink_bbox or line.bbox) for line in lines if line.source_index in ids]
            if len(members) != len(ids) or any(_has_sentence_words(line.text) for line, _ in members):
                continue
            merged = _formula_members_to_block(members, page_size, 0, anchor_source_index=-1, include_member_ids=True)
            if merged:
                blocks[blocks.index(outer)] = merged
                blocks.remove(inner)
                consumed.update((id(first), id(second)))


def _release_terminal_rows(rows, lines, blocks, claimed, paragraph_lines, page_size):
    """只转移已经确认的结束行；一个锚点覆盖的其他数学成员仍在同一公式内。"""
    by_source = {line.source_index: line for line in lines}
    for indices, host in rows.items():
        if not indices <= by_source.keys():
            continue
        affected = [block for block in blocks if indices.intersection(block.get("_formula_members", ()))]
        if not affected:
            continue
        prefix = []
        for block in affected:
            remaining = [by_source[i] for i in block["_formula_members"] if i not in indices]
            blocks.remove(block)
            if remaining and all(
                line.bbox[2] <= host.bbox[0] + host.effective_height
                and _bbox_axis_overlap_ratio(line.bbox, host.bbox, axis="y") >= 0.45
                for line in remaining
            ):
                prefix.extend(remaining)
                continue
            if remaining:
                formula = _formula_members_to_block(
                    [(line, line.ink_bbox or line.bbox) for line in remaining],
                    page_size,
                    block.get("angle", 0),
                    anchor_source_index=-1,
                    include_member_ids=True,
                )
                if formula:
                    blocks.append(formula)
        paragraph_lines = [line for line in paragraph_lines if line.source_index not in indices]
        if prefix:
            members = [(line, line.ink_bbox or line.bbox) for line in (*prefix, host)]
            host = _merge_overlapping_inline_cluster(members, page_size, host.effective_height, compact_formula_cluster=False)
            host.layout_glyph_ranges = combined_line_ranges(line for line, _ in members)
            host.paragraph_terminal = host.paragraph_formula_context = True
        claimed.update(indices)
        paragraph_lines.append(host)
    return paragraph_lines


def _keep_enclosing_formula(band, bbox, overlaps):
    """已有框覆盖整带时，仅允许同一编号、完整保存所有旧成员的严格扩集替换。"""
    proposed = set(band["_formula_members"])
    enclosed = []
    for block in overlaps:
        old = block.get("_tight_output_bbox", block["bbox"])
        if all(old[i] <= bbox[i] + 1 if i < 2 else old[i] >= bbox[i] - 1 for i in range(4)):
            enclosed.append(block)
    if not enclosed:
        return False
    tags = re.findall(r"\\tag\{[^}]+\}", band["content"])
    return not (
        len(tags) == 1
        and all(b.get("_formula_members") and set(b["_formula_members"]) <= proposed for b in overlaps)
        and all(
            b.get("_formula_members") and set(b["_formula_members"]) < proposed and b["content"].count(tags[0]) == 1
            for b in enclosed
        )
        and sum(b["content"].count("\\tag{") for b in overlaps) == 1
    )


def _attach_formula_domain_suffixes(blocks, lines, claimed, barriers, page_size):
    """逗号及紧随的短数学条件须紧邻同栏公式；跨过其他文字、编号或视觉屏障时拒绝。"""
    starts = [
        line
        for line in lines
        if not line.angle and not line.semantic_type and line.source_index not in claimed and line.text.lstrip().startswith(",")
    ]
    if not starts or not blocks:
        return
    layout = build_layout_evidence([line for line in lines if _has_sentence_words(line.text)], page_size, barriers=barriers)
    for start in starts:
        if start.source_index in claimed:
            continue
        parts = [start]
        if start.text.strip() == ",":
            right = [
                line
                for line in lines
                if line.bbox[0] >= start.bbox[2] and _bbox_axis_overlap_ratio(line.bbox, start.bbox, axis="y") >= 0.5
            ]
            if not right:
                continue
            tail = min(right, key=lambda line: line.bbox[0])
            if (
                tail.angle
                or tail.semantic_type
                or tail.source_index in claimed
                or tail.bbox[0] - start.bbox[2] > 2 * (tail.bbox[3] - tail.bbox[1])
            ):
                continue
            parts.append(tail)
        suffix = " ".join(line.text.strip() for line in parts)
        if (
            len(suffix) > 48
            or not re.search(r"[=∈≤≥≠…]|\.\.\.", suffix)
            or not re.fullmatch(r",\s*[^\W\d_][\w\s=∈≤≥≠….,+\-−()[\]{}]*", suffix)
            or re.search(r"[a-zA-Z]{3,}|\b[A-Za-z]+\s+[A-Za-z]+\b", suffix)
        ):
            continue
        bounds = _bbox_union_many([line.bbox for line in parts])
        owners = []
        for block in blocks:
            core = block.get("_tight_output_bbox", block["bbox"])
            if (
                block.get("angle")
                or not block.get("_formula_members")
                or "\\tag{" in block["content"]
                or not -0.1 <= bounds[0] - core[2] <= bounds[3] - bounds[1]
                or _bbox_axis_overlap_ratio(core, bounds, axis="y") < 0.5
                or layout.separated(core, bounds)
            ):
                continue
            corridor = (core[2], bounds[1], bounds[2], bounds[3])
            if any(_bbox_intersects(corridor, barrier) for barrier in barriers):
                continue
            ids = set(block["_formula_members"]) | {line.source_index for line in parts}
            if any(line.source_index not in ids and _bbox_intersects(line.ink_bbox or line.bbox, corridor) for line in lines):
                continue
            owners.append(block)
        if len(owners) == 1:
            block = owners[0]
            block["content"] += " " + suffix
            block["_tight_output_bbox"] = _bbox_union_many(
                [block.get("_tight_output_bbox", block["bbox"]), *(line.ink_bbox or line.bbox for line in parts)]
            )
            block["bbox"] = _bbox_union(block["bbox"], bounds)
            block["_formula_members"].extend(line.source_index for line in parts)
            claimed.update(line.source_index for line in parts)
            retain_line_members(block, parts, enabled=any(line.layout_glyph_ranges for line in parts))


def _prose_word_count(text: str, minimum_length: int) -> int:
    """按相同长度门槛统计独立拉丁词和含小写字母的西里尔词。"""
    latin = re.findall(rf"\b[A-Za-z]{{{minimum_length},}}\b", text)
    return len(latin) + sum(len(word) >= minimum_length for word in cyrillic_words(text))


def _build_spatial_numbered_bands(lines, table_bboxes, page_size, rules):
    """在成员被拆散认领前，用正文栏右缘的短编号与独立数学带恢复完整公式。"""
    prose = [line for line in lines if line.angle == 0 and len(line.text) >= 25 and _has_sentence_words(line.text)]
    layout = build_layout_evidence(prose, page_size, barriers=table_bboxes)
    blocks, claimed = [], set()
    for lane in layout.lanes:
        em = statistics.median(_line_effective_height(line, bounds) for line, bounds in lane.lines)

        def is_body(line):
            """短数学簇的拉丁变量不等同于正文词行，实际正文宽度及词组提供屏障。"""
            if not _display_math_has_prose(line.text):
                return False
            word_count = _prose_word_count(line.text, 3)
            if word_count >= 2 and line.font_coverage >= 0.75 and not _formula_line_has_math_operator(line.text):
                # 短说明句不足半栏宽仍是正文；不得借由邻近数学带吸收进公式裁图。
                return True
            return _has_sentence_words(line.text) and (
                line.bbox[2] - line.bbox[0] >= 0.6 * (lane.right - lane.left)
                or word_count >= 3
                or len(re.findall(r"[\u3400-\u9fff]", line.text)) >= 3
                or re.search(r"\b(?:where|with|when|which|the|this|these|is|are|from|that|then)\b", line.text, re.I)
            )

        local = [
            line
            for line in lines
            if line.angle == 0
            and line.paragraph_group is None
            and line.semantic_type is None
            and lane.left - em <= line.bbox[0]
            and line.bbox[2] <= lane.right + em
        ]
        markers = [
            line
            for line in local
            if 2 <= len(line.text.strip()) <= 8
            and not re.search(r"\s", line.text.strip())
            and re.search(r"\d", line.text)
            and not line.text.strip()[0].isdigit()
            and not line.text.strip()[-1].isdigit()
            and (
                _standalone_formula_number_marker(line.text) is not None
                or re.fullmatch(r"[^A-Za-z0-9][A-Za-z]?[.]?\d+(?:[.\-]\d+)*[^A-Za-z0-9]", line.text.strip())
            )
            and abs(line.bbox[2] - lane.right) < 1.5 * em
            and line.bbox[2] - line.bbox[0] <= 4 * em
        ]
        for marker in markers:
            if marker.source_index in claimed:
                continue
            mb = marker.ink_bbox or marker.bbox
            nearby = [
                line
                for line in local
                if line is not marker
                and line.source_index not in claimed
                and line not in markers
                and not is_body(line)
                and (line.ink_bbox or line.bbox)[3] >= mb[1] - 4.5 * em
                and (line.ink_bbox or line.bbox)[1] <= mb[3] + 1.1 * em
            ]
            if not nearby:
                continue
            # 先形成二维数学主体，再关联隔着水平空白或位于右下角的编号。
            pending = set(range(len(nearby)))
            components = []
            while pending:
                seed = pending.pop()
                component, frontier = [seed], [seed]
                while frontier:
                    current = nearby[frontier.pop()]
                    bounds = current.ink_bbox or current.bbox
                    connected = []
                    for index in pending:
                        other = nearby[index].ink_bbox or nearby[index].bbox
                        xgap = max(0.0, bounds[0] - other[2], other[0] - bounds[2])
                        ygap = max(0.0, bounds[1] - other[3], other[1] - bounds[3])
                        if (
                            ygap <= 0.8 * em
                            and _bbox_axis_overlap_ratio(bounds, other, axis="x") > 0.1
                            or xgap <= 3 * em
                            and _bbox_axis_overlap_ratio(bounds, other, axis="y") > 0.15
                        ):
                            connected.append(index)
                    pending.difference_update(connected)
                    frontier.extend(connected)
                    component.extend(connected)
                components.append([nearby[index] for index in component])
            candidates = []
            for members in components:
                bounds = _bbox_union_many([line.ink_bbox or line.bbox for line in members])
                if (bounds[2] >= mb[0] + em and bounds[3] > mb[1]) or bounds[2] - bounds[0] < 3 * em:
                    continue
                gap = max(0.0, mb[1] - bounds[3], bounds[1] - mb[3])
                if gap > 2 * em or bounds[3] - bounds[1] > 6 * em:
                    continue
                if any(_bbox_intersects(bounds, table) for table in table_bboxes):
                    continue
                if any(
                    _bbox_axis_overlap_ratio(bounds, line.ink_bbox or line.bbox, axis="y") > 0.1
                    for line in local
                    if is_body(line)
                ):
                    continue
                math = any(_formula_line_has_math_operator(line.text) for line in members)
                numbered_math_typography = any(
                    line.font_signature is not None
                    and (line.font_signature[1] & (1 << 6) or line.font_coverage < 0.75)
                    and not _display_math_has_prose(line.text)
                    and len(re.findall(r"\b[A-Za-z]{1,2}\b", line.text)) >= 3
                    for line in members
                )
                fraction = any(
                    rule.orientation == "horizontal"
                    and bounds[0] <= rule.bbox[0] < rule.bbox[2] <= bounds[2]
                    and bounds[1] < rule.bbox[1] < bounds[3]
                    for rule in rules
                )
                if (
                    not math
                    and not fraction
                    and not numbered_math_typography
                    and not (
                        (len(members) >= 3 or any(line.compact_formula_cluster for line in members))
                        and bounds[3] - bounds[1] >= 1.3 * em
                    )
                ):
                    continue
                candidates.append((gap, members))
            if not candidates:
                continue
            candidates.sort(key=lambda item: item[0])
            if len(candidates) > 1 and abs(candidates[0][0] - candidates[1][0]) < 0.25 * em:
                continue
            members = candidates[0][1] + [marker]
            block = _formula_members_to_block(
                [(line, line.ink_bbox or line.bbox) for line in members],
                page_size,
                0,
                anchor_source_index=marker.source_index,
                include_member_ids=True,
            )
            if block:
                block["_spatial_display_band"] = True
                blocks.append(block)
                claimed.update(line.source_index for line in members)
    return blocks, claimed


def _wrapped_quantity_row(line, bounds, geometry, em):
    """仅当含乘号的量值行与两侧未结束的正文同栏齐边且等距时，保留行内归属。"""
    if "×" not in line.text or not re.search(r"\d\s*×\s*\d", line.text) or not _has_sentence_words(line.text):
        return False
    if re.search(r"[=∑∫√≤≥<>]", line.text):
        return False
    aligned = [
        (item, box)
        for item, box in geometry
        if item is not line and abs(box[0] - bounds[0]) < 0.45 * em and abs(box[2] - bounds[2]) < 0.75 * em
    ]
    center = _bbox_center_y(bounds)
    above = max(
        ((item, _bbox_center_y(box)) for item, box in aligned if _bbox_center_y(box) < center),
        key=lambda row: row[1],
        default=None,
    )
    below = min(
        ((item, _bbox_center_y(box)) for item, box in aligned if _bbox_center_y(box) > center),
        key=lambda row: row[1],
        default=None,
    )
    if not above or not below:
        return False
    previous, top = above
    following, bottom = below
    pitches = center - top, bottom - center
    return (
        0.75 * em < min(pitches) <= max(pitches) < 1.75 * em
        and max(pitches) < 1.25 * min(pitches)
        and _has_sentence_words(previous.text)
        and _has_sentence_words(following.text)
        and not re.search(r"[.!?;:]$", previous.text.rstrip())
        and not re.search(r"[.!?;:]$", line.text.rstrip())
        and re.match(r"[a-z]", following.text.lstrip()) is not None
    )


def recover_aligned_derivation_rows(lines, rules, barriers, page_size, *, diagnostics=False):
    """在释放字符前，以重复对齐的等号和分数线重分跨物理行的高字形 run。"""
    bars = [r.bbox for r in rules if r.orientation == "horizontal"]
    if len(bars) < 3 or sum("=" in line.text for line in lines) < 3:
        return [], lines
    em = statistics.median(_line_effective_height(line, line.bbox) for line in lines)
    if not any(line.bbox[3] - line.bbox[1] > 3 * em and len(line.chars) > 1 for line in lines):
        return [], lines
    math = []
    anchors = []
    for line in lines:
        if line.angle or line.semantic_type or _detached_math_line_has_prose(line):
            continue
        glyphs = [(c, _coerce_bbox(c.get("tight_bbox"))) for c in line.chars if c.get("char", "").strip()]
        if not glyphs or any(b is None for _, b in glyphs):
            continue
        math.append((line, glyphs))
        for c, b in glyphs:
            if c["char"] == "=" and any(
                0.4 * em <= bar[2] - bar[0] <= 0.5 * page_size[0]
                and bar[0] > b[2]
                and abs(_bbox_center_y(bar) - _bbox_center_y(b)) <= 0.4 * em
                for bar in bars
            ):
                anchors.append(b)
    if len(anchors) < 3:
        return [], lines
    barriers = [*barriers, *(r.bbox for r in rules if r.orientation == "vertical")]
    claimed, blocks = set(), []
    for anchor in sorted(anchors, key=lambda b: (b[1], b[0])):
        axis = [_bbox_center_y(anchor)]
        for other in sorted(anchors, key=_bbox_center_y):
            if abs(other[0] - anchor[0]) <= 0.5 * em and 2.2 * em <= _bbox_center_y(other) - axis[-1] <= 5 * em:
                axis.append(_bbox_center_y(other))
        if len(axis) < 3:
            continue
        rows = [[] for _ in axis]
        available = {}
        for line, glyphs in math:
            if line.source_index in claimed:
                continue
            partitions = {}
            for c, ink in glyphs:
                cy = _bbox_center_y(ink)
                k = min(range(len(axis)), key=lambda j: abs(axis[j] - cy))
                if abs(axis[k] - cy) > 1.8 * em:
                    break
                partitions.setdefault(k, []).append((c, ink))
            else:
                for k, group in partitions.items():
                    rows[k].append((line, group, _bbox_union_many([b for _, b in group])))
                available[line.source_index] = len(partitions)
        selected = []
        for k, row in enumerate(rows):
            # 只取由等号起始、横向投影连续的整条数学行，不跨越独立题项或栏沟。
            chains = []
            right = 0.0
            for item in sorted(row, key=lambda item: item[2][0]):
                if not chains or item[2][0] - right > 2 * em:
                    chains.append([])
                    right = item[2][2]
                chains[-1].append(item)
                right = max(right, item[2][2])
            chain = next(
                (
                    chain
                    for chain in chains
                    if any(c["char"] == "=" and abs(b[0] - anchor[0]) <= 0.5 * em for _, group, _ in chain for c, b in group)
                ),
                [],
            )
            if not chain:
                break
            bounds = _bbox_union_many([b for _, _, b in chain])
            if not any(
                bounds[0] <= bar[0] < bar[2] <= bounds[2] + 0.2 * em and abs(_bbox_center_y(bar) - axis[k]) < 0.4 * em
                for bar in bars
            ):
                break
            selected.append((chain, bounds))
        if len(selected) != len(axis) or any(a[1][3] >= b[1][1] for a, b in zip(selected, selected[1:])):
            continue
        ids = [line.source_index for chain, _ in selected for line, _, _ in chain]
        owners = set(ids)
        if len(ids) == len(owners) or any(ids.count(i) != available[i] for i in owners):
            continue
        union = _bbox_union_many([box for _, box in selected])
        if any(_bbox_intersects(union, b) for b in barriers) or any(
            line.source_index not in owners and _bbox_intersects(union, line.ink_bbox or line.bbox) for line in lines
        ):
            continue
        glyph_ids = [c.get("char_idx") for chain, _ in selected for _, group, _ in chain for c, _ in group]
        if None in glyph_ids or len(glyph_ids) != len(set(glyph_ids)):
            continue
        padding = min(0.5, min(b[1][1] - a[1][3] for a, b in zip(selected, selected[1:])) / 3)
        for chain, bounds in selected:
            members = []
            for line, group, ink in chain:
                chars = [c for c, _ in group]
                text = line.text if available[line.source_index] == 1 else "".join(c["char"] for c in chars)
                member = replace(line, chars=chars, text=text, bbox=ink, ink_bbox=ink, layout_glyph_ranges=b"")
                members.append((member, ink))
            block = _formula_members_to_block(members, page_size, 0, anchor_source_index=-1)
            block["bbox"] = block["_tight_output_bbox"] = _expand_bbox(bounds, padding)
            retain_line_members(block, [line for line, _ in members], enabled=diagnostics)
            blocks.append(block)
        claimed.update(owners)
    return blocks, [line for line in lines if line.source_index not in claimed]


def _recover_fraction_chains(lines, blocks, claimed, rules, barriers, page_size):
    """用同一基线上多个有分母的横线恢复算式行，整行必须连续且与独立字行互斥。"""
    if not rules:
        return
    geometry = [(line, line.ink_bbox or line.bbox) for line in lines if not line.angle]
    denominators = [
        (line, box)
        for line, box in geometry
        if line.source_index not in claimed and (line.text.strip().isdecimal() or re.fullmatch(r"[a-zα-ω]", line.text.strip()))
    ]
    bars = []
    for denominator, box in denominators:
        em = _line_effective_height(denominator, box)
        for rule in rules:
            bar = rule.bbox
            if (
                rule.orientation == "horizontal"
                and 0.35 * em <= bar[2] - bar[0] <= 4 * em
                and bar[0] <= _bbox_center_x(box) <= bar[2]
                and 0 <= box[1] - bar[3] <= em
            ):
                bars.append((bar, em))
    for bar, em in bars:
        aligned = [b for b, _ in bars if abs(_bbox_center_y(b) - _bbox_center_y(bar)) <= 0.4 * em]
        if len(set(aligned)) < 2:
            continue
        y = _bbox_center_y(bar)
        row = sorted(
            (
                (line, box)
                for line, box in geometry
                if line.semantic_type is None
                and line.source_index not in claimed
                and y - 1.6 * em <= _bbox_center_y(box) <= y + 1.3 * em
                and box[3] - box[1] <= 3.5 * em
            ),
            key=lambda pair: pair[1][0],
        )
        parts = []
        right = float("-inf")
        for item in row:
            if not parts or item[1][0] > right + 2 * em:
                parts.append([])
                right = item[1][2]
            else:
                right = max(right, item[1][2])
            parts[-1].append(item)
        for members in parts:
            ids = {line.source_index for line, _ in members}
            if len(ids) < 5 or claimed.intersection(ids):
                continue
            if any(_has_sentence_words(line.text) for line, _ in members) and re.search(
                r"[.。▲A-Za-z]$", members[-1][0].text.rstrip()
            ):
                continue
            bounds = _bbox_union_many([box for _, box in members])
            local_bars = [b for b in aligned if bounds[0] - em <= b[0] < b[2] <= bounds[2] + em]
            if len(set(local_bars)) < 2 or not any("=" in unicodedata.normalize("NFKC", line.text) for line, _ in members):
                continue
            # 一个算式需同时有横线上的分子和下方数字。分子可能和主行文字共用同一原生 run。
            if not all(
                any(box[1] < b[1] and _bbox_axis_overlap_ratio(box, b, axis="x") >= 0.45 for _, box in members)
                for b in local_bars
            ):
                continue
            if (
                any(_bbox_intersects(bounds, other) for other in barriers)
                or any(line.source_index not in ids and _bbox_overlap_in_first(box, bounds) >= 0.25 for line, box in geometry)
                or _new_formula_block_collision(bounds, [], blocks, 0.15)
            ):
                continue
            block = _formula_members_to_block(members, page_size, 0, anchor_source_index=-1, include_member_ids=True)
            if block:
                blocks.append(block)
                claimed.update(ids)


def _new_formula_block_collision(bounds, replaced, blocks, threshold, *, check_growth=False):
    """裁图扩张若首次覆盖独立输出块，则保留各原块的成员和边界。"""
    original = [block.get("_tight_output_bbox", block["bbox"]) for block in replaced]
    replaced_ids = {id(block) for block in replaced}
    for other in blocks:
        if id(other) in replaced_ids:
            continue
        box = other.get("_tight_output_bbox", other["bbox"])
        if check_growth and other.get("type") == "equation" and _bbox_intersects(bounds, box):
            if not any(_bbox_intersects(part, box) for part in original):
                return True
        if _bbox_overlap_in_smaller(bounds, box) < threshold:
            continue
        overlaps = [_bbox_overlap_in_smaller(part, box) for part in original]
        if all(value < threshold for value in overlaps):
            return True
        if check_growth and any(value < threshold for value in overlaps):
            added = _bbox_overlap_in_first(box, bounds) - sum(_bbox_overlap_in_first(box, part) for part in original)
            if added * _bbox_area(box) >= threshold * min(_bbox_area(bounds), _bbox_area(box)):
                return True
    return False


_EQUATION_TAG = re.compile(r"\\tag\{[^{}]+\}")


def _join_equation_content(first, second, *, nested=False):
    """将编号移到末尾，仅在嵌套裁片确有重复文字时省略重复正文。"""
    tags = dict.fromkeys(_EQUATION_TAG.findall(first + " " + second))
    a, b = (_EQUATION_TAG.sub("", text).strip() for text in (first, second))
    if nested and b and re.search(r"(?<!\w)" + re.escape(b) + r"(?!\w)", a):
        body = a
    elif nested and a and re.search(r"(?<!\w)" + re.escape(a) + r"(?!\w)", b):
        body = b
    else:
        body = (a + " " + b).strip()
    return body + "".join(tags)


def _attach_enclosed_piecewise_words(blocks, equations):
    """先将条件词归还各分支，嵌套公式横向拼接时保留两式之间的连词。"""
    for owner in equations:
        if not _EQUATION_TAG.search(owner["content"]) or not re.search(r"[{⎨⎧]", _EQUATION_TAG.sub("", owner["content"])):
            continue
        if not re.search(r"\b(?:for|if|where)\b", owner["content"]):
            continue
        crop = owner.get("_tight_output_bbox", owner["bbox"])
        branches = [
            eq
            for eq in equations
            if eq is not owner
            and _bbox_overlap_in_first(eq.get("_tight_output_bbox", eq["bbox"]), crop) >= 0.99
            and not _EQUATION_TAG.search(eq["content"])
        ]
        for word in blocks[:]:
            if word.get("angle") or word["type"] not in {"text", "paragraph_title"}:
                continue
            token = word.get("content", "").strip()
            if not re.fullmatch(r"(?:otherwise[.,]?|and)", token, re.I):
                continue
            box = word.get("_tight_output_bbox", word["bbox"])
            if _bbox_overlap_in_first(box, crop) < 0.99:
                continue
            target = next(
                (eq for eq in branches if _bbox_overlap_in_first(box, eq.get("_tight_output_bbox", eq["bbox"])) >= 0.99), owner
            )
            following = [eq for eq in branches if eq["bbox"][0] >= box[2]]
            if token.lower() == "and" and following:
                right = min(following, key=lambda eq: eq["bbox"][0])
                right["content"] = token + " " + right["content"]
            else:
                tags = _EQUATION_TAG.findall(target["content"])
                base = _EQUATION_TAG.sub("", target["content"]).rstrip()
                # 下支的闭括号可能独占末行，条件应跟在分支值后面。
                match = re.search(r"(,)(\s*[⎩}]*$)", base)
                if match and token.lower() != "and":
                    base = base[: match.end(1)] + " " + token + base[match.end(1) :]
                else:
                    base += " " + token
                target["content"] = base + "".join(tags)
            retain_glyph_members(target, block_glyphs({"content": [target, word]}))
            blocks.remove(word)


def _absorb_nested_equations(blocks):
    """把几何上从属的小裁片归给最小的包含公式，独立编号始终保留。"""
    equations = sorted(
        (b for b in blocks if b["type"] == "equation" and not b.get("angle")),
        key=lambda b: _bbox_area(b.get("_tight_output_bbox", b["bbox"])),
    )
    _attach_enclosed_piecewise_words(blocks, equations)
    for i, inner in enumerate(equations):
        box = inner.get("_tight_output_bbox", inner["bbox"])
        for outer in equations[i + 1 :]:
            parent = outer.get("_tight_output_bbox", outer["bbox"])
            if _bbox_area(box) >= _bbox_area(parent) or _bbox_overlap_in_first(box, parent) < 0.85:
                continue
            if len(set(_EQUATION_TAG.findall(outer["content"] + inner["content"]))) > 1:
                continue
            outer["_tight_output_bbox"] = _bbox_union(box, parent)
            outer["bbox"] = _bbox_union(outer["bbox"], inner["bbox"])
            outer["content"] = _join_equation_content(outer["content"], inner["content"], nested=True)
            retain_glyph_members(outer, block_glyphs({"content": [outer, inner]}))
            blocks.remove(inner)
            break


def _bridged_math_gap(a, b, ink, em, width):
    """计算两段同行公式间被高定界符填充后的最大空隙，拒绝跨栏或远距离连接。"""
    gap = b[0] - a[2]
    limit = min(2 * em, 0.025 * width)
    if gap <= limit:
        return True
    if gap > min(4.5 * em, 0.08 * width):
        return False
    edge = a[2]
    for box in sorted(ink):
        if box[3] - box[1] < 1.2 * em or not a[2] <= _bbox_center_x(box) <= b[0]:
            continue
        if min(a[3], b[3], box[3]) <= max(a[1], b[1], box[1]):
            continue
        if box[0] - edge > limit:
            return False
        edge = max(edge, box[2])
    return b[0] - edge <= limit


def _stacked_display_fractions(blocks, equations, ink, rules, em, barriers=()):
    """仅在两侧已有显示公式且高括号包住分数线上下两行时，重建中间分式。"""
    fragments = [
        b
        for b in blocks
        if b["type"] in {"text", "paragraph_title"}
        and not b.get("angle")
        and re.fullmatch(r"(?:[A-Za-z]{1,2}\d*|\d+)(?:\s+(?:[A-Za-z]{1,2}\d*|\d+))*", str(b["content"]).strip())
        and len(b["content"]) <= 16
    ]
    if len(fragments) < 2 or not ink:
        return []
    displays = [b.get("_tight_output_bbox", b["bbox"]) for b in equations]
    result = []
    for upper in fragments:
        if upper not in blocks:
            continue
        a = upper.get("_tight_output_bbox", upper["bbox"])
        for lower in fragments:
            if lower is upper or lower not in blocks:
                continue
            b = lower.get("_tight_output_bbox", lower["bbox"])
            if not 0 <= b[1] - a[3] <= em or _bbox_axis_overlap_ratio(a, b, axis="x") < 0.65:
                continue
            u = _bbox_union(a, b)
            if any(_bbox_intersects(u, obstacle) for obstacle in barriers) or _new_formula_block_collision(
                u, (upper, lower), blocks, 0.15
            ):
                continue
            if not any(
                r.orientation == "horizontal"
                and a[3] - 1 <= _bbox_center_y(r.bbox) <= b[1] + 1
                and _bbox_axis_overlap_ratio(u, r.bbox, axis="x") >= 0.8
                for r in rules
            ):
                continue
            delimiters = [d for d in ink if d[3] - d[1] >= 1.2 * em and _bbox_axis_overlap_ratio(d, u, axis="y") >= 0.8]
            if not any(abs(d[2] - u[0]) <= em for d in delimiters) or not any(abs(d[0] - u[2]) <= em for d in delimiters):
                continue
            sides = [box for box in displays if _bbox_axis_overlap_ratio(box, u, axis="y") >= 0.7]
            if not any(abs(box[2] - u[0]) <= 2 * em for box in sides) or not any(abs(box[0] - u[2]) <= 2 * em for box in sides):
                continue
            part = dict(
                type="equation", angle=0, bbox=u, _tight_output_bbox=u, content=upper["content"] + "\n" + lower["content"]
            )
            retain_glyph_members(part, block_glyphs({"content": [upper, lower]}))
            blocks[blocks.index(upper)] = part
            blocks.remove(lower)
            result.append(part)
            break
    return result


def _restore_split_calculation_rows(lines, page_size, ink_boxes, formula_blocks, barriers):
    """合回同一印刷行的变量、数值和运算项，防止碎片单独参与栏标题原型匹配。"""
    if not ink_boxes:
        return lines
    rows = {}
    for line in lines:
        if line.angle == 0 and line.visual_row_id is not None:
            rows.setdefault(line.visual_row_id, []).append(line)
    replacements = {}
    consumed = set()
    for members in rows.values():
        if len(members) < 3 or not all(line.split_from_row and line.semantic_type is None for line in members):
            continue
        if not any(re.fullmatch(r"[A-Za-z]{1,3}", line.text.strip()) for line in members):
            continue
        if not any(re.search(r"(?:\)\d|\d\s*[A-Za-z]+\d|\d\s*[/×=])", line.text) for line in members):
            continue
        ordered = sorted(members, key=lambda line: line.bbox[0])
        em = statistics.median(_line_effective_height(line, line.bbox) for line in members)
        bounds = _bbox_union_many([line.bbox for line in members])
        if bounds[3] - bounds[1] > 1.9 * em or any(_bbox_intersects(bounds, barrier) for barrier in barriers):
            continue
        edge = bounds[0]
        bridges = 0
        for line in ordered:
            gap = line.bbox[0] - edge
            if gap > 0.65 * em:
                if gap > 1.7 * em or not any(
                    edge <= _bbox_center_x(ink) <= line.bbox[0] and ink[1] >= bounds[1] and ink[3] <= bounds[3]
                    for ink in ink_boxes
                ):
                    break
                bridges += 1
            edge = max(edge, line.bbox[2])
        if bridges < 2 or edge < bounds[2] or _new_formula_block_collision(bounds, (), formula_blocks, 0.01):
            continue
        if any(_substantial_formula_prose(line.text) for line in ordered):
            merged = _merge_dense_split_visual_row(ordered, page_size)
            merged.title_suppressed = True
            replacements[id(members[0])] = merged
            consumed.update(id(line) for line in members[1:])
        else:
            items = [(line, line.ink_bbox or line.bbox) for line in ordered]
            block = _formula_members_to_block(items, page_size, 0, anchor_source_index=-1)
            if block:
                formula_blocks.append(block)
                consumed.update(map(id, members))
    if not consumed:
        return lines
    return [replacements.get(id(line), line) for line in lines if id(line) not in consumed]


def reconcile_display_peers(blocks, formula_blocks, page_size, rules, formula_ink_bboxes=()):
    """输出框生效前，按物理行、栏内留白和屏障合并同行的文字公式与短数学块。"""
    equations = {id(b) for b in formula_blocks}
    if not equations:
        return
    barriers = [b["bbox"] for b in blocks if b["type"] in {"image", "table"}]
    barriers.extend(r.bbox for r in rules if r.orientation == "vertical")
    body = [
        line
        for b in blocks
        if b["type"] == "text"
        for line in b.get("_text_lines", ())
        if _substantial_formula_prose(line.text)
    ]
    layout = build_layout_evidence(body, page_size, barriers=barriers)
    if not layout.lanes:
        return
    fractions = _stacked_display_fractions(blocks, formula_blocks, formula_ink_bboxes, rules, layout.em, barriers)
    equations.update(map(id, fractions))
    # 单栏短引言只证明正文左缘；完整正文投影及对侧页边补足显示公式使用的栏宽。
    single = len(layout.lanes) == 1
    if single:
        lane = layout.lanes[0]
        lane.left = min(lane.left, *(box[0] for _, box in layout.geometry))
        lane.right = max(lane.right, *(box[2] for _, box in layout.geometry))
        if lane.right < page_size[0] * 0.75:
            lane.right = max(lane.right, page_size[0] - lane.left)
    peers = []
    for b in blocks:
        if b.get("angle"):
            continue
        if id(b) not in equations:
            text = b.get("content", "")
            if (
                b["type"] not in {"text", "paragraph_title"}
                or not isinstance(text, str)
                or len(text) > 48
                or _display_math_has_prose(text)
                or not (_formula_line_has_math_operator(text) or text.strip().isdecimal())
            ):
                continue
        peers.append(b)
    peers.sort(key=lambda b: b.get("_tight_output_bbox", b["bbox"])[0])
    consumed = set()
    for i, first in enumerate(peers):
        if id(first) in consumed:
            continue
        a = first.get("_tight_output_bbox", first["bbox"])
        for second in peers[i + 1 :]:
            if id(second) in consumed or not (id(first) in equations or id(second) in equations):
                continue
            b = second.get("_tight_output_bbox", second["bbox"])
            gap = b[0] - a[2]
            if gap > 4.5 * layout.em:
                break
            if (
                _DISPLAY_ITEM.match(second["content"].lstrip())
                or layout.separated(a, b)
                or "\\tag{" in first["content"]
                and "\\tag{" in second["content"]
            ):
                continue
            union = _bbox_union(a, b)
            lane = next((lane for lane in layout.lanes if lane.left <= _bbox_center_x(union) <= lane.right), None)
            if not lane:
                continue
            width = lane.right - lane.left
            clearance = max(1.2 * layout.em, 0.025 * width)
            tagged_edge = (
                "\\tag{" in second["content"] and abs(lane.right - b[2]) <= layout.em and a[2] <= lane.right - clearance
            )
            both_equations = id(first) in equations and id(second) in equations
            # 同一显示带中高括号证明两侧属于一个算式，可一直延伸到正文栏缘。
            delimiter_band = (
                single
                and both_equations
                and any(
                    ink[3] - ink[1] >= 1.2 * layout.em
                    and a[2] - layout.em <= _bbox_center_x(ink) <= b[0] + layout.em
                    and _bbox_axis_overlap_ratio(ink, union, axis="y") >= 0.7
                    for ink in formula_ink_bboxes
                )
            )
            if not _bridged_math_gap(a, b, formula_ink_bboxes, layout.em, width) or (
                not delimiter_band
                and (union[0] - lane.left < clearance or lane.right - union[2] < clearance and not tagged_edge)
            ):
                continue
            short, tall = sorted((a, b), key=lambda box: box[3] - box[1])
            if _bbox_axis_overlap_ratio(a, b, axis="y") < 0.40 and not tall[1] <= _bbox_center_y(short) <= tall[3]:
                continue
            # 高度相交的上下两条式子，及完全重叠的裁片，均无横向续接证据。
            moderate_overlap = (
                both_equations
                and b[2] - a[2] >= 2 * layout.em
                and (
                    _bbox_axis_overlap_ratio(a, b, axis="y") >= 0.45
                    or tall[1] <= _bbox_center_y(short) <= tall[3]
                    and short[3] - short[1] <= 0.75 * (tall[3] - tall[1])
                )
            )
            if _bbox_axis_overlap_ratio(a, b, axis="x") >= (0.45 if moderate_overlap else 0.25):
                continue
            if any(_bbox_intersects(union, obstacle) for obstacle in barriers) or any(
                lane.left <= _bbox_center_x(box) <= lane.right and _bbox_axis_overlap_ratio(union, box, axis="y") >= 0.4
                for _, box in layout.geometry
            ):
                continue
            if _new_formula_block_collision(union, (first, second), blocks, 0.15, check_growth=True):
                continue
            content = _join_equation_content(first["content"], second["content"])
            merged = {
                "type": "equation",
                "angle": 0,
                "content": content,
                "bbox": _bbox_union(first["bbox"], second["bbox"]),
                "_tight_output_bbox": union,
            }
            retain_glyph_members(merged, block_glyphs({"content": [first, second]}))
            blocks[blocks.index(first)] = merged
            blocks.remove(second)
            consumed.add(id(second))
            equations.add(id(merged))
            first, a = merged, union


def _substantial_formula_prose(text):
    """只用含连续说明文字的物理行判定行内归属，排除短连接词和题号。"""
    residue = prose_residue(text)
    return _has_sentence_words(text) and (
        len(re.findall(r"[\u3400-\u9fff]", residue)) >= 4 or _prose_word_count(residue, 2) >= 3
    )


def _inline_equation_text(members, rules, page_size):
    """恢复单个物理行的横向顺序；只有横线上下各一个完整词元时才写出分式斜线。"""
    row = list(members)
    for rule in rules:
        if rule.orientation != "horizontal":
            continue
        bar = rule.bbox
        above, below = [], []
        for member in row:
            line, box = member
            if (
                not line.text.strip().isalnum()
                or not bar[0] - 1 <= _bbox_center_x(box) <= bar[2] + 1
                or _bbox_axis_overlap_ratio(box, bar, axis="x") < 0.8
            ):
                continue
            em = _line_effective_height(line, box)
            if 0 <= _bbox_center_y(bar) - box[3] <= em:
                above.append(member)
            elif 0 <= box[1] - _bbox_center_y(bar) <= em:
                below.append(member)
        if len(above) == len(below) == 1:
            numerator, denominator = above[0], below[0]
            row.remove(numerator)
            row.remove(denominator)
            part = replace(numerator[0], text=numerator[0].text + "/" + denominator[0].text)
            row.append((part, _bbox_union(numerator[1], denominator[1])))
    return _join_formula_visual_row(row, page_size)


def _restore_inline_fraction_sentences(lines, rules, page_size):
    """完整编号陈述下方，按分数线和同行续文将简单分式交给解题行。"""
    if not rules:
        return lines
    geometry = [(line, line.ink_bbox or line.bbox) for line in lines if not line.angle and line.semantic_type is None]
    statements = [box for line, box in geometry if line.numbered_run_in_lead and line.paragraph_terminal]
    if not statements:
        return lines
    leads = [
        (line, box) for line, box in geometry if line.text.rstrip().endswith("=") and re.search(r"\b[A-Za-z]{3,}\b", line.text)
    ]
    if not leads:
        return lines
    consumed = set()
    replacements = {}
    for lead, left in leads:
        em = _line_effective_height(lead, left)
        if not any(
            0 <= left[1] - statement[3] <= em and statement[0] <= left[0] <= statement[0] + 3 * em and left[2] <= statement[2]
            for statement in statements
        ):
            continue
        for rule in rules:
            bar = rule.bbox
            if (
                rule.orientation != "horizontal"
                or not 0 < bar[2] - bar[0] <= 1.25 * em
                or not 0 <= bar[0] - left[2] <= em
                or not left[1] <= _bbox_center_y(bar) <= left[3]
            ):
                continue
            nearby = [
                (line, box)
                for line, box in geometry
                if box[0] >= left[2] and box[0] <= bar[2] + em and abs(_bbox_center_y(box) - _bbox_center_y(bar)) <= em
            ]
            tails = [
                (line, box)
                for line, box in nearby
                if bar[2] <= box[0]
                and _substantial_formula_prose(line.text)
                and _bbox_axis_overlap_ratio(box, left, axis="y") >= 0.7
            ]
            if len(tails) != 1 or len(nearby) != 3:
                continue
            fraction = [(line, box) for line, box in nearby if line is not tails[0][0]]
            if not all(line.text.strip().isdecimal() for line, _ in fraction):
                continue
            value = _inline_equation_text(fraction, [rule], page_size)
            if "/" not in value:
                continue
            members = [(lead, left), *fraction, tails[0]]
            if any(id(line) in consumed for line, _ in members):
                continue
            merged = _merge_overlapping_inline_cluster(members, page_size, em, compact_formula_cluster=False)
            merged.text = " ".join((lead.text.rstrip(), value, tails[0][0].text.lstrip()))
            merged.title_suppressed = True
            merged.layout_glyph_ranges = combined_line_ranges([line for line, _ in members])
            replacements[id(lead)] = merged
            consumed.update(id(line) for line, _ in members)
            break
    return [replacements.get(id(line), line) for line in lines if id(line) not in consumed or id(line) in replacements]


def _release_inline_equations(blocks, lines, claimed, barriers, page_size, rules):
    """所有文字公式完成后，按实际正文基线或齐栏换行证据归还小公式的成员。"""
    restored = []
    if not blocks:
        return restored
    body = [
        line for line in lines if not line.angle and line.source_index not in claimed and _substantial_formula_prose(line.text)
    ]
    if not body:
        return restored
    layout = build_layout_evidence(body, page_size, barriers=barriers)
    by_id = {line.source_index: line for line in lines}
    for block in list(blocks):
        ids = block.get("_formula_members", ())
        if not ids or block.get("angle") or "\\tag{" in block["content"]:
            continue
        box = block.get("_tight_output_bbox", block["bbox"])
        em = max(layout.em, statistics.median(_line_effective_height(by_id[i], by_id[i].bbox) for i in ids))
        bounds = _row_corridor(layout, box)
        lane = next((lane for lane in layout.lanes if lane.left - em <= _bbox_center_x(box) <= lane.right + em), None)
        left, right = (lane.left, lane.right) if lane else bounds
        if box[3] - box[1] > 2.2 * em or box[2] - box[0] > 0.45 * (right - left):
            continue
        for line in body:
            if line.source_index in claimed:
                continue
            host = line.ink_bbox or line.bbox
            gap = max(0, box[0] - host[2], host[0] - box[2])
            same = (
                gap <= 2.5 * em
                and _bbox_axis_overlap_ratio(box, host, axis="y") >= 0.45
                and abs(_bbox_center_y(box) - _bbox_center_y(host)) <= 0.65 * em
            )
            wrap = (
                lane is not None
                and abs(box[0] - left) <= 0.75 * em
                and host[2] >= right - 2 * em
                and host[0] <= left + 2 * em
                and 0 < box[1] - host[3] <= 1.2 * em
                and not line.text.rstrip().endswith((".", "!", "?", "。", "！", "？", ":", "："))
            )
            if not (same or wrap) or _connection_crosses_table(host, box, barriers):
                continue
            if layout.separated(host, box) and not (
                same
                and sum(
                    abs(_bbox_center_y(other) - _bbox_center_y(host)) <= 8 * em
                    and other[0] <= host[2] - 3 * em
                    and other[2] >= box[2] - em
                    for _, other in layout.geometry
                )
                >= 1
            ):
                continue
            blocks.remove(block)
            members = [by_id[i] for i in ids]
            for member in members:
                member.paragraph_formula_context = member.title_suppressed = True
                member.formula_candidate_only = member.compact_formula_cluster = False
            physical = [(member, member.ink_bbox or member.bbox) for member in members]
            merged = _merge_overlapping_inline_cluster(physical, page_size, em, compact_formula_cluster=False)
            merged.text = _inline_equation_text(physical, rules, page_size)
            if same:
                merged.layout_glyph_ranges = combined_line_ranges(members)
                physical = [(line, host), (merged, box)]
                merged = _merge_overlapping_inline_cluster(physical, page_size, em, compact_formula_cluster=False)
                merged.text = _join_formula_visual_row(physical, page_size)
                members.append(line)
                claimed.add(line.source_index)
            elif wrap:
                markers = [
                    peer
                    for peer in lines
                    if peer.source_index not in claimed
                    and peer.text.strip() == "▲"
                    and peer.angle == line.angle
                    and abs(peer.bbox[2] - right) <= em
                    and peer.bbox[0] >= box[2]
                    and _bbox_axis_overlap_ratio(peer.ink_bbox or peer.bbox, box, axis="y") >= 0.8
                ]
                if (
                    len(markers) == 1
                    and not _connection_crosses_table(box, markers[0].bbox, barriers)
                    and not any(
                        peer is not markers[0]
                        and peer.source_index not in ids
                        and box[2] <= peer.bbox[0] < markers[0].bbox[0]
                        and _bbox_axis_overlap_ratio(peer.ink_bbox or peer.bbox, box, axis="y") >= 0.4
                        for peer in lines
                    )
                ):
                    marker = markers[0]
                    merged.text += " " + marker.text.strip()
                    merged.bbox = _bbox_union(merged.bbox, marker.bbox)
                    merged.ink_bbox = _bbox_union(merged.ink_bbox or box, marker.ink_bbox or marker.bbox)
                    merged.paragraph_terminal = True
                    members.append(marker)
                    claimed.add(marker.source_index)
            merged.layout_glyph_ranges = combined_line_ranges(members)
            merged.paragraph_formula_context = merged.title_suppressed = True
            merged.semantic_type = None
            restored.append(merged)
            break
    return restored


def _row_corridor(layout, box):
    """返回容纳裁图的栏走廊，通栏时使用页面宽度。"""
    lane = next((lane for lane in layout.lanes if lane.left <= _bbox_center_x(box) <= lane.right), None)
    return (lane.left, lane.right) if lane else layout.corridor(box) or (0.0, layout.width)


def _split_stacked_fraction_rows(candidates, groups, fractions, em, obstacles, prose):
    """原生分量纵向粘连时，用逐行独立的等号与分数线还原完整行，不拆只有一个左式的推导。"""
    for group in groups[:]:
        if group not in groups:
            continue
        levels = sorted({y for ids, y in fractions if ids <= group})
        if len(levels) < 2 or any(b - a < 2 * em for a, b in zip(levels, levels[1:])):
            continue
        rows = []
        for y in levels:
            rhs = set.union(*(ids for ids, bar_y in fractions if ids <= group and bar_y == y))
            right_box = _bbox_union_many([candidates[i][1] for i in rhs])
            if not any(
                line.text.rstrip().endswith("=")
                and 0 <= right_box[0] - box[2] <= 2 * em
                and abs(_bbox_center_y(box) - y) <= 0.6 * em
                for line, box in candidates
            ):
                break
            # 同行等号左侧若有已命名的等式起点，收回中间各分式的上下层。
            starts = [
                box[0]
                for line, box in candidates
                if "=" in line.text
                and line.text.split("=")[0].strip()
                and box[2] <= right_box[0]
                and abs(_bbox_center_y(box) - y) <= 0.6 * em
            ]
            left = max(starts, default=right_box[0] - 2 * em)
            row = {
                i
                for i, (_, box) in enumerate(candidates)
                if left <= box[0]
                and box[2] <= right_box[2] + 0.2 * em
                and abs(_bbox_center_y(box) - y) <= 1.4 * em
                and min(levels, key=lambda level: abs(level - _bbox_center_y(box))) == y
            }
            if not rhs <= row or not row:
                break
            # 乘除续项若右侧还紧接运算项，说明候选只截取了长等式的中段。
            first = min(row, key=lambda i: candidates[i][1][0])
            if candidates[first][0].text.lstrip().startswith(("·", "×", "÷", "∕", "/")) and any(
                i not in row and 0 <= box[0] - right_box[2] <= 2.2 * em and abs(_bbox_center_y(box) - y) <= em
                for i, (_, box) in enumerate(candidates)
            ):
                break
            boxes = sorted(candidates[i][1] for i in row)
            edge = boxes[0][2]
            for box in boxes[1:]:
                if box[0] - edge > 2.2 * em:
                    break
                edge = max(edge, box[2])
            else:
                bounds = _bbox_union_many(boxes)
                if (
                    not any(_bbox_intersects(bounds, barrier) for barrier in obstacles)
                    and not any(_bbox_intersects(bounds, box) for _, box in prose)
                    and sum(bool(_split_trailing_formula_number(candidates[i][0].text)) for i in row) <= 1
                ):
                    rows.append(row)
        if len(rows) != len(levels):
            continue
        used = set.union(*rows)
        if group <= used and all(old <= used or old.isdisjoint(used) for old in groups):
            groups = [old for old in groups if old.isdisjoint(used)] + rows
    return groups


def _assemble_fraction_components(candidates, groups, rules, prose, layout, em, barriers):
    """以双侧分数线绑定上下层，再用同栏同行证据连接未达独立公式门槛的成员。"""
    # 双行或多行面板并列时，只冻结相应高度的独立网格，其他显示行仍可连接。
    panels = []
    grid_bands = []
    for group in groups:
        starts = [
            candidates[i][1]
            for i in group
            if candidates[i][0].text.rstrip().endswith("=") and candidates[i][1][2] - candidates[i][1][0] >= 3 * em
        ]
        for upper in starts:
            for lower in starts:
                if abs(upper[0] - lower[0]) >= em or not 2 * em < lower[1] - upper[1] < 8 * em:
                    continue
                if any(abs(x - upper[0]) > 5 * em and abs(y - upper[1]) < em and abs(z - lower[1]) < em for x, y, z in panels):
                    grid_bands.append((upper[1] - 2 * em, lower[3] + 2 * em))
                panels.append((upper[0], upper[1], lower[1]))
    boxes = [box for _, box in candidates]
    obstacles = [*barriers, *(r.bbox for r in rules if r.orientation == "vertical")]

    def collision(joined, components):
        """用完整归属集合检查新裁图，避免多次横接后越过不属于公式的字行。"""
        parts = [_bbox_union_many([boxes[i] for i in group]) for group in components]
        bounds = _bbox_union_many(parts)
        if any(_bbox_intersects(bounds, box) for box in obstacles) or any(_bbox_intersects(bounds, box) for _, box in prose):
            return True
        return any(
            i not in joined
            and _bbox_overlap_in_first(box, bounds) >= 0.35
            and all(_bbox_overlap_in_first(box, part) < 0.35 for part in parts)
            for i, box in enumerate(boxes)
        )

    fractions = []
    for rule in rules:
        bar = rule.bbox
        left, right = _row_corridor(layout, bar)
        if (
            rule.orientation != "horizontal"
            or not 0.4 * em <= bar[2] - bar[0] <= 0.75 * (right - left)
            or any(_bbox_intersects(bar, barrier) for barrier in obstacles)
        ):
            continue
        y = _bbox_center_y(bar)
        if any(top <= y <= bottom for top, bottom in grid_bands):
            continue
        above, below = [], []
        for i, box in enumerate(boxes):
            if (
                not (0 <= y - box[3] <= 0.85 * em or 0 <= box[1] - y <= 0.85 * em)
                or _bbox_axis_overlap_ratio(box, bar, axis="x") <= 0
                or (box[0] < bar[0] - em and box[2] > bar[2] + em)
                or layout.separated(box, bar)
            ):
                continue
            if 0 <= y - box[3] <= 0.85 * em:
                above.append(i)
            elif 0 <= box[1] - y <= 0.85 * em:
                below.append(i)
        if above and below:
            # 贴在分子右上方的窄数字是幂次；先绑定它，再检查整行的其它独立分量。
            exponents = [
                i
                for i, (line, box) in enumerate(candidates)
                if i not in above
                and line.text.strip().isdecimal()
                and bar[0] <= _bbox_center_x(box) <= bar[2]
                and any(
                    0 <= box[0] - boxes[j][2] <= 0.45 * em
                    and abs(_bbox_center_y(box) - boxes[j][1]) < 0.45 * em
                    and box[3] <= _bbox_center_y(boxes[j])
                    for j in above
                )
            ]
            fractions.append((set(above + below + exponents), y))

    # 合并只扩展原生分量，已存在的编号、独立题项和正文屏障不能被传递连接绕过。
    tags = {i for i, (line, _) in enumerate(candidates) if _split_trailing_formula_number(line.text)}
    groups = [set(group) for group in groups]
    # 并列分式的分母可能已由原生分量相连，依据两条同基线横线及夹在中间的关系符一次绑定。
    for pos, (indices, y) in enumerate(fractions):
        for other, other_y in fractions[pos + 1 :]:
            if abs(y - other_y) > 0.45 * em or not any(group & indices and group & other for group in groups):
                continue
            a, b = sorted((_bbox_union_many([boxes[i] for i in ids]) for ids in (indices, other)), key=lambda box: box[0])
            between = {
                i
                for i, (line, box) in enumerate(candidates)
                if line.text.strip() in {"=", "·", "×", "+", "−"}
                and a[2] <= _bbox_center_x(box) <= b[0]
                and abs(_bbox_center_y(box) - y) <= 0.65 * em
            }
            if between and b[0] - a[2] <= 2.5 * em:
                indices.update(other | between)
    for indices, _ in fractions:
        matched = [group for group in groups if not indices.isdisjoint(group)]
        if len(matched) <= 1 or sum(bool(group & tags) for group in matched) > 1:
            continue
        joined = set.union(*matched)
        if collision(joined, matched):
            continue
        groups = [group for group in groups if group.isdisjoint(indices)] + [joined]

    groups = _split_stacked_fraction_rows(candidates, groups, fractions, em, obstacles, prose)
    pieces = []
    for group in groups:
        bounds = _bbox_union_many([boxes[i] for i in group])
        bars = [y for ids, y in fractions if ids <= group]
        pieces.append((bounds, group, bars))
    pieces.sort(key=lambda p: p[0][0])
    owners = [group for _, group, _ in pieces]
    for i, (a, first, bars) in enumerate(pieces):
        if any(top <= _bbox_center_y(a) <= bottom for top, bottom in grid_bands):
            continue
        for j, (b, second, other_bars) in enumerate(pieces[i + 1 :], i + 1):
            gap = b[0] - a[2]
            left, right = _row_corridor(layout, a)
            if gap > 2 * em:
                break
            if gap > 0.025 * (right - left):
                # 等号墨迹与已确认的分数线共基线时，窄栏宽度不应截断一个字身内的连接。
                if gap > em or not any(
                    unicodedata.normalize("NFKC", candidates[k][0].text).rstrip().endswith("=")
                    and a[2] - boxes[k][2] <= 0.2 * em
                    and any(abs(_bbox_center_y(boxes[k]) - y) <= 0.3 * em for y in other_bars)
                    for k in first
                ):
                    continue
            if gap < 0 or (first & tags and second & tags) or layout.separated(a, b):
                continue
            short, tall = sorted((a, b), key=lambda box: box[3] - box[1])
            cy = _bbox_center_y(short)
            tall_bars = bars if tall is a else other_bars
            if (
                _bbox_axis_overlap_ratio(a, b, axis="y") < 0.25
                and not tall[1] <= cy <= tall[3]
                and not any(abs(cy - y) <= 0.75 * em for y in tall_bars)
            ):
                continue
            edge1 = candidates[max(first, key=lambda j: boxes[j][2])][0].text.rstrip()
            edge2 = candidates[min(second, key=lambda j: boxes[j][0])][0].text.lstrip()
            if _DISPLAY_ITEM.match(edge2) or edge1.lower() in {"and", "or", "where"} or edge2.lower() in {"and", "or", "where"}:
                continue
            facing = edge1[-1:] in _ROW_OPERATORS or edge2[:1] in _ROW_OPERATORS
            if not (bars or other_bars or facing or gap <= 1.5 * em):
                continue
            if not (bars or other_bars or any(_formula_line_has_math_operator(candidates[j][0].text) for j in first | second)):
                continue
            one, two = owners[i], owners[j]
            if one is two or (one & tags and two & tags):
                continue
            joined = one | two
            components = [one, two]
            # 对齐在同一侧的行首等号属于同一多行推导，必须一起认领，防止扩框吞掉另一行的等号。
            if any(len(group) == 1 and candidates[next(iter(group))][0].text.strip() == "=" for group in components):
                bounds = _bbox_union_many([boxes[k] for k in joined])
                equals = [boxes[k] for k in joined if candidates[k][0].text.strip() == "="]
                for group in owners:
                    if len(group) != 1 or not joined.isdisjoint(group):
                        continue
                    k = next(iter(group))
                    if (
                        candidates[k][0].text.strip() == "="
                        and _bbox_overlap_in_first(boxes[k], bounds) >= 0.95
                        and any(abs(boxes[k][0] - box[0]) <= 0.4 * em for box in equals)
                    ):
                        components.append(group)
                        joined.update(group)
            if collision(joined, components):
                continue
            for k, group in enumerate(owners):
                if group <= joined:
                    owners[k] = joined
    return [sorted(group) for group in {id(group): group for group in owners}.values()]


def _recover_detached_display_components(
    lines: list[_LineItem],
    table_bboxes: list[BBox],
    page_size: tuple[float, float],
    *,
    drawing_lines: list[_AxisLine] | None = None,
    _prose_flags: dict[int, bool] | None = None,
    visual_bboxes=(),
) -> tuple[list[dict[str, Any]], set[int]]:
    """在编号和字体分类前聚合独立二维数学带，正文同行连通时保留为行内内容。"""
    blocks, claimed = [], set()
    for angle in {line.angle for line in lines}:
        geometry = [
            (line, _rotate_bbox_to_upright(line.ink_bbox or line.bbox, page_size, angle))
            for line in lines
            if line.angle == angle
        ]
        if not geometry:
            continue
        em = statistics.median(_line_effective_height(line, bbox) for line, bbox in geometry)
        # 特征绑定本次输入状态，不跨文本修改或后续认领阶段缓存。
        prose_flags = (
            _prose_flags
            if _prose_flags is not None
            else {id(line): _detached_math_line_has_prose(line) for line, _ in geometry}
        )
        rules = _transform_axis_lines(drawing_lines or [], page_size, angle)
        # 带逻辑连接词的数学子式可以横跨分数线；同一片段含说明句时仍是正文屏障。
        if rules:
            allowed = [
                id(line)
                for line, box in geometry
                if prose_flags[id(line)]
                and re.fullmatch(r"(?:implies|iff|hence|thus)\s+[^\s]{1,3}\s*=.+", line.text.strip(), re.I)
                and not _display_math_has_prose(line.text.split(maxsplit=1)[1])
                and any(
                    rule.orientation == "horizontal"
                    and box[0] <= rule.bbox[0] < rule.bbox[2] <= box[2] + em
                    and box[1] < _bbox_center_y(rule.bbox) < box[3]
                    for rule in rules
                )
            ]
            # 共用描述词、分别标注两个区间且上下紧贴同一条横线时，两行都属于分式。
            labels = [
                (line, box, match[1])
                for line, box in geometry
                if prose_flags[id(line)]
                and (match := re.fullmatch(r"([A-Za-z]+(?: [A-Za-z]+){0,2}) \[[a-z],\s*[a-z]\]", line.text.strip(), re.I))
            ]
            for rule in rules if labels else ():
                if rule.orientation != "horizontal":
                    continue
                bar = rule.bbox
                aligned = [
                    (line, box, prefix)
                    for line, box, prefix in labels
                    if abs(box[0] - bar[0]) <= 0.5 * em and abs(box[2] - bar[2]) <= 0.5 * em
                ]
                above = [(line, prefix) for line, box, prefix in aligned if 0 <= bar[1] - box[3] <= em]
                below = [(line, prefix) for line, box, prefix in aligned if 0 <= box[1] - bar[3] <= em]
                if len(above) == len(below) == 1 and above[0][1] == below[0][1]:
                    allowed.extend((id(above[0][0]), id(below[0][0])))
            if allowed:
                prose_flags = {**prose_flags, **dict.fromkeys(allowed, False)}
        prose = [(line, bbox) for line, bbox in geometry if prose_flags[id(line)]]
        prose_layout = (
            build_layout_evidence([line for line, _ in prose], page_size, barriers=table_bboxes) if angle == 0 else None
        )
        prose_ids = {line.source_index for line, _ in prose}
        candidates = [
            (line, bbox)
            for line, bbox in geometry
            if line.source_index not in prose_ids
            and line.semantic_type is None
            and not any(_bbox_intersects(line.bbox, table) for table in table_bboxes)
        ]
        operator_flags = [_formula_line_has_math_operator(line.text) for line, _ in candidates]
        boxes = [bbox for _, bbox in candidates]
        pending = set(range(len(candidates)))
        native = get_native()
        groups = []
        while pending:
            component = native.detached_formula_component(boxes, operator_flags, em, sorted(pending))
            pending.difference_update(component)
            groups.append(component)
        initial_groups = {frozenset(group): group for group in groups}
        if drawing_lines is not None and prose_layout is not None and groups:
            groups = _assemble_fraction_components(
                candidates, groups, rules, prose, prose_layout, em, [*table_bboxes, *visual_bboxes]
            )
            groups = [initial_groups.get(frozenset(group), group) for group in groups]
            groups.sort(key=min)
        for component in groups:
            component = [i for i in component if candidates[i][0].source_index not in claimed]
            if not component:
                continue
            members = [candidates[index] for index in component]
            if any(prose_flags[id(line)] for line, _bbox in members):
                continue
            bbox = _bbox_union_many([item[1] for item in members])
            calculus = any(any(char in line.text for char in "∂∫∑") for line, _ in members)
            if not any(operator_flags[index] for index in component):
                continue
            numbered = any(_standalone_formula_number_marker(line.text) for line, _ in members)
            strong_math = any(sum(unicodedata.category(char) == "Sm" for char in line.text) >= 2 for line, _ in members)
            typed_fraction = any(
                bounds[3] - bounds[1] >= 1.35 * _line_effective_height(line, line.bbox) and line.font_coverage < 0.75
                for line, bounds in members
            )
            if not numbered and bbox[3] - bbox[1] < 1.35 * em and not (calculus or strong_math):
                continue
            if not numbered and len(members) == 1 and _wrapped_quantity_row(members[0][0], bbox, geometry, em):
                continue
            prose_rows = [
                pb
                for _, pb in prose
                if pb[2] - pb[0] >= 0.35 * page_size[0]
                and abs(_bbox_center_y(pb) - _bbox_center_y(bbox)) <= 8 * em
                and _bbox_axis_overlap_ratio(pb, bbox, axis="x") > 0.5
            ]
            if (
                not numbered
                and not calculus
                and len(members) == 1
                and bbox[3] - bbox[1] < 1.35 * em
                and prose_rows
                and bbox[0] <= statistics.median(pb[0] for pb in prose_rows) + 0.5 * em
            ):
                continue
            if len(component) == 1 and any(
                _bbox_axis_overlap_ratio(bbox, pb, axis="x") >= 0.2
                and _bbox_axis_overlap_ratio(bbox, pb, axis="y") >= 0.2
                and abs(_bbox_center_y(bbox) - _bbox_center_y(pb)) < 0.7 * em
                for _, pb in prose
            ):
                continue
            # 健康原生行不保留修复专用 ink 框；编号与二维结构共同提供等价的保守证据。
            fraction_rule = any(
                rule.orientation == "horizontal"
                and rule.bbox[2] - rule.bbox[0] >= 0.7 * em
                and bbox[0] <= rule.bbox[0] < rule.bbox[2] <= bbox[2] + 0.2 * em
                and bbox[1] + 0.3 * em < rule.bbox[1] < bbox[3] - 0.3 * em
                and any(box[3] <= rule.bbox[1] + 0.35 * em for _, box in members)
                and any(box[1] >= rule.bbox[1] - 0.35 * em for _, box in members)
                for rule in rules
            )
            stacked_fraction = (
                len(members) >= 3
                and any("=" in line.text for line, _ in members)
                and any(
                    above[3] - below[1] <= 0.35 * em
                    and 0.6 * em <= _bbox_center_y(below) - _bbox_center_y(above) <= 2 * em
                    and _bbox_axis_overlap_ratio(above, below, axis="x") >= 0.7
                    and max(above[2] - above[0], below[2] - below[0]) <= 3 * em
                    for _, above in members
                    for _, below in members
                    if above is not below
                )
            )
            if not any(line.ink_bbox is not None for line, _ in members) and not (
                numbered or strong_math or typed_fraction or fraction_rule or stacked_fraction
            ):
                continue
            # 多层分式的上下标可能主导中位字号，用等号所在主行估计整带高度上限。
            relation_heights = [_line_effective_height(line, box) for line, box in members if line.text.strip() == "="]
            component_em = (
                max(em, statistics.median(relation_heights))
                if fraction_rule and relation_heights and frozenset(component) not in initial_groups
                else em
            )
            if bbox[3] - bbox[1] > 8 * component_em or bbox[2] - bbox[0] < 3 * em:
                continue
            # 原生外框可能很松，使用 ink 判断正文是否与公式同处一行；栏间正文不构成宿主。
            corridor = prose_layout.corridor(bbox) if prose_layout is not None else None
            if any(
                _bbox_axis_overlap_ratio(bbox, pb, axis="y") >= 0.15
                and abs(_bbox_center_y(bbox) - _bbox_center_y(pb)) <= 0.7 * em
                and (
                    max(0.0, bbox[0] - pb[2], pb[0] - bbox[2]) <= 3 * em
                    or corridor is not None
                    and corridor[0] <= _bbox_center_x(pb) <= corridor[1]
                )
                for _, pb in prose
            ):
                continue
            local_height = page_size[0] if angle in {90, 270} else page_size[1]
            if _is_formula_component_in_page_margin(bbox, local_height):
                continue
            # 右缘编号可以与公式主体隔开很远；同栏同行且没有正文屏障时唯一绑定。
            marker_peers = [
                (line, box)
                for line, box in candidates
                if line.source_index not in claimed
                and line.source_index not in {member.source_index for member, _ in members}
                and _standalone_formula_number_marker(line.text)
                and box[0] > bbox[2]
                and abs(_bbox_center_y(box) - _bbox_center_y(bbox)) <= 0.6 * em
                and prose_rows
                and abs(box[2] - statistics.median(pb[2] for pb in prose_rows)) <= 2 * em
                and not any(
                    pb[0] >= bbox[2] and pb[2] <= box[0] and _bbox_axis_overlap_ratio(pb, box, axis="y") > 0.1
                    for _, pb in prose
                )
            ]
            # 原分量已有序号时，不再吸收同一水平带内其它算式的序号。
            if len(marker_peers) == 1 and not numbered:
                members.extend(marker_peers)
                claimed.update(line.source_index for line, _ in marker_peers)
            block = _formula_members_to_block(
                members,
                page_size,
                angle,
                include_member_ids=True,
                anchor_source_index=next(
                    (line.source_index for line, _ in members if _standalone_formula_number_marker(line.text)),
                    members[0][0].source_index,
                ),
            )
            if block is not None:
                blocks.append(block)
                claimed.update(line.source_index for line, _ in members)
    return blocks, claimed


def _native_math_word_fragments(line: _LineItem) -> frozenset[str]:
    """批量读取原始字形证据，字符释放后直接复用冻结的数学词集合。"""
    if not line.chars:
        return line.native_math_words
    words = get_native().math_words_owned(line, _LineItem, re.finditer)
    if words is None:
        raise TypeError("Native math words require standard line and character records")
    return words


def _detached_math_line_has_prose(line: _LineItem) -> bool:
    """保留普通词和正文屏障，仅移除有原生字形证据的短变量乘积。"""
    if line.paragraph_terminal and line.text.endswith("▲"):
        # 同行正文已在原生字流阶段确认归属，短数学条件不能重新作为独立显示式种子。
        return True
    words = _native_math_word_fragments(line)
    text = re.sub(r"\b[a-z]{3,4}\b", lambda match: "x" if match.group() in words else match.group(), line.text)
    return _display_math_has_prose(text)


def _has_sentence_words(text: str) -> bool:
    """用独立自然语言词排除正文，数学函数名和变量内部字母不计作句子。"""
    return has_prose(text)


def _build_mixed_body_display_formulas(
    lines: list[_LineItem],
    table_bboxes: list[BBox],
    page_size: tuple[float, float],
) -> tuple[list[dict[str, Any]], set[int]]:
    """在混合字体正文的独立留白带内恢复无编号公式，避免把碎片窄栏当作正文栏。"""

    blocks: list[dict[str, Any]] = []
    claimed: set[int] = set()
    for angle in sorted({line.angle for line in lines}):
        geometry = [
            (line, _rotate_bbox_to_upright(line.bbox, page_size, angle))
            for line in lines
            if line.angle == angle and line.semantic_type is None and not line.paragraph_formula_context
        ]
        width = page_size[1] if angle in {90, 270} else page_size[0]
        body = [
            (line, bbox) for line, bbox in geometry if bbox[2] - bbox[0] >= 0.5 * width and _formula_prefix_has_prose(line.text)
        ]
        # 该补充路径只处理既有 dominant-font 路径缺少稳定正文覆盖的混排页面。
        if sum(line.font_coverage < 0.75 for line, _bbox in body) < 2:
            continue
        height = statistics.median(_line_effective_height(line, bbox) for line, bbox in body)
        body_left = statistics.median(bbox[0] for _line, bbox in body)
        body_right = statistics.median(bbox[2] for _line, bbox in body)
        body_width = body_right - body_left
        barriers = sorted(
            [
                (line, bbox)
                for line, bbox in geometry
                if _formula_prefix_has_prose(line.text)
                and (
                    bbox[2] - bbox[0] >= 0.5 * body_width
                    or len(re.findall(r"[\u3400-\u9fff]", line.text)) >= 2
                    or len(cyrillic_words(prose_residue(line.text))) >= 2
                )
            ],
            key=lambda item: item[1][1],
        )
        for previous, following in zip(barriers, barriers[1:]):
            top, bottom = previous[1][3], following[1][1]
            if not 0.6 * height <= bottom - top <= 8.0 * height:
                continue
            members = [
                (line, bbox)
                for line, bbox in geometry
                if line.source_index not in {previous[0].source_index, following[0].source_index}
                and line.source_index not in claimed
                and bbox[1] >= top - 0.2 * height
                and bbox[3] <= bottom + 0.2 * height
                and bbox[0] >= body_left
                and bbox[2] <= body_right
            ]
            if not members:
                continue
            bbox = _bbox_union_many([box for _line, box in members])
            text = " ".join(line.text for line, _box in members)
            if (
                not any(char in "=∑∫√≤≥<>" for char in text)
                or len(re.findall(r"[\u3400-\u9fff]", text)) >= 2
                or _prose_word_count(text, 4) >= 2
                or not 0.15 * body_width <= bbox[2] - bbox[0] <= 0.8 * body_width
                or abs(_bbox_center_x(bbox) - 0.5 * (body_left + body_right)) > 0.1 * body_width
                or any(
                    _bbox_overlap_in_smaller(line.bbox, table_bbox) > 0 for line, _box in members for table_bbox in table_bboxes
                )
            ):
                continue
            block = _formula_members_to_block(
                members, page_size, angle, include_member_ids=True, anchor_source_index=members[0][0].source_index
            )
            if block is not None:
                blocks.append(block)
                claimed.update(line.source_index for line, _bbox in members)
    return blocks, claimed


def _unmapped_formula_ink_bboxes(chars: list[Char]) -> list[BBox]:
    """原生筛选映射为空白或控制码的高字形几何，不改变公开文本。"""
    from ._native_geometry import glyph_flags

    values = get_native().unmapped_formula_ink(chars, glyph_flags)
    if values is None:
        raise TypeError("Native formula ink requires standard character records")
    return values


def _attach_unmapped_formula_ink(blocks: list[dict[str, Any]], bboxes: list[BBox]) -> None:
    """将紧贴公式且纵向相容的未映射字形唯一认领到公式框。"""

    for bbox in bboxes:
        matches = [
            block
            for block in blocks
            if block.get("type") == "equation"
            and int(block.get("angle", 0)) in {0, 180}
            and _bbox_axis_overlap_ratio(bbox, block["bbox"], axis="y") >= 0.8
            and _bbox_distance(bbox, block["bbox"]) <= 0.25 * (bbox[3] - bbox[1])
            and bbox[1] >= block["bbox"][1] - 2.0
            and bbox[3] <= block["bbox"][3] + 2.0
        ]
        if len(matches) == 1:
            block = matches[0]
            block["bbox"] = _bbox_union(block["bbox"], bbox)
            if block.get("_tight_output_bbox") is not None:
                block["_tight_output_bbox"] = _bbox_union(block["_tight_output_bbox"], bbox)


@_formula_text_feature
def _formula_line_has_math_operator(text: str) -> bool:
    """检查文本行是否具有独立公式常见的数学运算符。"""

    return any(
        character in _FORMULA_OPERATOR_CHARS
        or unicodedata.category(character) == "Sm"
        or "VULGAR FRACTION" in unicodedata.name(character, "")
        for character in text
    )


@_formula_text_feature
def _display_math_has_prose(text: str) -> bool:
    """变量、函数调用及常见数学连接词不构成说明正文，其余完整词和汉字建立屏障。"""
    if len(re.findall(r"[\u3400-\u9fff]", text)) >= 2:
        return True
    # 带数字后缀的完整自然语言词仍是术语，不能因连字符被数学词法器整体消去。
    if any(len(re.findall(r"[a-z]", word)) >= 3 for word in re.findall(r"\b([A-Za-z]{4,})-\d+\b", text)):
        return True
    mathematical_words = {"lim", "sin", "cos", "tan", "log", "exp", "min", "max", "with", "and", "for"}
    residue = prose_residue(text)
    words = re.findall(r"\b([A-Za-z]{3,})\b(?!\s*[(\[])", residue)
    if any(word.lower() not in mathematical_words and not re.fullmatch(r"[a-z]{0,2}[A-Z]{2,}", word) for word in words):
        return True
    # 单个短词常是单位、下标或连接词，需要较长词或多个词共同证明正文。
    cyrillic = cyrillic_words(residue, exclude_calls=True)
    return len(cyrillic) >= 3 or any(len(word) >= 4 for word in cyrillic) or sum(len(word) >= 3 for word in cyrillic) >= 2


@_formula_text_feature
def _formula_prefix_has_prose(prefix: str) -> bool:
    """用通用文字数量识别公式前的正文片段，不依赖特定引导词或标点。"""

    prose_prefix = re.sub(
        r"[({\[（［【｛][^)}\]）］】｝]*[)}\]）］】｝]",
        " ",
        prose_residue(prefix),
    )
    if len(re.findall(r"[\u3400-\u9fff]", prose_prefix)) >= 2:
        return True
    return sum(1 for token in prose_prefix.split() if re.search(r"[A-Za-z]{2,}", token) or cyrillic_words(token)) >= 2


def _formula_component_has_left_prose(
    members: list[tuple[_LineItem, BBox]],
    lane: _TextLane,
    median_height: float,
) -> bool:
    """识别贴栏左缘且在首个运算符前带同行正文的伪行间公式。"""

    for line, bbox in members:
        normalized = unicodedata.normalize("NFKC", line.text).strip()
        operator_positions = [index for index, character in enumerate(normalized) if character in _FORMULA_OPERATOR_CHARS]
        if not operator_positions:
            continue
        prefix = normalized[: min(operator_positions)]
        if not _formula_prefix_has_prose(prefix):
            continue
        if abs(bbox[0] - lane.left) <= 0.75 * median_height:
            return True
    return _fragmented_left_prose(members, lane, median_height)


def _fragmented_left_prose(members: list[tuple[_LineItem, BBox]], lane: _TextLane, median_height: float) -> bool:
    """运算符前的正文被拆成多个 run 时，沿同行邻接找到栏左缘的正文证据。"""
    for line, bbox in members:
        normalized = unicodedata.normalize("NFKC", line.text).strip()
        positions = [index for index, character in enumerate(normalized) if character in _FORMULA_OPERATOR_CHARS]
        if not positions or not _formula_prefix_has_prose(normalized[: min(positions)]):
            continue
        if any(
            other is not line
            and abs(other_bbox[0] - lane.left) <= 0.75 * median_height
            and 0 <= bbox[0] - other_bbox[2] <= 0.75 * median_height
            and _bbox_axis_overlap_ratio(bbox, other_bbox, axis="y") >= 0.7
            for other, other_bbox in members
        ):
            return True
    return False


def restore_leading_inline_fractions(lines: list[_LineItem], rules: list, page_size: tuple[float, float]) -> list[_LineItem]:
    """正文行首的短分子、分母与原生横线共同确认分式，恢复关系并保留字符成员。"""
    remaining = list(lines)
    for numerator in list(lines):
        if (
            numerator not in remaining
            or numerator.angle != 0
            or numerator.semantic_type is not None
            or not re.fullmatch(r"[\dα-ωΑ-Ω+−-]{1,8}", numerator.text.strip())
            or not re.search(r"[α-ωΑ-Ω]", numerator.text)
        ):
            continue
        em = _line_effective_height(numerator, numerator.bbox)
        for denominator in list(remaining):
            if (
                denominator is numerator
                or denominator.angle != 0
                or denominator.semantic_type is not None
                or len(re.findall(r"[\u4e00-\u9fff]", denominator.text)) < 4
                or not re.match(r"^\s*[α-ωΑ-Ω]", denominator.text)
                or not denominator.chars
            ):
                continue
            first = next((char for char in denominator.chars if str(char.get("char", "")).strip()), None)
            ink = _coerce_bbox(first.get("tight_bbox") or first.get("bbox")) if first else None
            if ink is None:
                continue
            separators = [
                rule.bbox
                for rule in rules
                if rule.orientation == "horizontal"
                and 0.5 * (numerator.bbox[2] - numerator.bbox[0]) <= rule.bbox[2] - rule.bbox[0] <= 1.5 * em
                and rule.bbox[0] <= _bbox_center_x(ink) <= rule.bbox[2]
                and numerator.bbox[1] < rule.bbox[1] < ink[3]
                and _bbox_axis_overlap_ratio(rule.bbox, numerator.bbox, axis="x") >= 0.7
                and 0 < ink[3] - numerator.bbox[1] <= 2.5 * em
            ]
            if not separators:
                continue
            preceding = [
                line
                for line in remaining
                if line is not numerator
                and line is not denominator
                and len(line.text) >= 20
                and line.bbox[3] <= numerator.bbox[1] + 0.2 * em
                and numerator.bbox[1] - line.bbox[3] <= em
                and abs(line.bbox[0] - denominator.bbox[0]) <= em
            ]
            if not preceding:
                continue
            merged = _merge_paragraph_formula_members(
                [(numerator, numerator.bbox), (denominator, denominator.bbox)], page_size, em
            )
            merged.text = numerator.text.strip() + "/" + denominator.text.lstrip()
            merged.semantic_type = "text"
            merged.title_suppressed = True
            remaining = [line for line in remaining if line is not numerator and line is not denominator] + [merged]
            break
    return sorted(remaining, key=lambda line: (line.bbox[1], line.bbox[0], line.source_index))


def _merge_paragraph_formula_members(
    members: list[tuple[_LineItem, BBox]], page_size: tuple[float, float], median_height: float
) -> _LineItem:
    """把已确认的行内分式按重叠视觉行恢复顺序，避免字形高度差把正文前缀排到分子之后。"""
    rows: list[list[tuple[_LineItem, BBox]]] = []
    for item in sorted(members, key=lambda item: (item[1][1], item[1][0])):
        match = next(
            (row for row in rows if any(_bbox_axis_overlap_ratio(item[1], other[1], axis="y") >= 0.55 for other in row)),
            None,
        )
        if match is None:
            rows.append([item])
        else:
            match.append(item)
    merged = _merge_overlapping_inline_cluster(members, page_size, median_height, compact_formula_cluster=False)
    merged.text = " ".join(_join_formula_visual_row(row, page_size) for row in rows)
    merged.paragraph_formula_context = True
    merged.formula_candidate_only = False
    return merged


def _formula_component_has_isolated_numbered_fraction(
    members: list[tuple[_LineItem, BBox]],
    lane: _TextLane,
    median_height: float,
    horizontal_rules: list[BBox],
) -> bool:
    """用右侧编号、内部分数线和上下留白确认独立多层公式。"""

    if len(members) < 3 or not horizontal_rules:
        return False
    markers = [(line, bbox) for line, bbox in members if _standalone_formula_number_marker(line.text) is not None]
    if len(markers) != 1:
        return False
    marker_line, marker_bbox = markers[0]
    lane_width = max(0.1, lane.right - lane.left)
    if marker_bbox[2] < lane.right - max(3.0, 0.08 * lane_width) or marker_bbox[2] - marker_bbox[0] > 0.12 * lane_width:
        return False
    body_members = [(line, bbox) for line, bbox in members if line is not marker_line]
    if len(body_members) < 2:
        return False
    body_bbox = _bbox_union_many(
        [bbox for _line, bbox in body_members],
    )
    member_sources = {line.source_index for line, _bbox in members}
    rows_above = [bbox for line, bbox in lane.lines if line.source_index not in member_sources and bbox[3] <= body_bbox[1]]
    rows_below = [bbox for line, bbox in lane.lines if line.source_index not in member_sources and bbox[1] >= body_bbox[3]]
    if not rows_above or not rows_below:
        return False
    gap_above = body_bbox[1] - max(bbox[3] for bbox in rows_above)
    gap_below = min(bbox[1] for bbox in rows_below) - body_bbox[3]
    if min(gap_above, gap_below) < 0.75 * median_height:
        return False

    body_centers = [_bbox_center_y(bbox) for _line, bbox in body_members]
    for rule_bbox in horizontal_rules:
        rule_width = rule_bbox[2] - rule_bbox[0]
        if not (3.0 * median_height <= rule_width <= 0.75 * lane_width):
            continue
        horizontal_overlap = max(
            0.0,
            min(rule_bbox[2], body_bbox[2]) - max(rule_bbox[0], body_bbox[0]),
        )
        if horizontal_overlap < 0.6 * rule_width:
            continue
        rule_center = _bbox_center_y(rule_bbox)
        if any(center <= rule_center - 0.1 * median_height for center in body_centers) and any(
            center >= rule_center + 0.1 * median_height for center in body_centers
        ):
            return True
    return False


def _is_wide_tagged_formula_member(
    anchor_line: _LineItem,
    member_line: _LineItem,
    member_bbox: BBox,
    lane_width: float,
) -> bool:
    """判断独立编号左侧是否为接近满栏的单行公式主体。"""

    member_width = member_bbox[2] - member_bbox[0]
    marker = _standalone_formula_number_marker(anchor_line.text)
    return (
        anchor_line.style_scale_repaired
        and marker is not None
        and _FORMULA_NUMBER_MARKER_RE.fullmatch(marker)
        and 0.75 * lane_width < member_width <= 0.95 * lane_width
        and _formula_line_has_math_operator(member_line.text)
        and len(re.findall(r"[\u3400-\u9fff]", prose_residue(member_line.text))) < 4
        and not _formula_prefix_has_prose(
            re.split(
                f"[{re.escape(''.join(_FORMULA_OPERATOR_CHARS))}]",
                unicodedata.normalize("NFKC", member_line.text),
                maxsplit=1,
            )[0]
        )
    )


def order_equation_markers(blocks):
    """只将同行独立公式编号后置于其主体，正文中的公式引用不参与重排。"""
    result = list(blocks)
    for equation in blocks:
        if equation.get("type") != "equation":
            continue
        box = equation["bbox"]
        em = max(box[3] - box[1], 1)
        for marker in blocks:
            parts = _split_trailing_formula_number(marker.get("content", ""))
            if (
                marker.get("type") != "text"
                or parts is None
                or re.search(r"[^\s.…·•—-]", parts[0])
                or marker["bbox"][0] <= box[2]
                or marker["bbox"][0] - box[2] > 8 * em
                or abs(_bbox_center_y(marker["bbox"]) - _bbox_center_y(box)) > 0.75 * em
            ):
                continue
            if result.index(marker) < result.index(equation):
                result.remove(marker)
                result.insert(result.index(equation) + 1, marker)
    return result


def _recover_number_anchored_inline_display(lines, table_bboxes, page_size):
    """右侧编号、纯数学主体和独立居中带共同确认单行公式，保留编号独立归属。"""
    blocks, claimed = [], set()
    for marker in lines:
        parts = _split_trailing_formula_number(marker.text)
        if parts is None or re.search(r"[^\s.…·•—-]", parts[0]) or marker.angle != 0:
            continue
        em = max(marker.effective_height, 1)
        members = [
            line
            for line in lines
            if line is not marker
            and line.angle == marker.angle
            and line.source_index not in claimed
            and line.semantic_type is None
            and abs(_bbox_center_y(line.bbox) - _bbox_center_y(marker.bbox)) <= 0.65 * em
            and line.bbox[2] < marker.bbox[0]
            and marker.bbox[0] - line.bbox[2] <= 16 * em
        ]
        if not members:
            continue
        text = " ".join(line.text for line in sorted(members, key=lambda line: line.bbox[0]))
        box = _bbox_union_many([line.bbox for line in members])
        if (
            "=" not in text
            or not re.search(r"[+−*/×÷-]", text)
            or re.search(r"[\u3400-\u9fff]|[A-Za-z]{4,}", text)
            or not 0.08 * page_size[0] <= box[2] - box[0] <= 0.6 * page_size[0]
            or abs(_bbox_center_x(box) - 0.5 * page_size[0]) > 0.2 * page_size[0]
            or box[3] - box[1] > 2 * em
            or any(_bbox_intersects(box, table) for table in table_bboxes)
        ):
            continue
        block = _formula_members_to_block(
            [(line, line.bbox) for line in members],
            page_size,
            0,
            anchor_source_index=members[0].source_index,
            include_member_ids=True,
        )
        if block is not None:
            blocks.append(block)
            claimed.update(line.source_index for line in members)
    return blocks, claimed


def _is_single_line_numbered_formula(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    median_height: float,
) -> bool:
    """识别公式主体与右侧编号已落在同一原生文本行的情形。"""

    line, bbox = candidate
    if not line.style_scale_repaired:
        return False
    parts = _split_trailing_formula_number(line.text)
    if parts is None:
        return False
    prefix, marker = parts
    if not prefix or not _FORMULA_NUMBER_MARKER_RE.fullmatch(marker) or not _formula_line_has_math_operator(prefix):
        return False
    lane_width = max(0.1, lane.right - lane.left)
    width_ratio = (bbox[2] - bbox[0]) / lane_width
    if not 0.12 <= width_ratio <= 0.98:
        return False
    if abs(_bbox_center_x(bbox) - 0.5 * (lane.left + lane.right)) > 0.2 * lane_width:
        return False
    if bbox[3] - bbox[1] > 4.0 * median_height:
        return False
    return not _is_hanging_indent_tail_line(
        candidate,
        lane,
        median_height,
    )


def _expand_single_line_numbered_formula_members(
    core: tuple[_LineItem, BBox],
    lane: _TextLane,
    claimed_source_indices: set[int],
    table_bboxes: list[BBox],
    dominant_body_font: tuple[str, int] | None,
    median_height: float,
) -> list[tuple[_LineItem, BBox]]:
    """为已带编号的公式核心吸收同栏连通的等号前缀和窄分式碎片。"""

    core_line, core_bbox = core
    lane_width = max(0.1, lane.right - lane.left)
    candidates = []
    for candidate_line, candidate_bbox in lane.lines:
        if (
            candidate_line.source_index == core_line.source_index
            or candidate_line.source_index in claimed_source_indices
            or candidate_bbox[2] - candidate_bbox[0] > 0.35 * lane_width
            or _is_formula_body_barrier(
                (candidate_line, candidate_bbox),
                lane,
                dominant_body_font,
                median_height,
            )
            or _is_formula_title_barrier(
                (candidate_line, candidate_bbox),
                lane,
                dominant_body_font,
                median_height,
            )
        ):
            continue
        narrow_fragment = (
            candidate_bbox[2] - candidate_bbox[0] <= 1.5 * median_height
            and core_bbox[0] - median_height <= _bbox_center_x(candidate_bbox) <= core_bbox[2] + median_height
        )
        if not (
            _formula_line_has_math_operator(candidate_line.text)
            or candidate_line.compact_formula_cluster
            or candidate_line.formula_candidate_only
            or narrow_fragment
        ):
            continue
        if not _formula_lines_are_connected(
            core_line,
            core_bbox,
            candidate_line,
            candidate_bbox,
            table_bboxes,
        ):
            continue
        candidates.append(
            (candidate_line, candidate_bbox),
        )

    members = [core, *candidates]
    member_sources = {line.source_index for line, _bbox in members}
    changed = True
    while changed:
        changed = False
        for candidate in lane.lines:
            candidate_line, candidate_bbox = candidate
            if (
                candidate_line.source_index in member_sources
                or candidate_line.source_index in claimed_source_indices
                or candidate_bbox[2] - candidate_bbox[0] > 0.35 * lane_width
                or _is_formula_body_barrier(
                    candidate,
                    lane,
                    dominant_body_font,
                    median_height,
                )
                or _is_formula_title_barrier(
                    candidate,
                    lane,
                    dominant_body_font,
                    median_height,
                )
            ):
                continue
            if any(
                _formula_lines_are_connected(
                    member_line,
                    member_bbox,
                    candidate_line,
                    candidate_bbox,
                    table_bboxes,
                )
                for member_line, member_bbox in members
            ) and (
                _formula_line_has_math_operator(candidate_line.text)
                or candidate_line.compact_formula_cluster
                or candidate_line.formula_candidate_only
                or candidate_bbox[2] - candidate_bbox[0] <= 1.5 * median_height
            ):
                members.append(candidate)
                member_sources.add(candidate_line.source_index)
                changed = True
    return members


def _build_split_visual_row_formula_blocks(
    lines: list[_LineItem],
    table_bboxes: list[BBox],
    page_size: tuple[float, float],
) -> tuple[list[dict[str, Any]], set[int]]:
    """在栏带推断前恢复同一视觉行中带右侧编号的多字体公式。"""

    row_groups: dict[tuple[int, int], list[_LineItem]] = {}
    for line in lines:
        if line.visual_row_id is None or not line.split_from_row:
            continue
        row_groups.setdefault((line.angle, line.visual_row_id), []).append(line)

    blocks: list[dict[str, Any]] = []
    claimed: set[int] = set()
    for (angle, _row_id), members in row_groups.items():
        if len(members) < 3:
            continue
        markers = [member for member in members if _standalone_formula_number_marker(member.text) is not None]
        if len(markers) != 1:
            continue
        marker = markers[0]
        if any(_bbox_intersects(member.bbox, table_bbox) for member in members for table_bbox in table_bboxes):
            continue
        local_members = [
            (
                member,
                _rotate_bbox_to_upright(
                    member.bbox,
                    page_size,
                    angle,
                ),
            )
            for member in members
        ]
        marker_bbox = next(bbox for member, bbox in local_members if member is marker)
        body_members = [(member, bbox) for member, bbox in local_members if member is not marker]
        if not body_members or marker_bbox[0] <= max(_bbox_center_x(bbox) for _member, bbox in body_members):
            continue
        median_height = statistics.median(_line_effective_height(member, bbox) for member, bbox in local_members)
        row_center = statistics.median(_bbox_center_y(bbox) for _member, bbox in local_members)
        if any(abs(_bbox_center_y(bbox) - row_center) > 0.75 * median_height for _member, bbox in local_members):
            continue
        body_fonts = {member.font_signature for member, _bbox in body_members if member.font_signature is not None}
        has_math_typography = len(body_fonts) >= 2 or any(
            member.compact_formula_cluster or member.font_coverage < 0.8 for member, _bbox in body_members
        )
        if not has_math_typography:
            continue
        body_bbox = _bbox_union_many([bbox for _member, bbox in body_members])
        body_width = max(0.1, body_bbox[2] - body_bbox[0])
        # 同行成员可能只是分式尾部；窄尾部不能压低外部公式片段的宽度容差，
        # 否则会提前认领分母、右括号和编号，使左侧公式主体落回普通文本。
        nearby_fragment_width_limit = max(
            0.65 * body_width,
            3.0 * median_height,
        )
        member_ids = {id(member) for member in members}
        has_nearby_formula_fragment = False
        for other in lines:
            if id(other) in member_ids or other.angle != angle:
                continue
            other_bbox = _rotate_bbox_to_upright(
                other.bbox,
                page_size,
                angle,
            )
            vertical_gap = max(
                0.0,
                max(other_bbox[1], body_bbox[1]) - min(other_bbox[3], body_bbox[3]),
            )
            if (
                vertical_gap <= 0.75 * median_height
                and other_bbox[2] - other_bbox[0] <= nearby_fragment_width_limit
                and max(
                    0.0,
                    max(other_bbox[0], body_bbox[0]) - min(other_bbox[2], body_bbox[2]),
                )
                <= median_height
            ):
                has_nearby_formula_fragment = True
                break
        if has_nearby_formula_fragment:
            continue
        block = _formula_members_to_block(
            local_members,
            page_size,
            angle,
            include_member_ids=True,
            anchor_source_index=marker.source_index,
        )
        if block is None:
            continue
        local_bbox = _bbox_union_many([bbox for _member, bbox in local_members])
        local_page_height = page_size[0] if angle in {90, 270} else page_size[1]
        if _is_formula_component_in_page_margin(
            local_bbox,
            local_page_height,
        ):
            continue
        blocks.append(block)
        claimed.update(member.source_index for member in members)
    return blocks, claimed


def _is_isolated_compact_formula_cluster(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    median_height: float,
) -> bool:
    """用上下正文邻行确认紧凑二维文本簇是独立行间公式。"""

    line, bbox = candidate
    if not line.compact_formula_cluster:
        return False
    lane_width = max(0.1, lane.right - lane.left)
    if bbox[2] - bbox[0] > 0.6 * lane_width:
        return False
    if bbox[3] - bbox[1] > 3.0 * median_height:
        return False
    center_delta_ratio = abs(_bbox_center_x(bbox) - 0.5 * (lane.left + lane.right)) / lane_width
    left_indent_ratio = (bbox[0] - lane.left) / lane_width
    right_blank_ratio = (lane.right - bbox[2]) / lane_width
    # 部分期刊把独立公式按固定左缩进排版；同时要求右侧大留白，排除贴栏正文。
    deliberately_left_indented = 0.03 <= left_indent_ratio <= 0.25 and right_blank_ratio >= 0.35
    if center_delta_ratio > 0.2 and not deliberately_left_indented:
        return False

    candidate_center = _bbox_center_y(bbox)
    body_rows = [
        item
        for item in lane.lines
        if item[0].source_index != line.source_index
        and item[1][2] - item[1][0] >= 0.45 * lane_width
        and 0.8 * median_height <= _line_effective_height(*item) <= 1.25 * median_height
    ]
    rows_above = [item for item in body_rows if _bbox_center_y(item[1]) < candidate_center]
    rows_below = [item for item in body_rows if _bbox_center_y(item[1]) > candidate_center]
    if not rows_above or not rows_below:
        return False
    previous = max(rows_above, key=lambda item: _bbox_center_y(item[1]))
    following = min(rows_below, key=lambda item: _bbox_center_y(item[1]))
    return (
        candidate_center - _bbox_center_y(previous[1]) <= 8.0 * median_height
        and _bbox_center_y(following[1]) - candidate_center <= 8.0 * median_height
    )


def _compact_cluster_has_nearby_number_anchor(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    median_height: float,
) -> bool:
    """检测紧凑公式右侧的独立编号，保留给既有空间锚点统一扩张。"""

    line, bbox = candidate
    return any(
        other_line.source_index != line.source_index
        and _standalone_formula_number_marker(other_line.text) is not None
        and other_bbox[0] > _bbox_center_x(bbox)
        and abs(_bbox_center_y(other_bbox) - _bbox_center_y(bbox)) <= 2.5 * median_height
        for other_line, other_bbox in lane.lines
    )


def _is_isolated_unnumbered_formula_line(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    median_height: float,
    dominant_body_font: tuple[str, int] | None,
) -> bool:
    """用低正文覆盖的数学排版和上下正文邻接识别无编号行间公式。"""

    line, bbox = candidate
    if (
        line.compact_formula_cluster
        or not _formula_line_has_math_operator(line.text)
        or dominant_body_font is None
        or line.font_signature is None
        or line.font_signature == dominant_body_font
        or line.font_coverage >= 0.75
    ):
        return False
    lane_width = max(0.1, lane.right - lane.left)
    line_width = bbox[2] - bbox[0]
    if not 0.15 * lane_width <= line_width <= 0.8 * lane_width:
        return False
    if abs(_bbox_center_x(bbox) - 0.5 * (lane.left + lane.right)) > 0.08 * lane_width:
        return False
    if bbox[3] - bbox[1] > 1.8 * median_height:
        return False
    if _is_hanging_indent_tail_line(candidate, lane, median_height):
        return False
    candidate_center = _bbox_center_y(bbox)
    if any(
        other_line.source_index != line.source_index
        and _standalone_formula_number_marker(other_line.text) is not None
        and abs(_bbox_center_y(other_bbox) - candidate_center) <= 4.0 * median_height
        for other_line, other_bbox in lane.lines
    ) or _has_nearby_punctuated_formula_number_anchor(
        candidate,
        lane,
        median_height,
    ):
        return False
    body_rows = [
        item
        for item in lane.lines
        if item[0].source_index != line.source_index
        and item[0].font_signature == dominant_body_font
        and item[0].font_coverage >= 0.75
        and item[1][2] - item[1][0] >= 0.45 * lane_width
        and 0.8 * median_height <= _line_effective_height(*item) <= 1.25 * median_height
    ]
    rows_above = [item for item in body_rows if _bbox_center_y(item[1]) < candidate_center]
    rows_below = [item for item in body_rows if _bbox_center_y(item[1]) > candidate_center]
    if not rows_above or not rows_below:
        return False
    previous = max(rows_above, key=lambda item: _bbox_center_y(item[1]))
    following = min(rows_below, key=lambda item: _bbox_center_y(item[1]))
    return (
        candidate_center - _bbox_center_y(previous[1]) <= 4.0 * median_height
        and _bbox_center_y(following[1]) - candidate_center <= 4.0 * median_height
    )


def _is_hanging_indent_tail_line(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    median_height: float,
) -> bool:
    """用相邻行缩进、字体和节奏识别参考条目的悬挂缩进尾行。"""

    line, bbox = candidate
    if line.font_signature is None:
        return False
    candidate_center = _bbox_center_y(bbox)
    rows_above = [
        item for item in lane.lines if item[0].source_index != line.source_index and _bbox_center_y(item[1]) < candidate_center
    ]
    rows_below = [
        item for item in lane.lines if item[0].source_index != line.source_index and _bbox_center_y(item[1]) > candidate_center
    ]
    if not rows_above or not rows_below:
        return False
    previous = max(rows_above, key=lambda item: _bbox_center_y(item[1]))
    following = min(rows_below, key=lambda item: _bbox_center_y(item[1]))
    previous_line, previous_bbox = previous
    _following_line, following_bbox = following
    previous_pitch = candidate_center - _bbox_center_y(previous_bbox)
    following_pitch = _bbox_center_y(following_bbox) - candidate_center
    lane_width = max(0.1, lane.right - lane.left)
    candidate_width = bbox[2] - bbox[0]
    previous_width = previous_bbox[2] - previous_bbox[0]
    return (
        previous_line.font_signature == line.font_signature
        and abs(previous_bbox[0] - bbox[0]) <= 0.5 * median_height
        and candidate_width <= 0.9 * previous_width
        and 0.65 * median_height <= previous_pitch <= 1.6 * median_height
        and 0.65 * median_height <= following_pitch <= 1.6 * median_height
        and following_bbox[0] <= bbox[0] - 1.5 * median_height
        and following_bbox[2] - following_bbox[0] >= 0.75 * lane_width
    )


def _has_nearby_punctuated_formula_number_anchor(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    median_height: float,
) -> bool:
    """识别同一公式带右侧仅带标点前缀的编号，避免分式上下行被提前认领。"""

    line, bbox = candidate
    for other_line, other_bbox in lane.lines:
        if other_line.source_index == line.source_index:
            continue
        parts = _split_trailing_formula_number(other_line.text)
        if parts is None:
            continue
        prefix, _marker = parts
        compact_prefix = prefix.strip()
        if not compact_prefix or len(compact_prefix) > 3 or any(character.isalnum() for character in compact_prefix):
            continue
        vertical_gap = max(
            0.0,
            max(other_bbox[1], bbox[1]) - min(other_bbox[3], bbox[3]),
        )
        horizontal_gap = max(0.0, other_bbox[0] - bbox[2])
        if (
            other_bbox[0] >= bbox[2] - 0.5 * median_height
            and vertical_gap <= 0.75 * median_height
            and horizontal_gap <= 4.0 * median_height
        ):
            return True
    return False


def _find_repeated_formula_number_anchors(
    lane: _TextLane,
    median_height: float,
    body_interval: tuple[float, float] | None,
) -> list[_FormulaAnchor]:
    """用栏右缘重复编号恢复正文区间之外的行间公式锚点。"""
    lane_width = max(0.1, lane.right - lane.left)
    markers = [
        (line, bbox)
        for line, bbox in lane.lines
        if (parts := _split_trailing_formula_number(line.text)) is not None
        and not parts[0]
        and abs(lane.right - bbox[2]) <= max(3.0, 0.02 * lane_width)
    ]
    output: list[_FormulaAnchor] = []
    for line, bbox in markers:
        if not any(
            other_line.source_index != line.source_index
            and abs(_bbox_center_y(other_bbox) - _bbox_center_y(bbox)) <= 6.0 * median_height
            for other_line, other_bbox in markers
        ):
            continue
        line_height = _line_effective_height(line, bbox)
        left_peers = [
            (other_line, other_bbox)
            for other_line, other_bbox in lane.lines
            if other_line.source_index != line.source_index
            and _bbox_center_x(other_bbox) < bbox[0]
            and _formula_detached_seed_vertical_match(
                bbox,
                line_height,
                other_bbox,
                _line_effective_height(other_line, other_bbox),
            )
        ]
        if len(left_peers) < 2 or not any(
            peer.formula_candidate_only or peer.compact_formula_cluster or peer.font_coverage < 0.75
            for peer, _peer_bbox in left_peers
        ):
            continue
        center_y = _bbox_center_y(bbox)
        detached_above = body_interval is None or center_y < body_interval[0]
        detached_below = body_interval is not None and center_y > body_interval[1]
        output.append(
            _FormulaAnchor(
                line=line,
                bbox=bbox,
                detached_below_body=detached_below,
                detached_above_body=detached_above,
                repeated_number_band=True,
            )
        )
    return output


def _find_formula_spatial_anchors(
    lane: _TextLane,
    median_height: float,
    dominant_body_font: tuple[str, int] | None = None,
) -> list[_FormulaAnchor]:
    """查找栏带右缘短块或带编号后缀的非正文字体公式锚点。"""

    lane_width = max(0.1, lane.right - lane.left)
    body_interval = _formula_lane_body_interval(lane, median_height)
    repeated_anchors = _find_repeated_formula_number_anchors(
        lane,
        median_height,
        body_interval,
    )
    if body_interval is None:
        return _deduplicate_formula_anchors(repeated_anchors, median_height)
    body_top, body_bottom = body_interval
    anchors: list[_FormulaAnchor] = list(repeated_anchors)
    repeated_sources = {anchor.line.source_index for anchor in repeated_anchors}
    for line, bbox in lane.lines:
        if line.source_index in repeated_sources:
            continue
        line_height = _line_effective_height(line, bbox)
        line_width = bbox[2] - bbox[0]
        is_short_right_anchor = line_width <= max(4.0 * line_height, 0.12 * lane_width)
        has_formula_number_suffix = _split_trailing_formula_number(line.text) is not None
        is_wide_numbered_anchor = (
            has_formula_number_suffix
            and line_width <= 0.75 * lane_width
            and dominant_body_font is not None
            and (line.font_signature != dominant_body_font or line.font_coverage < 0.75)
        )
        if not is_short_right_anchor and not is_wide_numbered_anchor:
            continue
        same_row_fragments = [
            other_line
            for other_line, _other_bbox in lane.lines
            if line.visual_row_id is not None
            and other_line.visual_row_id == line.visual_row_id
            and (line.split_from_row or other_line.split_from_row)
        ]
        if len(same_row_fragments) >= 3 and not any(
            other_line.font_coverage < 0.75
            or (dominant_body_font is not None and other_line.font_signature != dominant_body_font)
            for other_line in same_row_fragments
            if other_line.source_index != line.source_index
        ):
            # 一条粗行被多个大空格拆成密集词组时更像普通排版行，不能把末词当作公式编号锚点。
            continue
        if _split_visual_row_has_prose_continuation(
            lane,
            line,
            same_row_fragments,
            median_height,
        ):
            continue
        if abs(lane.right - bbox[2]) > max(3.0, 0.02 * lane_width):
            continue
        center_y = _bbox_center_y(bbox)
        detached_below_body = body_bottom < center_y <= body_bottom + 6.0 * median_height
        detached_above_body = body_top - 6.0 * median_height <= center_y < body_top
        if not body_top <= center_y <= body_bottom and not detached_below_body and not detached_above_body:
            continue
        left_peers = [
            (other_line, other_bbox)
            for other_line, other_bbox in lane.lines
            if other_line.source_index != line.source_index
            and (
                other_bbox[2] - other_bbox[0] <= 0.75 * lane_width
                or _is_wide_tagged_formula_member(
                    line,
                    other_line,
                    other_bbox,
                    lane_width,
                )
            )
            and _bbox_center_x(other_bbox) < bbox[0]
            and (
                _formula_detached_seed_vertical_match(
                    bbox,
                    line_height,
                    other_bbox,
                    _line_effective_height(other_line, other_bbox),
                )
                if detached_below_body
                or detached_above_body
                or _is_wide_tagged_formula_member(
                    line,
                    other_line,
                    other_bbox,
                    lane_width,
                )
                else _formula_seed_vertical_match(
                    bbox,
                    line_height,
                    other_bbox,
                    _line_effective_height(other_line, other_bbox),
                )
            )
        ]
        if is_short_right_anchor and not has_formula_number_suffix:
            if (
                re.fullmatch(r"[A-Za-z]{3,}[.,]?", line.text.strip())
                and line.font_coverage >= 0.75
                and left_peers
                and all(
                    re.fullmatch(r"\d+[.,]?", peer.text.strip())
                    and peer.font_signature == line.font_signature
                    or _display_math_has_prose(peer.text)
                    and not _formula_line_has_math_operator(peer.text)
                    for peer, _bounds in left_peers
                )
            ):
                # 页号与同字体普通词语构成边缘排版行，空间分离不提供数学证据。
                continue
            if (
                left_peers
                and line.font_coverage >= 0.75
                and re.fullmatch(r"(?:[A-Za-z]{2,}|[\u0400-\u04ff]{2,})[.,;:]?", line.text.strip())
                and any(ch.islower() for ch in line.text)
                and all(
                    peer.font_coverage >= 0.75
                    and not _formula_line_has_math_operator(peer.text)
                    and (
                        re.fullmatch(r"\d+[.,]?", peer.text.strip())
                        and peer.font_signature == line.font_signature
                        or re.fullmatch(r"[A-Za-z\u0400-\u04ff][A-Za-z\u0400-\u04ff\s:.,;-]*", peer.text.strip())
                    )
                    for peer, _ in left_peers
                )
            ):
                # 两端对齐的正文可能以异字体开头，左侧同排需已有明确正文词证据。
                left_text = " ".join(peer.text for peer, _ in left_peers)
                if _display_math_has_prose(left_text):
                    continue
            # 非编号短锚点必须与左侧主体真正分离；分母字符与正文横向重叠时不能扩张成公式。
            if any(_bbox_axis_overlap_ratio(bbox, other_bbox, axis="x") >= 0.5 for _other_line, other_bbox in left_peers):
                continue
            minimum_gap = max(0.5, 0.1 * line_height)
            if not any(bbox[0] - other_bbox[2] >= minimum_gap for _other_line, other_bbox in left_peers):
                continue
        if left_peers:
            anchors.append(
                _FormulaAnchor(
                    line=line,
                    bbox=bbox,
                    detached_below_body=detached_below_body,
                    detached_above_body=detached_above_body,
                )
            )
    return _deduplicate_formula_anchors(anchors, median_height)


def _split_visual_row_has_prose_continuation(
    lane: _TextLane,
    anchor_line: _LineItem,
    same_row_fragments: list[_LineItem],
    median_height: float,
) -> bool:
    """识别覆盖大部分栏宽且紧接下一正文行的同行拆分文本。"""

    if len(same_row_fragments) < 3 or anchor_line.visual_row_id is None:
        return False
    fragment_sources = {line.source_index for line in same_row_fragments}
    fragment_geometry = [(line, bbox) for line, bbox in lane.lines if line.source_index in fragment_sources]
    if len(fragment_geometry) < 3:
        return False
    lane_width = max(0.1, lane.right - lane.left)
    row_bbox = _bbox_union_many([bbox for _line, bbox in fragment_geometry])
    if row_bbox[2] - row_bbox[0] < 0.75 * lane_width:
        return False
    if (
        abs(row_bbox[0] - lane.left) <= 0.75 * median_height
        and re.fullmatch(r"(?:[A-Za-z]{4,}|[\u0400-\u04ff]{4,})[.,]?", anchor_line.text.strip())
        and _display_math_has_prose(anchor_line.text)
        and not any(_formula_line_has_math_operator(line.text) for line, _ in fragment_geometry)
    ):
        # 排除真正数学带旁被宽松字距切开的正文，保留普通段落已有的重组路径。
        word_centers = [
            _bbox_center_y(bbox)
            for line, bbox in fragment_geometry
            if re.fullmatch(r"(?:[A-Za-z]{4,}|[\u0400-\u04ff]{4,})[.,]?", line.text.strip())
            and _display_math_has_prose(line.text)
            and 0.75 * median_height <= _line_effective_height(line, bbox) <= 1.3 * median_height
        ]
        if len(word_centers) >= 3 and max(word_centers) - min(word_centers) <= 0.25 * median_height:
            visual_center = _bbox_center_y(row_bbox)
            if any(
                line.source_index not in fragment_sources
                and line.visual_row_id != anchor_line.visual_row_id
                and abs(_bbox_center_y(bbox) - visual_center) >= 0.5 * median_height
                and max(0.0, row_bbox[1] - bbox[3], bbox[1] - row_bbox[3]) <= 2.0 * median_height
                and _formula_line_has_math_operator(line.text)
                for line, bbox in lane.lines
            ):
                return True
    row_center = statistics.median(_bbox_center_y(bbox) for _line, bbox in fragment_geometry)
    if any(
        abs(_bbox_center_y(bbox) - row_center) > 0.25 * median_height
        or not 0.7 * median_height <= _line_effective_height(line, bbox) <= 1.3 * median_height
        for line, bbox in fragment_geometry
    ):
        return False
    following_rows = [
        (line, bbox)
        for line, bbox in lane.lines
        if line.source_index not in fragment_sources and _bbox_center_y(bbox) > row_center + 0.5 * median_height
    ]
    if not following_rows:
        return False
    following_line, following_bbox = min(
        following_rows,
        key=lambda item: (_bbox_center_y(item[1]), item[1][0]),
    )
    following_height = _line_effective_height(
        following_line,
        following_bbox,
    )
    return (
        following_bbox[2] - following_bbox[0] >= 0.6 * lane_width
        and abs(following_bbox[0] - lane.left) <= 0.75 * median_height
        and 0.75 * median_height <= following_height <= 1.3 * median_height
        and following_bbox[1] - row_bbox[3] <= 1.25 * median_height
    )


def _infer_formula_body_font(
    lane: _TextLane,
    median_height: float,
) -> tuple[str, int] | None:
    """从栏内常规宽正文行推断 dominant font，供公式扩张排除正文前缀。"""

    lane_width = max(0.1, lane.right - lane.left)
    font_counts: dict[tuple[str, int], int] = {}
    for line, bbox in lane.lines:
        line_height = _line_effective_height(line, bbox)
        if bbox[2] - bbox[0] < 0.35 * lane_width:
            continue
        if not 0.8 * median_height <= line_height <= 1.25 * median_height:
            continue
        if line.font_signature is None or line.font_coverage < 0.75:
            continue
        font_counts[line.font_signature] = font_counts.get(line.font_signature, 0) + 1
    if not font_counts:
        return None
    return max(font_counts.items(), key=lambda item: (item[1], item[0]))[0]


def _formula_lane_body_interval(
    lane: _TextLane,
    median_height: float,
) -> tuple[float, float] | None:
    """用连续出现的常规宽行确定栏带正文纵向范围，排除孤立页眉。"""

    lane_width = max(0.1, lane.right - lane.left)
    body_lines = sorted(
        (item for item in lane.lines if item[1][2] - item[1][0] >= max(4.0 * _line_effective_height(*item), 0.35 * lane_width)),
        key=lambda item: (item[1][1], item[1][0]),
    )
    if len(body_lines) < 3:
        return None
    dense_lines: list[tuple[_LineItem, BBox]] = []
    for index, item in enumerate(body_lines):
        has_close_previous = index > 0 and item[1][1] - body_lines[index - 1][1][3] <= 1.5 * median_height
        has_close_next = index + 1 < len(body_lines) and body_lines[index + 1][1][1] - item[1][3] <= 1.5 * median_height
        if has_close_previous or has_close_next:
            dense_lines.append(item)
    if len(dense_lines) < 3:
        return None
    return (
        min(bbox[1] for _line, bbox in dense_lines),
        max(bbox[3] for _line, bbox in dense_lines),
    )


def _deduplicate_formula_anchors(
    anchors: list[_FormulaAnchor],
    median_height: float,
) -> list[_FormulaAnchor]:
    """同一高度出现多个右缘短块时只保留最靠右的空间锚点。"""

    if not anchors:
        return []
    output: list[_FormulaAnchor] = []
    tolerance = max(1.5, 0.35 * median_height)
    for anchor in sorted(anchors, key=lambda item: (_bbox_center_y(item.bbox), -item.bbox[2])):
        if output and abs(_bbox_center_y(anchor.bbox) - _bbox_center_y(output[-1].bbox)) <= tolerance:
            if (anchor.bbox[2], -anchor.bbox[0]) > (output[-1].bbox[2], -output[-1].bbox[0]):
                output[-1] = anchor
            continue
        output.append(anchor)
    return output


def _grow_formula_spatial_component(
    lane: _TextLane,
    anchor: _FormulaAnchor,
    band_top: float,
    band_bottom: float,
    claimed_source_indices: set[int],
    table_bboxes: list[BBox],
    dominant_body_font: tuple[str, int] | None,
    median_height: float,
) -> list[tuple[_LineItem, BBox]]:
    """从右缘锚点的左侧首批成员出发，按二维邻接扩展公式分量。"""

    anchor_line, anchor_bbox = anchor.line, anchor.bbox
    anchor_geometry = (anchor_line, anchor_bbox)
    lane_width = max(0.1, lane.right - lane.left)
    candidates = [
        item
        for item in lane.lines
        if item[0].source_index not in claimed_source_indices
        and (
            item[1][2] - item[1][0] <= 0.8 * lane_width
            or _is_wide_tagged_formula_member(
                anchor_line,
                item[0],
                item[1],
                lane_width,
            )
        )
        and band_top <= _bbox_center_y(item[1]) <= band_bottom
        and not _is_formula_body_barrier(
            item,
            lane,
            dominant_body_font,
            median_height,
        )
        and not _is_formula_title_barrier(
            item,
            lane,
            dominant_body_font,
            median_height,
        )
        and not _is_formula_body_prefix(
            item,
            lane,
            anchor_geometry,
            dominant_body_font,
            median_height,
            minimum_font_coverage=0.5 if anchor.repeated_number_band else 0.75,
        )
    ]
    seeds = [
        item
        for item in candidates
        if item[0].source_index != anchor_line.source_index
        and _bbox_center_x(item[1]) < anchor_bbox[0]
        and (
            _formula_detached_seed_vertical_match(
                anchor_bbox,
                _line_effective_height(anchor_line, anchor_bbox),
                item[1],
                _line_effective_height(*item),
            )
            if anchor.detached_below_body
            or anchor.detached_above_body
            or _is_wide_tagged_formula_member(
                anchor_line,
                item[0],
                item[1],
                lane_width,
            )
            else _formula_seed_vertical_match(
                anchor_bbox,
                _line_effective_height(anchor_line, anchor_bbox),
                item[1],
                _line_effective_height(*item),
            )
        )
        and not _connection_crosses_table(anchor_line.bbox, item[0].bbox, table_bboxes)
    ]
    if not seeds:
        return []

    members = [anchor_geometry, *seeds]
    return [*members, *_grow_formula_component_native(members, candidates, table_bboxes)]


def _grow_formula_component_native(members, candidates, table_bboxes):
    """规范化源索引后执行原生连通扫描，业务种子和表格屏障保持不变。"""
    items = [*members, *candidates]
    sources, angles = {}, {}
    records = [
        (
            bbox,
            line.bbox,
            _line_effective_height(line, bbox),
            angles.setdefault(line.angle, len(angles)),
            sources.setdefault(line.source_index, len(sources)),
        )
        for line, bbox in items
    ]
    additions = get_native().grow_formula_component(records, len(members), table_bboxes)
    return [items[index] for index in additions]


def _is_formula_body_barrier(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    dominant_body_font: tuple[str, int] | None,
    median_height: float,
) -> bool:
    """识别具有稳定正文排版的行，阻止公式分量吸收正文尾行。"""

    line, bbox = candidate
    if not line.style_scale_repaired:
        if dominant_body_font is None:
            return False
        line_height = _line_effective_height(line, bbox)
        lane_width = max(0.1, lane.right - lane.left)
        return (
            line.font_signature == dominant_body_font
            and line.font_coverage >= 0.75
            and bbox[2] - bbox[0] >= 0.3 * lane_width
            and 0.8 * median_height <= line_height <= 1.25 * median_height
        )
    lane_width = max(0.1, lane.right - lane.left)
    body_style_scales = [
        _line_style_scale(other_line, other_bbox)
        for other_line, other_bbox in lane.lines
        if other_bbox[2] - other_bbox[0] >= 0.35 * lane_width and not _formula_line_has_math_operator(other_line.text)
    ]
    body_scale = statistics.median(body_style_scales) if body_style_scales else median_height
    line_scale = _line_style_scale(line, bbox)
    line_width = bbox[2] - bbox[0]
    left_aligned = abs(bbox[0] - lane.left) <= max(3.0, 0.75 * body_scale)
    return (
        not _formula_line_has_math_operator(line.text)
        and (line_width >= 0.3 * lane_width or (left_aligned and line_width >= 0.08 * lane_width))
        and 0.75 * body_scale <= line_scale <= 1.35 * body_scale
        and (
            (dominant_body_font is not None and line.font_signature == dominant_body_font and line.font_coverage >= 0.75)
            or left_aligned
        )
    )


def _is_formula_title_barrier(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    dominant_body_font: tuple[str, int] | None,
    median_height: float,
) -> bool:
    """用左对齐、字号突变和字体变化隔离公式下方的章节标题。"""

    if dominant_body_font is None:
        return False
    line, bbox = candidate
    lane_width = max(0.1, lane.right - lane.left)
    line_height = _line_effective_height(line, bbox)
    return (
        line.font_signature is not None
        and line.font_signature != dominant_body_font
        and line.font_coverage >= 0.75
        and 1.1 * median_height <= line_height <= 1.6 * median_height
        and bbox[2] - bbox[0] >= 0.25 * lane_width
        and abs(bbox[0] - lane.left) <= median_height
    )


def _is_formula_body_prefix(
    candidate: tuple[_LineItem, BBox],
    lane: _TextLane,
    anchor: tuple[_LineItem, BBox],
    dominant_body_font: tuple[str, int] | None,
    median_height: float,
    *,
    minimum_font_coverage: float = 0.75,
) -> bool:
    """识别锚点上方左对齐的常规正文行，防止公式空间扩张越界认领。"""

    line, bbox = candidate
    anchor_line, anchor_bbox = anchor
    if line.formula_candidate_only:
        return False
    line_height = _line_effective_height(line, bbox)
    anchor_height = _line_effective_height(anchor_line, anchor_bbox)
    if _bbox_center_y(bbox) > _bbox_center_y(anchor_bbox) - 0.2 * max(line_height, anchor_height):
        return False
    if abs(bbox[0] - lane.left) > max(3.0, 0.75 * median_height):
        return False
    if not line.style_scale_repaired and not anchor_line.style_scale_repaired:
        return (
            dominant_body_font is not None
            and line.font_signature == dominant_body_font
            and line.font_coverage >= minimum_font_coverage
            and 0.8 * median_height <= line_height <= 1.25 * median_height
        )
    lane_width = max(0.1, lane.right - lane.left)
    if bbox[2] - bbox[0] < 0.08 * lane_width:
        return False
    if _formula_line_has_math_operator(line.text):
        return False
    body_style_scales = [
        _line_style_scale(other_line, other_bbox)
        for other_line, other_bbox in lane.lines
        if other_bbox[2] - other_bbox[0] >= 0.35 * lane_width
        and abs(other_bbox[0] - lane.left) <= max(3.0, 0.75 * median_height)
        and not _formula_line_has_math_operator(other_line.text)
    ]
    body_scale = statistics.median(body_style_scales) if body_style_scales else median_height
    line_scale = _line_style_scale(line, bbox)
    return 0.75 * body_scale <= line_scale <= 1.35 * body_scale and (
        dominant_body_font is None or line.font_signature == dominant_body_font or line.font_coverage <= minimum_font_coverage
    )


def _formula_detached_seed_vertical_match(
    anchor_bbox: BBox,
    anchor_height: float,
    candidate_bbox: BBox,
    candidate_height: float,
) -> bool:
    """放宽正文密集区下方锚点的同高匹配，以接纳多行分段公式底部。"""

    has_vertical_overlap = min(anchor_bbox[3], candidate_bbox[3]) > max(anchor_bbox[1], candidate_bbox[1])
    center_difference = abs(_bbox_center_y(anchor_bbox) - _bbox_center_y(candidate_bbox))
    return has_vertical_overlap or center_difference <= max(anchor_height, candidate_height)


def _formula_seed_vertical_match(
    anchor_bbox: BBox,
    anchor_height: float,
    candidate_bbox: BBox,
    candidate_height: float,
) -> bool:
    """判断左侧短行是否与右缘锚点处在同一公式高度带。"""

    overlap_ratio = _bbox_axis_overlap_ratio(anchor_bbox, candidate_bbox, axis="y")
    center_difference = abs(_bbox_center_y(anchor_bbox) - _bbox_center_y(candidate_bbox))
    return overlap_ratio >= 0.3 or center_difference <= 0.6 * max(anchor_height, candidate_height)


def _formula_lines_are_connected(
    first_line: _LineItem,
    first_bbox: BBox,
    second_line: _LineItem,
    second_bbox: BBox,
    table_bboxes: list[BBox],
) -> bool:
    """按垂直接近和水平覆盖判断两个公式成员是否空间连通。"""

    if first_line.angle != second_line.angle:
        return False
    if _connection_crosses_table(first_line.bbox, second_line.bbox, table_bboxes):
        return False
    first_height = _line_effective_height(first_line, first_bbox)
    second_height = _line_effective_height(second_line, second_bbox)
    pair_height = max(first_height, second_height)
    vertical_overlap = _bbox_axis_overlap_ratio(first_bbox, second_bbox, axis="y")
    vertical_gap = max(first_bbox[1] - second_bbox[3], second_bbox[1] - first_bbox[3], 0.0)
    if vertical_overlap < 0.2 and vertical_gap > 0.6 * pair_height:
        return False
    horizontal_overlap = _bbox_axis_overlap_ratio(first_bbox, second_bbox, axis="x")
    horizontal_gap = max(first_bbox[0] - second_bbox[2], second_bbox[0] - first_bbox[2], 0.0)
    return horizontal_overlap > 0.0 or horizontal_gap <= 1.5 * pair_height


def _is_detached_formula_sidecar(
    anchor: tuple[_LineItem, BBox],
    members: list[tuple[_LineItem, BBox]],
    median_height: float,
) -> bool:
    """仅依据 bbox 判断右侧锚点是否为与公式主体分离的窄幅 sidecar。"""

    anchor_line, anchor_bbox = anchor
    body_bboxes = [bbox for line, bbox in members if line.source_index != anchor_line.source_index]
    if not body_bboxes:
        return False

    body_bbox = _bbox_union_many(body_bboxes)
    component_bbox = _bbox_union(body_bbox, anchor_bbox)
    effective_height = max(0.1, median_height)
    anchor_width = max(0.0, anchor_bbox[2] - anchor_bbox[0])
    component_width = max(0.1, component_bbox[2] - component_bbox[0])
    horizontal_gap = anchor_bbox[0] - body_bbox[2]
    right_tolerance = max(0.5, 0.1 * effective_height)
    minimum_gap = max(2.5 * effective_height, 0.08 * component_width)

    return (
        anchor_bbox[0] >= body_bbox[2]
        and anchor_bbox[2] >= component_bbox[2] - right_tolerance
        and anchor_width <= 2.0 * effective_height
        and horizontal_gap > minimum_gap
    )


def restore_equation_number_spacing(lines):
    """原生字流漏掉空格时，用闭合定界符与末尾编号之间的真实墨迹间距恢复空格。"""
    for line in lines:
        if line.angle or not line.chars or not line.text.endswith((")", "）", "﹚")):
            continue
        match = re.search(rf"(?<=[|)）\]}}]){_FORMULA_NUMBER}$", line.text)
        if not match or not _formula_line_has_math_operator(line.text[: match.start()]):
            continue
        marker = "".join(match[0].split())
        glyphs = [c for c in line.chars if c.get("char", "").strip()]
        if len(glyphs) <= len(marker) or "".join(c["char"] for c in glyphs[-len(marker) :]) != marker:
            continue
        previous = _coerce_bbox(glyphs[-len(marker) - 1].get("tight_bbox"))
        opening = _coerce_bbox(glyphs[-len(marker)].get("tight_bbox"))
        if previous and opening and opening[0] - previous[2] >= 0.45 * _line_effective_height(line, line.bbox):
            line.text = line.text[: match.start()] + " " + match[0]


def _split_trailing_formula_number(text: str) -> tuple[str, str] | None:
    """拆出右缘文本末尾的圆括号公式序号，并保留序号前的标点或正文。"""

    match = _FORMULA_NUMBER_SUFFIX_RE.fullmatch(str(text or "").strip())
    if match is None:
        return None
    return (match.group("prefix") or "").rstrip(), match.group("marker")


def _formula_members_to_block(
    members: list[tuple[_LineItem, BBox]],
    page_size: tuple[float, float],
    angle: int,
    *,
    anchor_source_index: int,
    include_member_ids: bool = False,
) -> dict[str, Any] | None:
    """把公式空间分量按视觉行聚类，将编号序列化为 tag 并后置其他 sidecar。"""

    anchor_line = next(
        (line for line, _bbox in members if line.source_index == anchor_source_index),
        None,
    )
    anchor_formula_number_parts = _split_trailing_formula_number(anchor_line.text) if anchor_line is not None else None
    heights = [_line_effective_height(line, bbox) for line, bbox in members]
    median_height = statistics.median(heights) if heights else 1.0
    row_tolerance = max(1.5, 0.35 * median_height)
    rows: list[list[tuple[_LineItem, BBox]]] = []
    for member in sorted(members, key=lambda item: (_bbox_center_y(item[1]), item[1][0], item[0].source_index)):
        if not rows:
            rows.append([member])
            continue
        row_center = statistics.median(_bbox_center_y(bbox) for _line, bbox in rows[-1])
        if abs(_bbox_center_y(member[1]) - row_center) <= row_tolerance:
            rows[-1].append(member)
        else:
            rows.append([member])

    trailing_sidecar_content: str | None = None
    # 右侧 sidecar 按视觉 y 常落在分式中部；仅在其后仍有公式行时转为逻辑末行。
    for row_index, row in enumerate(rows[:-1]):
        anchor_member = next(
            (member for member in row if member[0].source_index == anchor_source_index),
            None,
        )
        if anchor_member is None:
            continue
        formula_number_parts = _split_trailing_formula_number(anchor_member[0].text)
        if formula_number_parts is not None:
            prefix, marker = formula_number_parts
            rows[row_index] = [
                (
                    (replace(member[0], text=prefix), member[1])
                    if member[0].source_index == anchor_source_index and prefix
                    else member
                )
                for member in row
                if member[0].source_index != anchor_source_index or prefix
            ]
            trailing_sidecar_content = marker
        elif _is_detached_formula_sidecar(anchor_member, members, median_height):
            rows[row_index] = [member for member in row if member[0].source_index != anchor_source_index]
            trailing_sidecar_content = anchor_member[0].text.strip()
        break

    row_contents = [_join_formula_visual_row(row, page_size) for row in rows if row]
    if trailing_sidecar_content is not None:
        row_contents.append(trailing_sidecar_content)
    content = _sanitize_pdf_control_text("\n".join(filter(None, row_contents)), preserve_newlines=True)
    if anchor_formula_number_parts is not None:
        _anchor_prefix, tag_content = anchor_formula_number_parts
        stripped_content = content.rstrip()
        if stripped_content.endswith(tag_content):
            formula_content = stripped_content[: -len(tag_content)].rstrip()
            tagged_content = build_tagged_formula_content(formula_content, tag_content)
            if tagged_content is not None:
                content = tagged_content
    if not content.strip():
        return None
    block = {
        "type": "equation",
        "bbox": _bbox_union_many([line.bbox for line, _bbox in members]),
        "angle": angle,
        "content": content,
    }
    tight_output_bbox = _lines_tight_output_bbox(
        [line for line, _bbox in members],
        page_size,
    )
    if tight_output_bbox is not None:
        block["_tight_output_bbox"] = tight_output_bbox
    if include_member_ids:
        block["_formula_members"] = [line.source_index for line, _bbox in members]
    if any(line.layout_glyph_ranges for line, _ in members):
        retain_line_members(block, (line for line, _ in members), enabled=True)
    return block
