"""Native PDF 表格字符选择、视觉组行和单元格文本重建。"""

from __future__ import annotations

import statistics
import math
import re
import unicodedata
from dataclasses import dataclass, replace
from typing import TypeVar

from .....document.pdf.text._contracts import Bbox as _CharacterBbox
from .. import table_geometry as _pending_geometry
from .....foundation._text import resolve_text_line_boundary
from .....schema import BBox
from ..spatial_text import _normalize_table_text
from .contracts import NativeTableGlyph, NativeTableInput, NativeTableText, NativeTableTextRow, NativeTableToken
from .ink_geometry import calibrate_inflated_table_glyphs
from .geometry import (
    bbox_intersection,
    bbox_union,
    normalize_angle,
    normalize_bbox,
    page_bbox_to_table_local,
    rotate_local_bbox,
)


@dataclass(frozen=True, slots=True)
class _PendingGlyph:
    """保存尚未分配视觉行的局部 PDF 字符。"""

    glyph_id: int
    source_index: int
    text: str
    bbox: BBox
    explicit_space_before: bool = False
    explicit_break_before: bool = False
    writing_angle: int | None = 0
    advance_bbox: BBox | None = None
    origin: tuple[float, float] | None = None


def _rotate_origin(origin: tuple[float, float], angle: int) -> tuple[float, float]:
    """旋转局部基线原点，平移量不参与单元格内的相对几何判定。"""
    x, y = origin
    return {0: (x, y), 90: (y, -x), 180: (-x, -y), 270: (-y, x)}[angle]


def _local_origin(value: object, table_bbox: BBox, angle: int) -> tuple[float, float] | None:
    """读取有限基线原点并转换到与物理字形相同的整表坐标。"""
    if not isinstance(value, (tuple, list)) or len(value) != 2:
        return None
    try:
        x, y = float(value[0]), float(value[1])
    except (TypeError, ValueError, OverflowError):
        return None
    if not (math.isfinite(x) and math.isfinite(y)):
        return None
    x, y = _rotate_origin((x - table_bbox[0], y - table_bbox[1]), angle)
    width, height = table_bbox[2] - table_bbox[0], table_bbox[3] - table_bbox[1]
    dx, dy = {0: (0, 0), 90: (0, width), 180: (width, height), 270: (height, 0)}[angle]
    return x + dx, y + dy


def _relative_writing_angle(value: object, table_angle: int) -> int | None:
    """把已校正的页面书写弧度转换到整表坐标；缺失方向沿用整表语义。"""
    if value is None:
        return 0
    try:
        degrees = math.degrees(float(value))
    except (TypeError, ValueError, OverflowError):
        return None
    if not math.isfinite(degrees):
        return None
    relative = (degrees % 360 - table_angle) % 360
    cardinal = round(relative / 90) * 90 % 360
    return cardinal if abs((relative - cardinal + 180) % 360 - 180) <= 0.1 else None


def _baseline_writing_angle(glyph: _PendingGlyph) -> int | None:
    """独立字符缺少 advance 时，以字体排版框相对基线的上下侧证据纠正半周反向。"""
    angle = glyph.writing_angle
    if not angle or glyph.origin is None:
        return angle
    # 轻量字符接口没有 loose 框时，字母数字的墨迹相对基线仍可证明半周反向；标点必须有字体排版框。
    reference = glyph.advance_bbox or (glyph.bbox if any(char.isalnum() for char in glyph.text) else None)
    if reference is None:
        return angle
    box = rotate_local_bbox(reference, 0, 0, angle)
    origin = _rotate_origin(glyph.origin, angle)
    above, below = origin[1] - box[1], box[3] - origin[1]
    # 正向字体框通常将上伸部放在基线上方；只有完整排版框强烈反向才纠偏，不能使用短横线的墨迹框猜方向。
    if above >= -0.1 * (box[3] - box[1]) and below > 0 and below >= 2 * above and below - above >= 0.4 * (box[3] - box[1]):
        return (angle + 180) % 360
    return angle


