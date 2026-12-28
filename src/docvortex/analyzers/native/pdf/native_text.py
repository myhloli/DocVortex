"""将 PDF 原生字符重建为带排版信息的视觉文本行。"""

from __future__ import annotations

import math
import re
import statistics
import unicodedata
from collections import Counter
from dataclasses import dataclass, replace
from typing import Any, Mapping, Sequence

from ...._compute_backend import get_native
from ....document.pdf._document import PDFDocument, PDFDrawingLine
from ....document.pdf.text._contracts import Char
from ....schema import BBox
from .geometry import (
    _bbox_center_y,
    _bbox_union,
    _bbox_union_many,
    _coerce_bbox,
    _rotate_bbox_from_upright,
    _rotate_bbox_to_upright,
)
from .models import _AxisLine, _LineItem
from .typography import _normalized_font_family

_INLINE_REFERENCE_MARKER_RE = re.compile(
    r"^[\[（(［]\s*\d{1,4}\s*[\]）)］]$",
)
_SUPPORTED_PDFTEXT_LINE_ANGLES = (0.0, 90.0, 270.0)
_PDFTEXT_HORIZONTAL_BASELINE_MAX_ANGLE_DEGREES = 2.0


@dataclass(frozen=True, slots=True)
class _NativeVisualResplit:
    """保存一个粗行及其按 canonical 字符框重切后的成员。"""

    source: _LineItem
    members: tuple[_LineItem, ...]


def _contains_stacked_fraction(members, rules, em):
    """短横线两侧均有同列字形时保留二维分式，不把上下两层投影成同行数字。"""
    bounds = _bbox_union_many([line.ink_bbox or line.bbox for line in members])
    for rule in rules:
        left, top, right, bottom = rule.bbox
        if rule.orientation != "horizontal" or not (bounds[0] <= left < right <= bounds[2] and bounds[1] < top < bounds[3]):
            continue
        glyphs = [
            box
            for line in members
            for char in line.chars
            if char.get("char", "").strip() and (box := char.get("tight_bbox")) and left <= (box[0] + box[2]) / 2 <= right
        ]
        if any(0 <= top - box[3] < em for box in glyphs) and any(0 <= box[1] - bottom < em for box in glyphs):
            return True
    return False


def _terminal_marker_host(marker, lines, containers, page_size, rules):
    """以重复的正文右缘确认结束符；行尾有上下标时按源顺序验证整条紧邻字带。"""
    glyphs = [c for c in marker.chars if c.get("char", "").strip()]
    if len(glyphs) != 1 or glyphs[0]["char"] != "▲" or marker.visual_row_id is None:
        return None
    box = marker.ink_bbox or marker.bbox
    em = max(box[3] - box[1], marker.effective_height)
    peers = []
    for line in lines:
        ink = line.ink_bbox or line.bbox
        if line is not marker and not line.angle and min(ink[3], box[3]) > max(ink[1], box[1]):
            peers.append(line)
    if not peers or any(line.bbox[2] > box[0] for line in peers):
        return None
    last = max(peers, key=lambda line: line.bbox[2])
    if last.visual_row_id != marker.visual_row_id:
        return None
    prose = [
        line
        for line in lines
        if line is not last
        and not line.angle
        and abs(line.bbox[2] - marker.bbox[2]) <= 1.5 * em
        and len(re.findall(r"\b[A-Za-z]{3,}\b", line.text)) >= 3
    ]
    if not prose:
        return None
    members = [last]
    # 短标点或末尾数学片段本身不能作正文宿主，须向左还原有实词且连续的完整印刷行。
    if len(re.findall(r"\b[A-Za-z]{3,}\b", last.text)) < 2 or last.baseline is None:
        by_source = {line.source_index: line for line in peers}
        while (previous := by_source.get(members[0].source_index - 1)) is not None:
            left, right = previous.ink_bbox or previous.bbox, members[0].ink_bbox or members[0].bbox
            if not -em <= right[0] - left[2] <= em or left[0] > right[0] + em:
                break
            members.insert(0, previous)
    first = members[0]
    if any(line.semantic_type for line in members) or first.baseline is None:
        return None
    if not box[1] - 0.25 * em <= first.baseline <= box[3] + 0.3 * em:
        return None
    words = re.findall(r"\b[A-Za-z]{2,}\b", " ".join(line.text for line in members))
    if not any(len(word) >= 3 for word in words):
        return None
    same_lane = [line for line in prose if abs(line.bbox[0] - first.bbox[0]) <= 2 * em]
    if len(members) > 1:
        if (
            not same_lane
            or _contains_stacked_fraction(members, rules, em)
            or not re.match(r"[A-Za-z]{2,}\s", first.text)
            or len(words) < 2
            or any((line.ink_bbox or line.bbox)[3] - (line.ink_bbox or line.bbox)[1] > 2.0 * em for line in members)
        ):
            return None
    elif len(words) < 3 or re.search(r"[=∈≤≥]", first.text):
        # 单词尾行必须与紧邻前文构成续句；含运算符的独立尾句还须有齐栏的小写句首。
        previous_prose = any(0 < first.bbox[1] - line.bbox[1] < 3 * em for line in prose)
        begins_in_prose = first.text[:1].islower() and re.match(r"[a-z]{2,}\s", first.text)
        if not same_lane or not (previous_prose or (len(words) >= 2 and begins_in_prose)):
            return None
    elif not any(line.bbox[0] <= first.bbox[0] + 2 * em for line in prose):
        return None
    combined = _bbox_union_many([marker.bbox, *(line.bbox for line in members)])
    if any(
        min(combined[2], b[2]) > max(combined[0], b[0]) and min(combined[3], b[3]) > max(combined[1], b[1]) for b in containers
    ):
        return None
    if len(members) == 1:
        return first, members
    from .line_merging import _merge_same_baseline_group

    merged = _merge_same_baseline_group(list(range(len(members))), members, [line.bbox for line in members], page_size)
    return merged, members