_PENDING_REFERENCES = (
    normalize_bbox,
    normalize_angle,
    _normalize_table_text,
    _CharacterBbox.__getattribute__,
    NativeTableInput.__getattribute__,
    _PendingGlyph.__init__,
    _PendingGlyph.__new__,
    object.__new__,
)
_PENDING_FIELDS = _PendingGlyph.__slots__
_PENDING_SLOTS = tuple(getattr(_PendingGlyph, name) for name in _PENDING_FIELDS)


def _select_pending_glyphs(table_input):
    """一次传输完整普通表格输入，不缓存字符或成员；定制对象完整使用原适配路径。"""
    from ....._compute_backend import get_native

    native = get_native()
    if (
        type(table_input) is NativeTableInput
        and (
            normalize_bbox,
            normalize_angle,
            _normalize_table_text,
            _CharacterBbox.__getattribute__,
            NativeTableInput.__getattribute__,
            _PendingGlyph.__init__,
            _PendingGlyph.__new__,
            object.__new__,
        )
        == _PENDING_REFERENCES
        and _pending_geometry.normalize_bbox is _PENDING_REFERENCES[0]
        and tuple(getattr(_PendingGlyph, name, None) for name in _PENDING_FIELDS) == _PENDING_SLOTS
        and type(table_input.angle) is int
    ):
        table_bbox = normalize_bbox(table_input.table_bbox)
        if table_bbox is None:
            return []
        values = native.table_pending_glyphs_owned(
            table_input.chars,
            table_bbox,
            normalize_angle(table_input.angle),
            _CharacterBbox,
            _normalize_table_text,
            _PendingGlyph,
            _PENDING_REFERENCES[-1],
        )
        if values is not None:
            return values
    return _select_pending_glyphs_adapter(table_input)


def _select_pending_glyphs_adapter(table_input: NativeTableInput) -> list[_PendingGlyph]:
    """批量筛选区域字符，保留 Python 的源索引排序、空白及文本规范化。"""
    from ....._compute_backend import get_native
    from .._native_geometry import raw_bbox

    native = get_native()
    table_bbox = normalize_bbox(table_input.table_bbox)
    if table_bbox is None:
        return []
    prepared = native.table_boxes(
        [raw_bbox(char.get("bbox")) for char in table_input.chars],
        table_bbox,
        normalize_angle(table_input.angle),
        normalize_bbox,
    )
    selected = []
    for index, _absolute, local in prepared:
        char = table_input.chars[index]
        try:
            source_index = int(char.get("char_idx", index))
        except (TypeError, ValueError):
            source_index = index
        selected.append((source_index, index, char, local))
    selected.sort(key=lambda item: (item[0], item[1]))
    output = []
    pending_space = pending_break = False
    for source_index, _index, char, local in selected:
        raw_text = str(char.get("char") or "")
        if not raw_text:
            continue
        if raw_text in {"\r", "\n"}:
            pending_break, pending_space = True, False
            continue
        if raw_text.isspace():
            if not pending_break:
                pending_space = True
            continue
        text = _normalize_table_text(raw_text)
        if not text or text.isspace() or local is None or (local[3] - local[1] < 0.5 and not _contains_cjk(text)):
            continue
        direction = _relative_writing_angle(char.get("writing_angle"), normalize_angle(table_input.angle))
        loose = normalize_bbox(char.get("loose_bbox")) if direction else None
        advance = page_bbox_to_table_local(loose, table_bbox, normalize_angle(table_input.angle)) if loose else None
        output.append(
            _PendingGlyph(
                len(output),
                source_index,
                text,
                local,
                pending_space,
                pending_break,
                direction,
                advance,
                _local_origin(char.get("origin"), table_bbox, normalize_angle(table_input.angle)),
            )
        )
        pending_space = pending_break = False
    return output


_Glyph = TypeVar("_Glyph", _PendingGlyph, NativeTableGlyph)