def terminal_triangle_rows(lines, containers, page_size, rules=()):
    """以原始字形确认结束行，保留独立印刷位置给后续公式栏带与分量推断。"""
    rows = {}
    for marker in lines:
        if marker.angle or marker.text.strip() != "▲":
            continue
        result = _terminal_marker_host(marker, lines, containers, page_size, rules)
        if result is None:
            continue
        host, members = result
        indices = frozenset(line.source_index for line in (*members, marker))
        if any(indices & previous for previous in rows):
            continue
        host = replace(host, chars=list(host.chars))
        host.ink_bbox = _bbox_union(host.ink_bbox or host.bbox, marker.ink_bbox or marker.bbox)
        host.source_bbox = _bbox_union(host.source_bbox or host.bbox, marker.source_bbox or marker.bbox)
        host.bbox = _bbox_union(host.bbox, marker.bbox)
        host.text = host.text.rstrip() + " ▲"
        host.chars.extend(marker.chars)
        host.paragraph_terminal = True
        rows[indices] = host
    return rows


def replace_terminal_rows(lines, rows):
    """仅替换给定的已核实源成员，保留其他候选用于后续公式布局。"""
    replacements = {host.source_index: host for host in rows.values()}
    consumed = set().union(*rows)
    if not replacements:
        return lines
    return [
        replacements.get(line.source_index, line)
        for line in lines
        if line.source_index in replacements or line.source_index not in consumed
    ]


def _native_diagonal_glyph(char: dict[str, Any], page_rotation: int, *, _allow_space: bool = False) -> tuple | None:
    """只取可见原字的有限原点、墨迹和非标准方向，字面及字体名称不参与空间判定。"""
    text = str(char.get("char") or "")
    if (
        not text
        or (not _allow_space and not text.strip())
        or char.get("is_generated")
        or char.get("text_render_mode") in (3, 7)
    ):
        return None
    rotation = char.get("rotation")
    if type(rotation) not in (int, float) or not math.isfinite(rotation):
        return None
    angle = (math.degrees(rotation) % 360.0 + page_rotation) % 180.0
    if min(angle, abs(angle - 90.0), 180.0 - angle) <= _PDFTEXT_HORIZONTAL_BASELINE_MAX_ANGLE_DEGREES:
        return None
    origin = char.get("origin")
    box = _coerce_bbox(char.get("tight_bbox"))
    if (
        not isinstance(origin, (tuple, list))
        or len(origin) != 2
        or not all(type(value) in (int, float) and math.isfinite(value) for value in origin)
        or box is None
        or not all(math.isfinite(value) for value in box)
        or box[2] <= box[0]
        or box[3] <= box[1]
    ):
        return None
    return char, origin, box, angle, min(box[2] - box[0], box[3] - box[1])


def _native_diagonal_line_is_proven(glyphs: list[tuple]) -> bool:
    """用整行原点的主轴、跨度、残差及墨迹包络确认真实斜排，不把局部字形倾斜当行方向。"""
    if len(glyphs) < 4 or len({tuple(item[1]) for item in glyphs}) < 4:
        return False
    scale = statistics.median(item[4] for item in glyphs)
    cx = math.fsum(item[1][0] for item in glyphs) / len(glyphs)
    cy = math.fsum(item[1][1] for item in glyphs) / len(glyphs)
    points = [(item[1][0] - cx, item[1][1] - cy) for item in glyphs]
    xx = math.fsum(x * x for x, _y in points)
    yy = math.fsum(y * y for _x, y in points)
    xy = math.fsum(x * y for x, y in points)
    if not all(math.isfinite(value) for value in (xx, yy, xy)):
        return False
    theta = 0.5 * math.atan2(2 * xy, xx - yy)
    axis = math.degrees(theta) % 180.0
    if min(axis, abs(axis - 90.0), 180.0 - axis) <= _PDFTEXT_HORIZONTAL_BASELINE_MAX_ANGLE_DEGREES:
        return False
    if any(min(abs(item[3] - axis), 180.0 - abs(item[3] - axis)) > 2.0 for item in glyphs):
        return False
    cosine, sine = math.cos(theta), math.sin(theta)
    along = [x * cosine + y * sine for x, y in points]
    across = [-x * sine + y * cosine for x, y in points]
    span = max(along) - min(along)
    if span < 3.0 * scale or max(abs(value) for value in across) > 0.25 * scale:
        return False
    box = _bbox_union_many([item[2] for item in glyphs])
    # 整行外框应随斜向主轴同时向两轴展开；异常巨框或错位墨迹不能只凭原点直线被删除。
    if box[2] - box[0] < span * abs(cosine) - 0.5 * scale or box[3] - box[1] < span * abs(sine) - 0.5 * scale:
        return False
    ink_across = [
        -(x - cx) * sine + (y - cy) * cosine
        for item in glyphs
        for x in (item[2][0], item[2][2])
        for y in (item[2][1], item[2][3])
    ]
    typical_band = statistics.median(
        abs(sine) * (item[2][2] - item[2][0]) + abs(cosine) * (item[2][3] - item[2][1]) for item in glyphs
    )
    return max(ink_across) - min(ink_across) <= typical_band + 0.5 * scale


def _native_diagonal_space_is_owned(space: tuple, glyphs: list[tuple]) -> bool:
    """空格不提供斜行证明；只有原方向、原点和行内位置吻合时才随已证物理行移除。"""
    angle = glyphs[0][3]
    difference = abs(space[3] - angle)
    if min(difference, 180.0 - difference) > 2.0:
        return False
    cosine, sine = math.cos(math.radians(angle)), math.sin(math.radians(angle))
    cx, cy = glyphs[0][1]
    scale = statistics.median(item[4] for item in glyphs)
    along = [(item[1][0] - cx) * cosine + (item[1][1] - cy) * sine for item in glyphs]
    dx, dy = space[1][0] - cx, space[1][1] - cy
    return (
        min(along) - 6.0 * scale <= dx * cosine + dy * sine <= max(along) + 6.0 * scale
        and abs(-dx * sine + dy * cosine) <= 0.25 * scale
    )


def _filter_native_direction_chars(chars: list[Char], *, page_rotation: int = 0) -> list[Char]:
    """在视觉分段前按空间连续性恢复候选物理行，只移除完整斜行证据认领的原字。"""
    rejected: set[int] = set()
    group: list[tuple] = []
    spaces: list[tuple] = []
    cardinal_page = page_rotation % 90 == 0

    def finish() -> None:
        """局部行完整通过几何门后才登记成员，短片段和证据不足的输入原样保留。"""
        if _native_diagonal_line_is_proven(group):
            rejected.update(id(item[0]) for item in group)
            rejected.update(id(item[0]) for item in spaces if _native_diagonal_space_is_owned(item, group))
        group.clear()
        spaces.clear()

    for char in chars:
        # 最常见的标准原字且没有待判斜行时直接通过，避免常规页逐字重复角度和墨迹检查。
        if cardinal_page and not group and not spaces and char.get("rotation") == 0.0:
            continue
        text = str(char.get("char") or "")
        if text in {"\n", "\r", "\x02"}:
            finish()
            continue
        if not text.strip():
            space = _native_diagonal_glyph(char, page_rotation, _allow_space=True)
            if space is not None:
                spaces.append(space)
            continue
        if char.get("is_generated"):
            continue
        item = _native_diagonal_glyph(char, page_rotation)
        if item is None:
            finish()
            continue
        if group:
            previous = group[-1]
            difference = abs(item[3] - group[0][3])
            angle = math.radians(group[0][3])
            dx, dy = item[1][0] - previous[1][0], item[1][1] - previous[1][1]
            along = dx * math.cos(angle) + dy * math.sin(angle)
            across = -dx * math.sin(angle) + dy * math.cos(angle)
            scale = max(item[4], previous[4])
            if min(difference, 180.0 - difference) > 2.0 or abs(along) > 6.0 * scale or abs(across) > 0.5 * scale:
                finish()
        group.append(item)
    finish()
    return [char for char in chars if id(char) not in rejected] if rejected else chars