def _assign_visual_rows(pending: list[_Glyph], median_height: float) -> list[list[_Glyph]]:
    """由原生组行返回成员索引，保留原字形对象以及特殊坐标的解释器语义。"""
    from ....._compute_backend import get_native

    rows = get_native().table_visual_rows(
        [glyph.bbox for glyph in pending], [glyph.glyph_id for glyph in pending], median_height
    )
    return [[pending[index] for index in row] for row in rows]


def _contains_cjk(text: str) -> bool:
    """判断文本是否包含常见中日韩统一表意字符。"""

    # 组行热路径通常只传入相邻两个字符，直接遍历避免逐次创建生成器。
    for char in text:
        if "\u3400" <= char <= "\u9fff":
            return True
    return False


def _join_glyph_line(
    glyphs: list[NativeTableGlyph] | list[_PendingGlyph],
    median_height: float,
) -> str:
    """按字符间距重建单行文本，避免在中文字符之间强插空格。"""

    return "".join(text for text, _source_index in _glyph_line_parts(glyphs, median_height))


def _cell_row_separator(
    accumulated_content: str,
    previous_line: str,
    next_line: str,
) -> str:
    """按正文规则连接单元格中的物理行，并保留窄列折行的数值、单位和编号。"""

    # 表格保留可见连字符，只复用正文的词界；显式软连字符由片段装配处理。
    _, separator = resolve_text_line_boundary(accumulated_content, next_content=next_line)
    if not separator:
        return separator
    previous = previous_line.strip()
    following = next_line.strip()
    previous_tail = previous[-1:]
    next_head = following[:1]
    if previous in {"-", "−", "=", "＝"} or following in {"-", "−", "=", "＝"}:
        return ""
    if next_head.isdecimal():
        # 紧接范围符号或数字末尾的小数点，下一行延续原值。
        if previous_tail in ("~", "～") or (previous_tail in (".", "+") and previous[-2:-1].isdecimal()):
            return ""
        if previous_tail in (",", ";"):
            # 日期短语可以在逗号后继续；数值分组和单字母变量仍紧连。
            return separator if re.search(r"[A-Za-z]{3,}", previous) else ""
        if previous_tail.isdecimal():
            if not (previous_tail.isascii() and next_head.isascii()):
                return ""
            if following.isascii() and following.isdecimal():
                # 窄列中的型号末位或小数尾数可能单独折行。
                if len(following) == 1:
                    return ""
                if re.search(r"[0-9]\.[0-9]+$", previous):
                    return ""
    # 浓度单位的分母可能在前缀后换行，例如 mg/N 与 m3。
    if re.search(r"[0-9][A-Za-zµμ]+/[A-Za-z]$", previous) and re.fullmatch(r"[a-zµμ]+[0-9²³]+", following):
        return ""
    return separator


def _identifier_wraps_at_cell_edge(
    previous_text: str,
    following_text: str,
    previous_row: list[NativeTableGlyph],
    following_row: list[NativeTableGlyph],
    cell_bbox: BBox,
) -> bool:
    """窄格中无空白的大写代号占满首行、续行明显缩短居中时，保留完整料号。"""
    if not re.fullmatch(r"[A-Z][A-Z0-9]*", previous_text) or not re.fullmatch(r"[A-Z0-9]*[0-9][A-Z0-9]*", following_text):
        return False
    first = min(following_row, key=lambda glyph: glyph.bbox[0])
    width = first.bbox[2] - first.bbox[0]
    if width <= 0:
        return False
    left = min(glyph.bbox[0] for glyph in previous_row)
    right = max(glyph.bbox[2] for glyph in previous_row)
    # 两侧余量均不足约一个后继字宽，排除宽格中主动分行列出的独立型号。
    if max(left - cell_bbox[0], cell_bbox[2] - right) > 1.1 * width:
        return False
    # 首尾各内收至少半个字宽，长度相近的两个独立型号仍按正文分隔。
    return min(first.bbox[0] - left, right - max(glyph.bbox[2] for glyph in following_row)) >= 0.5 * width