def _deduplicate_overprinted_neighbors(chars, lines):
    """负字号粗体的细字可能漏过去重；以紧随它的已去重字的各层原始索引验证。"""
    # 限于同一视觉行中“叠印残笔 + 汉字尾词”的断行；正常的段末标点继续原样物化。
    repeated = {
        c["char_idx"]
        for run, tail in zip(lines, lines[1:])
        if run.split_from_row
        and not run.angle
        and run.visual_row_id == tail.visual_row_id
        and re.fullmatch(r"([\u3400-\u9fff])(?:\s*\1)+", run.text.strip())
        and re.fullmatch(r"[\u3400-\u9fff]{1,2}", tail.text.strip())
        and tail.bbox[0] >= run.bbox[2]
        for c in run.chars
        if not c.get("is_generated")
    }
    if not repeated:
        return chars
    witnesses = [
        c
        for c in chars
        if len(c.get("source_indices", ())) >= 3
        and (c.get("font") or {}).get("size", 0) < 0
        and any(i - 1 in repeated for i in c["source_indices"])
    ]
    if not witnesses:
        return chars
    indexed = {c["char_idx"]: c for c in chars}
    removed = set()
    replacements = {}
    for witness in witnesses:
        previous = [indexed.get(i - 1) for i in witness["source_indices"]]
        if any(c is None or c.get("is_generated") for c in previous):
            continue
        first = previous[0]
        if not re.fullmatch(r"[\u3400-\u9fff]", first["char"]) or not first.get("tight_bbox"):
            continue
        box = first["tight_bbox"]
        tolerance = 0.05 * (box[2] - box[0])
        if all(
            c["char"] == first["char"]
            and c.get("font") == first.get("font") == witness.get("font")
            and c.get("tight_bbox")
            and max(abs(a - b) for a, b in zip(c["tight_bbox"], box)) <= tolerance
            for c in previous
        ):
            replacements[first["char_idx"]] = dict(
                first, source_indices=tuple(i for c in previous for i in c.get("source_indices", (c["char_idx"],)))
            )
            for duplicate in previous[1:]:
                removed.add(duplicate["char_idx"])
                # PDFium 回跳去重印行首时生成的逆向空格随该副本一起消失。
                space = indexed.get(duplicate["char_idx"] - 1)
                if (
                    space
                    and space.get("is_generated")
                    and space["char"] == " "
                    and space.get("origin")
                    and space["origin"][0] < box[0]
                ):
                    removed.add(space["char_idx"])
    if not removed:
        return chars
    return [replacements.get(c["char_idx"], c) for c in chars if c["char_idx"] not in removed]


def _build_native_line_items_from_chars(
    chars: list[Char],
    page_size: tuple[float, float],
    *,
    page_rotation: int = 0,
    supported_angles: Sequence[float] = _SUPPORTED_PDFTEXT_LINE_ANGLES,
) -> list[_LineItem]:
    """连续消费字符到视觉 run，省去基础片段和粗行的 Python 中间物化。"""

    chars = _filter_native_direction_chars(chars, page_rotation=page_rotation)
    native = get_native()
    records = native.prepare_visual_lines(chars, page_size, page_rotation, supported_angles)
    if records is None:
        raise ValueError("native visual line preparation rejected normalized characters")
    return _build_native_line_items_from_records(records, page_size)


def _build_native_line_items_from_records(records, page_size):
    """把已完成原生计算的视觉记录物化为原有行对象，供字符列表和自有快照共用。"""
    normal_items: list[_LineItem] = []
    formula_items: list[_LineItem] = []
    for text, bbox, angle, members, row_id, run_index, split, formula, coarse, metrics, terminal in records:
        item = _LineItem(
            text=text,
            bbox=bbox,
            angle=angle,
            source_index=-1,
            chars=members,
            visual_row_id=row_id,
            run_index=run_index,
            split_from_row=split,
            formula_candidate_only=formula,
        )
        if coarse:
            local = _rotate_bbox_to_upright(bbox, page_size, angle)
            item.effective_height = max(0.1, local[3] - local[1])
        elif metrics is not None:
            height, width, signature, coverage, weight, emphasis, typography, scale = metrics
            item.effective_height = item.em_height = height
            item.native_typographic_scale = scale
            item.median_glyph_width = width
            item.font_signature = signature
            item.font_coverage = coverage
            item.dominant_font_weight = weight
            item.leading_emphasis_width = emphasis
            item.leading_typography_width = typography
            item.paragraph_terminal = terminal
        else:
            _fill_native_typography(item, page_size)
        (formula_items if formula else normal_items).append(item)
    stable_items = _merge_native_inline_scripts(normal_items, page_size)
    for source_index, item in enumerate(stable_items):
        item.source_index = source_index
    formula_items = _merge_native_inline_scripts(formula_items, page_size)
    for source_index, item in enumerate(formula_items, start=len(stable_items)):
        item.source_index = source_index
    output = [*stable_items, *formula_items]
    output.sort(key=lambda item: (item.visual_row_id if item.visual_row_id is not None else math.inf, item.run_index))
    return output


def _extract_decorative_text_rules(
    lines: list[_LineItem],
    page_size: tuple[float, float],
) -> tuple[list[_LineItem], list[_AxisLine]]:
    """把宽幅私用区重复字形转为装饰分隔线，避免其进入文本块。"""

    retained: list[_LineItem] = []
    decorative_rules: list[_AxisLine] = []
    for line in lines:
        local_bbox = _rotate_bbox_to_upright(
            line.bbox,
            page_size,
            line.angle,
        )
        local_page_width = page_size[1] if line.angle in {90, 270} else page_size[0]
        local_page_height = page_size[0] if line.angle in {90, 270} else page_size[1]
        compact_text = "".join(
            char for char in line.text if not char.isspace() and (char.isprintable() or unicodedata.category(char) == "Co")
        )
        private_use_count = sum(unicodedata.category(char) == "Co" for char in compact_text)
        repeated_count = max(
            Counter(compact_text).values(),
            default=0,
        )
        local_width = max(0.0, local_bbox[2] - local_bbox[0])
        local_height = max(0.1, local_bbox[3] - local_bbox[1])
        is_decorative_rule = (
            len(compact_text) >= 8
            and private_use_count / len(compact_text) >= 0.8
            and repeated_count / len(compact_text) >= 0.8
            and local_width >= 0.4 * local_page_width
            and local_width / local_height >= 20.0
            and _bbox_center_y(local_bbox) <= 0.2 * local_page_height
        )
        if not is_decorative_rule:
            retained.append(line)
            continue
        decorative_rules.append(
            _AxisLine(
                bbox=line.bbox,
                width=min(1.0, local_height),
                orientation=("vertical" if line.angle in {90, 270} else "horizontal"),
            )
        )
    return retained, decorative_rules


def _split_native_visual_runs(
    line: _LineItem,
    page_size: tuple[float, float],
    *,
    visual_bboxes: Mapping[int, BBox] | None = None,
    preserve_vertical_bbox: BBox | None = None,
) -> list[_LineItem]:
    """批量处理视觉 run 几何，Python 保留文字清洗及原对象物化。"""
    from ._native_geometry import glyph_flags, raw_bbox

    native = get_native()
    tokens = [(char, str(char.get("char") or "")) for char in line.chars]
    tokens = [(char, text) for char, text in tokens if text not in {"\r", "\n"}]
    flags = [glyph_flags(text) for _char, text in tokens]
    boxes = [raw_bbox(char.get("bbox")) for char, _text in tokens]
    overrides = [
        raw_bbox(visual_bboxes.get(char.get("char_idx")))
        if visual_bboxes is not None and isinstance(char.get("char_idx"), int) and flag & 1
        else None
        for (char, _text), flag in zip(tokens, flags)
    ]
    ranges = native.visual_runs(boxes, overrides, flags, page_size, line.angle)
    if not ranges:
        # 无可见字形是合法输入：保留原行对象和清洗后的文字。
        text = _normalize_native_run_text(line.text)
        if not text:
            return []
        local_bbox = _rotate_bbox_to_upright(line.bbox, page_size, line.angle)
        line.text = text
        line.effective_height = max(0.1, local_bbox[3] - local_bbox[1])
        return [line]
    output = []
    for run_index, (start, end, run_bbox) in enumerate(ranges):
        run_tokens = tokens[start:end]
        text = _normalize_native_run_text("".join(text for _char, text in run_tokens))
        if not text or run_bbox is None:
            continue
        if preserve_vertical_bbox is not None:
            local = _rotate_bbox_to_upright(run_bbox, page_size, line.angle)
            vertical = _rotate_bbox_to_upright(preserve_vertical_bbox, page_size, line.angle)
            run_bbox = _rotate_bbox_from_upright((local[0], vertical[1], local[2], vertical[3]), page_size, line.angle)
        item = _LineItem(
            text=text,
            bbox=run_bbox,
            angle=line.angle,
            source_index=-1,
            chars=[char for char, _text in run_tokens],
            visual_row_id=line.visual_row_id,
            run_index=run_index,
            split_from_row=len(ranges) > 1,
            formula_candidate_only=line.formula_candidate_only,
        )
        _fill_native_typography(item, page_size)
        output.append(item)
    return output