def _glyph_line_parts(
    glyphs: list[NativeTableGlyph] | list[_PendingGlyph],
    median_height: float,
    *,
    presorted: bool = False,
    use_advance: bool = False,
) -> list[tuple[str, int | None]]:
    """重建单行文本片段，并保留每个可见片段的原字符索引。"""

    if not glyphs:
        return []
    ordered = glyphs if presorted else sorted(glyphs, key=lambda glyph: (glyph.bbox[0], glyph.bbox[1], glyph.glyph_id))
    parts: list[tuple[str, int | None]] = [(ordered[0].text, ordered[0].source_index)]
    previous = ordered[0]
    for glyph in ordered[1:]:
        current_box = (glyph.advance_bbox if use_advance else None) or glyph.bbox
        previous_box = (previous.advance_bbox if use_advance else None) or previous.bbox
        gap = current_box[0] - previous_box[2]
        previous_tail = previous.text[-1:] or ""
        current_head = glyph.text[:1] or ""
        needs_space = glyph.explicit_space_before or (
            not glyph.explicit_break_before
            and gap > max(0.6, median_height * 0.20)
            and not _contains_cjk(previous_tail + current_head)
            and previous_tail.isprintable()
            and current_head.isprintable()
        )
        if needs_space and not parts[-1][0].endswith(" "):
            parts.append((" ", None))
        parts.append((glyph.text, glyph.source_index))
        previous = glyph
    return parts


def _tokenize_row(
    glyphs: list[NativeTableGlyph],
    median_width: float,
    median_height: float,
) -> tuple[NativeTableToken, ...]:
    """按显著水平间隙把视觉行拆成供列推断使用的文本项。"""

    if not glyphs:
        return ()
    split_gap = max(2.0 * median_width, 0.70 * median_height, 2.0)
    groups: list[list[NativeTableGlyph]] = [[glyphs[0]]]
    for glyph in glyphs[1:]:
        if glyph.bbox[0] - groups[-1][-1].bbox[2] > split_gap:
            groups.append([glyph])
        else:
            groups[-1].append(glyph)
    tokens: list[NativeTableToken] = []
    for group in groups:
        # group 是视觉行按同一排序键切出的连续片段，不必再次排序。
        content = "".join(text for text, _source_index in _glyph_line_parts(group, median_height, presorted=True))
        if not content:
            continue
        tokens.append(
            NativeTableToken(
                text=content,
                bbox=bbox_union(item.bbox for item in group),
                glyph_ids=tuple(item.glyph_id for item in group),
                source_char_indices=tuple(item.source_index for item in group),
            )
        )
    return tuple(tokens)


def build_native_table_text(table_input: NativeTableInput) -> NativeTableText | None:
    """把原生 PDF 字符转换为正向表格字形、视觉行和文本项。"""

    pending = _select_pending_glyphs(table_input)
    if not pending:
        return None
    widths = [glyph.bbox[2] - glyph.bbox[0] for glyph in pending if glyph.bbox[2] > glyph.bbox[0]]
    heights = [glyph.bbox[3] - glyph.bbox[1] for glyph in pending if glyph.bbox[3] > glyph.bbox[1]]
    median_width = max(0.1, float(statistics.median(widths)) if widths else 1.0)
    median_height = max(0.1, float(statistics.median(heights)) if heights else 1.0)
    pending_rows = _assign_visual_rows(pending, median_height)
    calibrated = calibrate_inflated_table_glyphs(table_input, pending, pending_rows, median_height=median_height)
    if calibrated is not None:
        pending = calibrated
        median_height = max(0.1, float(statistics.median(glyph.bbox[3] - glyph.bbox[1] for glyph in pending)))
        pending_rows = _assign_visual_rows(pending, median_height)

    glyphs: list[NativeTableGlyph] = []
    rows: list[NativeTableTextRow] = []
    for row_index, pending_row in enumerate(pending_rows):
        row_glyphs = [
            NativeTableGlyph(
                glyph_id=item.glyph_id,
                source_index=item.source_index,
                text=item.text,
                bbox=item.bbox,
                visual_row=row_index,
                explicit_space_before=item.explicit_space_before,
                explicit_break_before=item.explicit_break_before,
                writing_angle=_baseline_writing_angle(item),
                advance_bbox=item.advance_bbox,
                origin=item.origin,
                calibrated_connector=calibrated is not None and len(item.text) == 1 and unicodedata.category(item.text) == "Pc",
            )
            for item in pending_row
        ]
        glyphs.extend(row_glyphs)
        rows.append(
            NativeTableTextRow(
                row_index=row_index,
                bbox=bbox_union(item.bbox for item in row_glyphs),
                tokens=_tokenize_row(row_glyphs, median_width, median_height),
                glyph_ids=tuple(item.glyph_id for item in row_glyphs),
            )
        )
    glyphs.sort(key=lambda item: item.glyph_id)
    return NativeTableText(
        glyphs=tuple(glyphs),
        rows=tuple(rows),
        median_glyph_width=median_width,
        median_glyph_height=median_height,
    )