def _resplit_native_visual_runs(
    lines: list[_LineItem],
    page_size: tuple[float, float],
    visual_bboxes: Mapping[int, BBox],
    *,
    source_index_start: int | None = None,
) -> tuple[list[_LineItem], dict[int, _NativeVisualResplit]]:
    """重切跨栏粗行，并返回供行内 evidence 分片使用的来源映射。"""

    if not lines or not visual_bboxes:
        return list(lines), {}
    next_source_index = (
        source_index_start
        if source_index_start is not None
        else max(
            (line.source_index for line in lines),
            default=-1,
        )
        + 1
    )
    output: list[_LineItem] = []
    resplits: dict[int, _NativeVisualResplit] = {}
    for line in lines:
        local_bbox = _rotate_bbox_to_upright(
            line.bbox,
            page_size,
            line.angle,
        )
        local_page_height = page_size[0] if line.angle in {90, 270} else page_size[1]
        local_page_width = page_size[1] if line.angle in {90, 270} else page_size[0]
        if (
            line.semantic_type is not None
            or local_bbox[2] - local_bbox[0] < 0.45 * local_page_width
            or _bbox_center_y(local_bbox) < 0.07 * local_page_height
            or _bbox_center_y(local_bbox) > 0.93 * local_page_height
        ):
            output.append(line)
            continue
        members = _split_native_visual_runs(
            line,
            page_size,
            visual_bboxes=visual_bboxes,
            preserve_vertical_bbox=line.bbox,
        )
        if len(members) <= 1:
            output.append(line)
            continue
        local_members = sorted(
            (
                _rotate_bbox_to_upright(
                    member.bbox,
                    page_size,
                    member.angle,
                )
                for member in members
            ),
            key=lambda bbox: bbox[0],
        )
        column_split = (
            len(local_members) == 2
            and all(bbox[2] - bbox[0] >= 0.15 * local_page_width for bbox in local_members)
            and local_members[1][0] - local_members[0][2] >= 0.02 * local_page_width
            and local_members[0][2] <= 0.52 * local_page_width
            and local_members[1][0] >= 0.48 * local_page_width
        )
        if not column_split:
            output.append(line)
            continue
        for member_index, member in enumerate(members):
            member.source_index = line.source_index if member_index == 0 else next_source_index
            if member_index > 0:
                next_source_index += 1
            member.visual_row_id = line.visual_row_id
            member.run_index = line.run_index + member_index
            member.source_bbox = member.bbox
            member.baseline = line.baseline
            member.geometry_state = line.geometry_state
            member.geometry_confidence = line.geometry_confidence
            member.split_y_candidate = line.split_y_candidate
            member.em_height = line.em_height or member.effective_height
            member.split_from_row = True
            member.preserve_split_boundary = line.preserve_split_boundary
            member.semantic_type = line.semantic_type
            member.formula_candidate_only = line.formula_candidate_only
            member.style_scale_repaired = line.style_scale_repaired
            output.append(member)
        resplits[line.source_index] = _NativeVisualResplit(
            source=line,
            members=tuple(members),
        )
    output.sort(
        key=lambda item: (
            item.visual_row_id if item.visual_row_id is not None else math.inf,
            item.run_index,
            item.source_index,
        )
    )
    return output, resplits


def _normalize_native_run_text(text: str) -> str:
    """清理原生 run 文本，并把字母后的 PDF 软断词标记转换成 ASCII hyphen。"""

    return get_native().clean_pdf_text(str(text or ""), False, True)


def _sanitize_pdf_control_text(text: str, *, preserve_newlines: bool) -> str:
    """公式与代码块按需保留换行，不折叠原始缩进。"""
    return get_native().clean_pdf_text(str(text or ""), preserve_newlines, False)


def _measure_native_typography(line: _LineItem, page_size: tuple[float, float]):
    """组行后需要单独查询字宽时，复用完整排版计算的可见字形与裁剪规则。"""
    from ._native_geometry import glyph_flags

    result = get_native().typography_owned(line, page_size, glyph_flags, _normalized_font_family)
    if result is None:
        raise ValueError("native typography rejected line records")
    return result


def _fill_native_typography(line: _LineItem, page_size: tuple[float, float]) -> None:
    """用同一份原生排版统计回写视觉行属性。"""
    result = _measure_native_typography(line, page_size)
    (height, width, _winner, coverage, weight, emphasis, typography), signature = result
    line.effective_height = height
    line.em_height = line.em_height if line.em_height > 0 else height
    line.median_glyph_width = width
    line.font_signature = signature
    line.font_coverage = coverage
    line.dominant_font_weight = weight
    line.leading_emphasis_width = emphasis
    line.leading_typography_width = typography
    line.paragraph_terminal = _native_sentence_terminal(line)


def _native_sentence_terminal(line: _LineItem) -> bool:
    """识别真正句尾及其后的小字号引用，普通小数或同字号数字不能充当句末引用。"""
    return get_native().pdf_sentence_terminal(line.text, line.angle, line.chars)