def build_cell_text(
    glyphs: list[NativeTableGlyph],
    median_height: float,
    *,
    cell_bbox: BBox | None = None,
) -> str:
    """按视觉行和局部横向顺序重建文本，并结合已确定的格宽处理窄列折行。"""

    return "".join(text for text, _source_index in build_cell_text_parts(glyphs, median_height, cell_bbox=cell_bbox))


def _native_cell_visual_groups(glyphs, median_height):
    """原生读取当前字形并细分视觉行，结果继续引用调用方的完整字形对象。"""
    from ....._compute_backend import get_native

    indices = get_native().cell_visual_groups_owned(glyphs, median_height, NativeTableGlyph)
    return [[glyphs[index] for index in row] for row in indices]


def cell_writing_angle(glyphs: list[NativeTableGlyph]) -> int | None:
    """用同向邻字的基线和墨迹侧向消歧孤立字形，真实混合方向保持拒绝。"""
    directions = {glyph.writing_angle for glyph in glyphs}
    if not directions:
        return 0
    if len(directions) == 1:
        return next(iter(directions))
    accepted = [angle for angle in directions if angle is not None and _cell_baseline_supports_angle(glyphs, angle)]
    return accepted[0] if len(accepted) == 1 else None


def _cell_baseline_supports_angle(glyphs: list[NativeTableGlyph], angle: int) -> bool:
    """同一书写行至少两个锚字才能纠正孤立字符的角度，墨迹须位于基线同侧。"""
    anchors = [
        (rotate_local_bbox(glyph.bbox, 0, 0, angle), _rotate_origin(glyph.origin, angle))
        for glyph in glyphs
        if glyph.writing_angle == angle and glyph.origin is not None
    ]
    if len(anchors) < 2:
        return False
    scale = float(statistics.median(box[3] - box[1] for box, _origin in anchors))
    for glyph in glyphs:
        if glyph.writing_angle == angle:
            continue
        if glyph.origin is None or glyph.writing_angle is not None and (glyph.writing_angle - angle) % 360 != 180:
            return False
        box = rotate_local_bbox(glyph.bbox, 0, 0, angle)
        origin = _rotate_origin(glyph.origin, angle)
        neighbors = [
            (peer, baseline)
            for peer, baseline in anchors
            if abs(origin[1] - baseline[1]) <= 0.15 * scale and max(peer[0] - box[2], box[0] - peer[2], 0) <= 2 * scale
        ]
        if (
            len(neighbors) < 2
            or max(point[0] for _, point in neighbors) - min(point[0] for _, point in neighbors) < 0.5 * scale
        ):
            return False
        center = (box[1] + box[3]) / 2 - origin[1]
        side = statistics.median((peer[1] + peer[3]) / 2 - baseline[1] for peer, baseline in neighbors)
        # 单字旋转 180 度时墨迹会落到基线另一侧；不能仅凭邻字占多数就强行改写。
        if center * side <= 0 or abs(center - side) > 0.6 * scale:
            return False
    return True


def _connector_reading_glyphs(glyphs: list[NativeTableGlyph]) -> list[NativeTableGlyph]:
    """使紧墨迹低于词干的细连接符在同一格按相邻源字的印刷基线阅读，保留原字形的物理归属。"""
    marked = [g for g in glyphs if g.calibrated_connector and g.origin is not None]
    if not marked:
        return glyphs
    by_source = {g.source_index: g for g in glyphs}
    replacements = {}
    for mark in marked:
        x0, y0, x1, y1 = mark.bbox
        for idx in (mark.source_index - 1, mark.source_index + 1):
            neighbor = by_source.get(idx)
            if neighbor is None or neighbor.origin is None or not neighbor.text.isalnum():
                continue
            left, right = (neighbor, mark) if idx < mark.source_index else (mark, neighbor)
            if right.explicit_space_before or right.explicit_break_before or left.bbox[0] >= right.bbox[0]:
                continue
            top, bottom = neighbor.bbox[1], neighbor.bbox[3]
            height = bottom - top
            if (
                height > 0
                and y1 - y0 < 0.4 * height
                and y0 >= bottom - 0.1 * height
                and y1 <= bottom + 0.5 * height
                and abs(mark.origin[1] - neighbor.origin[1]) <= 0.25 * height
                and -0.4 * height <= right.bbox[0] - left.bbox[2] <= 0.25 * height
            ):
                replacements[mark.source_index] = replace(mark, bbox=(x0, top, x1, bottom), visual_row=neighbor.visual_row)
                break
    return [replacements.get(g.source_index, g) for g in glyphs] if replacements else glyphs


def _split_bridged_cell_row(
    row: list[NativeTableGlyph], median_height: float, cell_bbox: BBox | None = None
) -> list[list[NativeTableGlyph]]:
    """邻列居中文字可能将本格多行连成一行，仅在独立基线和相近字高共同支持时拆开。"""
    if len(row) < 2 or row[0].origin is None:
        return [row]
    origins = [g.origin[1] for g in row if g.origin is not None]
    if len(origins) != len(row) or min(origins) == max(origins):
        return [row]
    local = _assign_visual_rows(row, median_height)
    if len(local) == 1:
        return [row]

    # 用格内各行相互验证，避免以金额数字为主的整表字高排除中文或单字续行。
    heights = []
    baselines = []
    for line in local:
        centers = [(g.bbox[1] + g.bbox[3]) / 2 for g in line]
        if max(centers) - min(centers) > 0.30 * median_height:
            return [row]
        heights.append(statistics.median(g.bbox[3] - g.bbox[1] for g in line))
        baselines.append(statistics.median(g.origin[1] for g in line if g.origin is not None))
    tallest = max(heights)
    if min(heights) < 2 / 3 * tallest or any(b - a < 0.8 * tallest for a, b in zip(baselines, baselines[1:])):
        return [row]
    for i, (upper, lower) in enumerate(zip(local, local[1:])):
        similar_height = min(heights[i], heights[i + 1]) >= 0.85 * tallest
        if min(len(upper), len(lower)) >= 2 and similar_height:
            continue
        # 单字底数和多位上标也可能上下分离，只有上行写到右缘且单字回到左缘时才放宽字列重叠要求。
        if (
            cell_bbox is not None
            and similar_height
            and len(upper) >= 2
            and len(lower) == 1
            and lower[0].bbox[0] < upper[0].bbox[0]
            and baselines[i + 1] - baselines[i] >= tallest
            and lower[0].bbox[1] >= max(g.bbox[3] for g in upper)
        ):
            left_offset = lower[0].bbox[0] - cell_bbox[0]
            lower_width = lower[0].bbox[2] - lower[0].bbox[0]
            upper_right = max(g.bbox[2] for g in upper)
            if (
                -0.5 * lower_width <= left_offset <= 1.5 * tallest
                and cell_bbox[2] - upper_right <= max(0.0, left_offset) + 1.1 * lower_width
            ):
                continue
        left, right = sorted((upper, lower), key=lambda line: line[0].bbox[0])
        if (right[0].bbox[0] + right[0].bbox[2]) / 2 >= max(g.bbox[2] for g in left):
            return [row]
    return local