def _native_typographic_scale(line: _LineItem) -> float:
    """返回原生行的字体尺度，禁止 loose 空间高度参与上下标字号比较。"""

    cached = line.native_typographic_scale
    if cached is not None and math.isfinite(cached) and cached > 0:
        return cached
    font_sizes: list[float] = []
    for char in line.chars:
        try:
            font_size = float((char.get("font") or {}).get("size") or 0.0)
        except (TypeError, ValueError):
            continue
        font_sizes.append(font_size)
    scale = get_native().pdf_typographic_scale(font_sizes)
    return scale if scale is not None else max(0.1, line.em_height or line.effective_height)


def _native_inline_script_matches(lines, page_size):
    """对任意行数使用同一原生上下标配对；Python 只准备文字类别和行身份。"""

    rows, angles = {}, {}
    records = []
    for line in lines:
        compact = "".join(char for char in line.text if not char.isspace())
        records.append(
            (
                _rotate_bbox_to_upright(line.bbox, page_size, line.angle),
                float(line.effective_height),
                float(_native_typographic_scale(line)),
                len(compact),
                _INLINE_REFERENCE_MARKER_RE.fullmatch(compact) is not None,
                rows.setdefault(line.visual_row_id, len(rows)),
                angles.setdefault(line.angle, len(angles)),
            )
        )
    result = get_native().inline_script_matches(records)
    if result is None:
        raise ValueError("native inline script matcher rejected normalized lines")
    matches, detached_pairs = {}, set()
    for small, base, prefix, detached in result:
        position = "prefix" if prefix else "suffix"
        matches.setdefault(base, {})[position] = small
        if detached:
            detached_pairs.add((small, base, position))
    return matches, detached_pairs


def _merge_native_inline_scripts(
    lines: list[_LineItem],
    page_size: tuple[float, float],
) -> list[_LineItem]:
    """以 mutual-nearest 规则把跨粗行的小字号前后置标记合入主体视觉行。"""

    matches, detached_candidate_pairs = _native_inline_script_matches(lines, page_size)

    consumed_small_indices = {small_index for positions in matches.values() for small_index in positions.values()}
    merged_base_indices: set[int] = set()

    def merge_children(base_index: int, visiting: set[int], recurse) -> None:
        """显式传递递归函数，避免自引用闭包滞留已消费行；先合并更小标记。"""

        if base_index in merged_base_indices or base_index in visiting:
            return
        visiting.add(base_index)
        positions = matches.get(base_index, {})
        for child_index in positions.values():
            recurse(child_index, visiting, recurse)
        base = lines[base_index]
        stable_source_indices = [
            source_index
            for source_index in [base.source_index, *(lines[child_index].source_index for child_index in positions.values())]
            if source_index >= 0
        ]
        if stable_source_indices:
            base.source_index = min(stable_source_indices)
        formula_candidate_only = base.formula_candidate_only and all(
            lines[child_index].formula_candidate_only for child_index in positions.values()
        )
        merged_bbox = base.bbox
        merged_chars = list(base.chars)
        if "prefix" in positions:
            prefix_index = positions["prefix"]
            prefix = lines[prefix_index]
            base.text = f"{prefix.text.strip()} {base.text.lstrip()}"
            merged_bbox = _bbox_union(merged_bbox, prefix.bbox)
            merged_chars = [*prefix.chars, *merged_chars]
            base.split_from_row = base.split_from_row or prefix.split_from_row
            base.inline_math_regions.extend(prefix.inline_math_regions)
        if "suffix" in positions:
            suffix_index = positions["suffix"]
            suffix = lines[suffix_index]
            base.text = f"{base.text.rstrip()}{suffix.text.strip()}"
            merged_bbox = _bbox_union(merged_bbox, suffix.bbox)
            merged_chars.extend(suffix.chars)
            base.split_from_row = base.split_from_row or suffix.split_from_row
            base.inline_math_regions.extend(suffix.inline_math_regions)
        base.bbox = merged_bbox
        base.chars = merged_chars
        # 只有低重叠外置候选才需要按完整二维 bbox 计算后继行距；普通上下标保持原有基线行为。
        base.restored_inline_cluster = base.restored_inline_cluster or any(
            lines[child_index].restored_inline_cluster or (child_index, base_index, position) in detached_candidate_pairs
            for position, child_index in positions.items()
        )
        base.formula_candidate_only = formula_candidate_only
        _fill_native_typography(base, page_size)
        visiting.remove(base_index)
        merged_base_indices.add(base_index)

    # 从最终不会被消费的根主体开始，确保 small -> medium -> large 链不会丢失最小节点。
    root_base_indices = [base_index for base_index in matches if base_index not in consumed_small_indices]
    for base_index in root_base_indices:
        merge_children(base_index, set(), merge_children)
    for base_index in matches:
        merge_children(base_index, set(), merge_children)

    output = [line for index, line in enumerate(lines) if index not in consumed_small_indices]
    output.sort(key=lambda item: (item.visual_row_id if item.visual_row_id is not None else math.inf, item.run_index))
    return output