def cell_text_rows(
    glyphs: list[NativeTableGlyph],
    median_height: float,
    *,
    cell_bbox: BBox | None = None,
) -> tuple[list[list[NativeTableGlyph]], float]:
    """仅为单元格阅读创建正向字形副本，保留落格坐标及源字符身份。"""
    angle = cell_writing_angle(glyphs)
    if angle is None:
        raise ValueError("ambiguous cell writing direction")
    if not angle:
        groups = _native_cell_visual_groups(_connector_reading_glyphs(glyphs), median_height)
        rows = [line for group in groups for line in _split_bridged_cell_row(group, median_height, cell_bbox)]
        return rows, median_height
    from ....._compute_backend import get_native

    upright = [
        replace(
            glyph,
            bbox=rotate_local_bbox(glyph.bbox, 0, 0, angle),
            advance_bbox=rotate_local_bbox(glyph.advance_bbox, 0, 0, angle) if glyph.advance_bbox else None,
        )
        for glyph in glyphs
    ]
    height = float(statistics.median(glyph.bbox[3] - glyph.bbox[1] for glyph in upright))
    indices = get_native().table_visual_rows(
        [glyph.bbox for glyph in upright],
        [glyph.glyph_id for glyph in upright],
        height,
    )
    rows = [[replace(upright[index], visual_row=row_index) for index in row] for row_index, row in enumerate(indices)]
    return rows, height


def build_cell_text_parts(
    glyphs: list[NativeTableGlyph],
    median_height: float,
    *,
    cell_bbox: BBox | None = None,
) -> list[tuple[str, int | None]]:
    """按视觉行重建 cell 文本片段，供安全插入字符级语义标签。"""

    if not glyphs:
        return []
    refined, median_height = cell_text_rows(glyphs, median_height, cell_bbox=cell_bbox)
    angle = cell_writing_angle(glyphs)
    if angle and cell_bbox is not None:
        cell_bbox = rotate_local_bbox(cell_bbox, 0, 0, angle)
    parts: list[tuple[str, int | None]] = []
    previous_line = ""
    previous_row: list[NativeTableGlyph] = []
    for row in refined:
        row_parts = _glyph_line_parts(row, median_height, use_advance=bool(angle))
        row_text = "".join(text for text, _source_index in row_parts)
        if not row_text:
            continue
        if parts:
            accumulated_content = "".join(text for text, _source_index in parts)
            if accumulated_content and not accumulated_content[-1].isspace() and not row_text[0].isspace():
                if accumulated_content.endswith("\u00ad"):
                    # 只隐藏显式软连字符，保留其索引；PDFium 对普通行末连字符的判定存在歧义。
                    index = next(i for i in range(len(parts) - 1, -1, -1) if parts[i][0])
                    text, source_index = parts[index]
                    parts[index] = (text[:-1], source_index)
                elif separator := _cell_row_separator(accumulated_content, previous_line, row_text):
                    if cell_bbox is None or not _identifier_wraps_at_cell_edge(
                        previous_line, row_text, previous_row, row, cell_bbox
                    ):
                        parts.append((separator, None))
        parts.extend(row_parts)
        previous_line = row_text
        previous_row = row
    return parts


def glyph_overlap_ratio(glyph: NativeTableGlyph, bbox: BBox) -> float:
    """返回字符框面积被目标单元格覆盖的比例。"""

    intersection = bbox_intersection(glyph.bbox, bbox)
    glyph_area = (glyph.bbox[2] - glyph.bbox[0]) * (glyph.bbox[3] - glyph.bbox[1])
    if intersection is None or glyph_area <= 0:
        return 0.0
    intersection_area = (intersection[2] - intersection[0]) * (intersection[3] - intersection[1])
    return min(1.0, intersection_area / glyph_area)


__all__ = [
    "build_cell_text",
    "build_cell_text_parts",
    "build_native_table_text",
    "glyph_overlap_ratio",
]