def attach_interior_scripts(lines, page_size):
    """利用实际字形空槽和基线偏移，把孤立小标记插入唯一的单字母变量后。"""
    singles = [
        line
        for line in lines
        if line.angle == 0 and not line.semantic_type and len(line.chars) == 1 and len(line.text) == 1 and line.text.isalpha()
    ]
    consumed = set()
    for small in singles:
        glyph = small.chars[0]
        if not glyph.get("origin") or glyph.get("char_idx") is None or glyph.get("char") != small.text:
            continue
        slots = []
        for base in lines:
            if (
                base.angle
                or base.semantic_type
                or base.formula_candidate_only
                or not base.effective_height
                or not base.bbox[0] < small.bbox[0] < base.bbox[2]
                or not base.bbox[1] < glyph["origin"][1] < base.bbox[3]
                or not 0.45 <= small.effective_height / base.effective_height <= 0.78
            ):
                continue
            for i, char in enumerate(base.chars[:-2]):
                letter = char["char"]
                if (
                    len(letter) != 1
                    or not letter.isalpha()
                    or not char.get("origin")
                    or (i and not base.chars[i - 1]["char"].isspace())
                    or not base.chars[i + 1]["char"].isspace()
                    or not 0 <= small.bbox[0] - char["bbox"][2] <= 1
                    or small.bbox[2] > base.chars[i + 2]["bbox"][0]
                    or not 0.18 <= abs(glyph["origin"][1] - char["origin"][1]) / base.effective_height <= 0.6
                ):
                    continue
                # 正体大写变量须有同一基线的正常字号因子佐证，防止误配普通首字母。
                italic = (char.get("font") or {}).get("flags", 0) & 64
                if not italic and not (
                    letter.isupper()
                    and any(
                        other is not small
                        and other.text == small.text
                        and 0 <= other.bbox[0] - base.bbox[2] <= 3 * base.effective_height
                        and abs(other.effective_height - base.effective_height) < 0.12 * base.effective_height
                        and other.chars[0].get("origin")
                        and abs(other.chars[0]["origin"][1] - char["origin"][1]) < 0.1 * base.effective_height
                        for other in lines
                        if other.chars and other.angle == 0
                    )
                ):
                    continue
                if _normalize_native_run_text("".join(c["char"] for c in base.chars)) == base.text:
                    slots.append((base, i + 1))
        if len(slots) != 1:
            continue
        base, index = slots[0]
        if any(c.get("char_idx") == glyph["char_idx"] for c in base.chars):
            continue
        role = "sub" if glyph["origin"][1] > base.chars[index - 1]["origin"][1] else "sup"
        base.interior_scripts += ((glyph["char_idx"], role),)
        base.chars.insert(index, glyph)
        base.text = _normalize_native_run_text("".join(c["char"] for c in base.chars))
        base.bbox = _bbox_union(base.bbox, small.bbox)
        if base.ink_bbox and small.ink_bbox:
            base.ink_bbox = _bbox_union(base.ink_bbox, small.ink_bbox)
        _fill_native_typography(base, page_size)
        consumed.add(id(small))
    return [line for line in lines if id(line) not in consumed]


def _get_pdf_drawing_lines(pdf_doc: PDFDocument, page_idx: int) -> list[_AxisLine]:
    """读取 PDFDocument 的公共绘图线结果，并隔离具体 PDFium 类型。"""

    return _coerce_pdf_drawing_lines(pdf_doc.get_page_drawing_lines(page_idx))


def _coerce_pdf_drawing_lines(drawing_lines: Sequence[PDFDrawingLine]) -> list[_AxisLine]:
    """把独立接口或批量快照中的绘图线统一转换为 Flash 内部坐标类型。"""

    output: list[_AxisLine] = []
    for drawing_line in drawing_lines:
        bbox = _coerce_bbox(drawing_line.bbox)
        if bbox is None:
            continue
        output.append(
            _AxisLine(
                bbox=bbox,
                width=max(0.0, float(drawing_line.width)),
                orientation=drawing_line.orientation,
            )
        )
    return output


def _median_native_glyph_width(line: _LineItem, page_size: tuple[float, float]) -> float | None:
    """返回单个原生 run 的可见字符中位宽度，缺少字符时返回空。"""

    if line.median_glyph_width is None and line.chars:
        metrics, _signature = _measure_native_typography(line, page_size)
        line.median_glyph_width = metrics[1]
    return line.median_glyph_width
