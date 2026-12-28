"""使用 PDF 原生字符的几何和字体证据，为表格 HTML 恢复上下标、强调和换行。"""

from __future__ import annotations

import html
import re
from collections import defaultdict
from dataclasses import replace
from typing import Any

from ....document.pdf.text._contracts import Char
from ...._compute_backend import get_native
from ....schema import BBox
from ._script_geometry import ScriptRole
from ._table_recovery.candidate import serialize_native_table_html
from ._table_recovery.contracts import (
    NativeTableCell,
    NativeTableGlyph,
    NativeTableInput,
    NativeTableResult,
    NativeTableRule,
    NativeTableText,
)
from ._table_recovery.geometry import page_bbox_to_table_local
from ._table_recovery.text import build_cell_text_parts, cell_text_rows, cell_writing_angle
from .geometry import _bbox_union_many, _coerce_bbox
from .inline.common import _ordered_line_chars
from .inline.scripts import (
    _fraction_member_indices,
    _prepare_fraction_rules,
    _script_line_char_roles,
)
from .inline.detection import _char_font_styles, _pdf_font_metadata
from .inline.types import PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT, PDF_FONT_ITALIC_FLAG
from .line_merging import _merge_overlapping_inline_text_clusters
from .models import _LineItem
from .native_text import _fill_native_typography

_OWNED_CELL_BATCH_CHAR_LIMIT = 8192
_owned_cell_batches = 0
_owned_cell_lines = 0
_owned_cell_rechecks = 0
_ITALIC_FONT_NAME_RE = re.compile(r"(?i:italic|oblique|slant)|(?:(?<![a-zA-Z])(?i:ital)|(?<=[a-z])Ital)(?![a-z])")


def _has_italic_font_name(name: str) -> bool:
    """识别全称和独立或驼峰式 Ital 标记，避免把 Digital 等普通词判为斜体。"""
    return bool(_ITALIC_FONT_NAME_RE.search(name))


def _char_inline_font_styles(char: Char) -> tuple[bool, bool]:
    """沿用字符粗体证据，并用显式字体名补足缺失的斜体标志。"""
    name, flags, _ = _pdf_font_metadata(char)
    return "bold" in _char_font_styles(char), bool(flags & PDF_FONT_ITALIC_FLAG) or _has_italic_font_name(name)


def _alnum_style_counts(
    glyphs: list[NativeTableGlyph],
    chars_by_source: dict[int, Char],
) -> dict[tuple[bool, bool] | None, int]:
    """按字体累计字母数字；单列未知来源，避免把不完整的行当成一致样式。"""
    counts = defaultdict(int)
    for glyph in glyphs:
        count = sum(ch.isalnum() for ch in glyph.text)
        if count:
            char = chars_by_source.get(glyph.source_index)
            counts[_char_inline_font_styles(char) if char is not None else None] += count
    return counts


def _contains_cjk(text: str) -> bool:
    """判断文本是否包含常见中日韩表意字符。"""
    return any("\u3400" <= ch <= "\u9fff" for ch in text)


def _cell_has_internal_style_contrast(
    glyphs: list[NativeTableGlyph],
    median_height: float,
    chars_by_source: dict[int, Char],
) -> bool:
    """两种已知样式各自形成连续有效片段时才保留强调，排除散落单字和中文伪粗体错配。"""
    if not glyphs or cell_writing_angle(glyphs) is None:
        return False
    rows, _ = cell_text_rows(glyphs, median_height)
    qualified: set[tuple[bool, bool]] = set()
    cjk_styles: set[tuple[bool, bool]] = set()
    has_uniform_bold_line = False
    for row in rows:
        line_counts = _alnum_style_counts(row, chars_by_source)
        if len(line_counts) == 1:
            line_style, line_alnum = next(iter(line_counts.items()))
            if line_style == (True, False) and line_alnum >= PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT:
                has_uniform_bold_line = True
        run_style: tuple[bool, bool] | None = None
        run_alnum = 0
        for glyph in row:
            char = chars_by_source.get(glyph.source_index)
            style = _char_inline_font_styles(char) if char is not None else None
            if style is not None and _contains_cjk(glyph.text):
                cjk_styles.add(style)
            alnum = sum(ch.isalnum() for ch in glyph.text)
            if style == run_style:
                run_alnum += alnum
            else:
                if run_style is not None and run_alnum >= PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT:
                    qualified.add(run_style)
                run_style = style
                run_alnum = alnum
        if run_style is not None and run_alnum >= PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT:
            qualified.add(run_style)
    if len(qualified) < 2:
        return False
    # 中文 PDF 常以描边伪粗体搭配拉丁真粗体，导致同行内只有穿插的英文/数字被判成粗体。
    if (
        cjk_styles
        and not any(bold for bold, _ in cjk_styles)
        and qualified == {(False, False), (True, False)}
        and not has_uniform_bold_line
    ):
        return False
    return True


def _style_break_predecessors(
    glyphs: list[NativeTableGlyph],
    median_height: float,
    chars_by_source: dict[int, Char],
) -> dict[int, frozenset[int]]:
    """给跨样式的相邻视觉行建立来源映射，仅两侧均为可靠单一样式时允许换行。"""
    if not glyphs or cell_writing_angle(glyphs) is None:
        return {}
    rows, _ = cell_text_rows(glyphs, median_height)
    if len(rows) < 2:
        return {}
    predecessors = {}
    previous_style = None
    for index, row in enumerate(rows):
        counts = _alnum_style_counts(row, chars_by_source)
        style = None
        if len(counts) == 1:
            candidate, count = next(iter(counts.items()))
            if count >= PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT:
                style = candidate
        if previous_style is not None and style is not None and previous_style != style:
            previous_sources = frozenset(g.source_index for g in rows[index - 1])
            predecessors.update((g.source_index, previous_sources) for g in row)
        previous_style = style
    return predecessors


def table_script_stats() -> tuple[int, int, int]:
    """报告表格上下标快照批次、命中行数和需要语义精炼的行数。"""
    return _owned_cell_batches, _owned_cell_lines, _owned_cell_rechecks


def _table_char_map(chars: tuple[Char, ...]) -> dict[int, Char]:
    """按合法 char_idx 建立页面字符查询表，重复索引保留首项。"""

    output: dict[int, Char] = {}
    for fallback_index, char in enumerate(chars):
        char_idx = char.get("char_idx", fallback_index)
        if isinstance(char_idx, bool) or not isinstance(char_idx, int):
            continue
        output.setdefault(char_idx, char)
    return output


def _cell_glyphs(
    result: NativeTableResult,
    cell: NativeTableCell,
    glyph_by_source: dict[int, NativeTableGlyph] | None = None,
) -> list[NativeTableGlyph]:
    """按 cell 的稳定字符来源收集并恢复视觉行内顺序。"""

    if glyph_by_source is None:
        glyph_by_source = {glyph.source_index: glyph for glyph in result.text.glyphs}
    glyphs = sorted(
        (glyph_by_source[source_index] for source_index in cell.source_char_indices if source_index in glyph_by_source),
        key=lambda glyph: (glyph.visual_row, glyph.bbox[0], glyph.bbox[1], glyph.glyph_id),
    )
    if len(glyphs) < 2 or cell_writing_angle(glyphs) != 0:
        return glyphs
    rows, _ = cell_text_rows(glyphs, result.text.median_glyph_height, cell_bbox=cell.bbox)
    # 仅为格内细分的行创建阅读副本，避免样式判定把换行的末位数字重新并入上一行。
    if any(a[0].visual_row == b[0].visual_row for a, b in zip(rows, rows[1:])):
        return [replace(glyph, visual_row=i) for i, row in enumerate(rows) for glyph in row]
    return glyphs


def _cell_visual_lines(
    glyphs: list[NativeTableGlyph],
    chars_by_source: dict[int, Char],
    page_size: tuple[float, float],
    angle: int,
) -> list[_LineItem]:
    """把一个 cell 的 glyph 按 visual row 转换成正文公式分段使用的行。"""

    relative_angle = cell_writing_angle(glyphs)
    if relative_angle is None:
        return []
    grouped: dict[int, list[NativeTableGlyph]] = defaultdict(list)
    if relative_angle:
        rows, _height = cell_text_rows(glyphs, 1.0)
        grouped.update(enumerate(rows))
        angle = (angle + relative_angle) % 360
    else:
        for glyph in glyphs:
            grouped[glyph.visual_row].append(glyph)

    lines: list[_LineItem] = []
    for visual_row, row_glyphs in sorted(grouped.items()):
        # 输入 glyph 已按 visual_row、x、y 和 glyph_id 排序；分组遍历保持
        # 该顺序，因此这里不再对同一 visual row 重复执行一次稳定排序。
        ordered = row_glyphs
        chars = [chars_by_source[glyph.source_index] for glyph in ordered if glyph.source_index in chars_by_source]
        bboxes = [bbox for char in chars if (bbox := _coerce_bbox(char.get("bbox"))) is not None]
        if not chars or not bboxes:
            continue
        line = _LineItem(
            text="".join(glyph.text for glyph in ordered),
            bbox=_bbox_union_many(bboxes),
            angle=angle,
            source_index=visual_row,
            chars=chars,
            visual_row_id=visual_row,
        )
        lines.append(line)
    # 排版特征只供多行二维合并使用；单行会原样进入字符脚本判定，
    # 该路径只读取 chars/angle/公式区域，不读取行级字体或高度统计。
    if len(lines) > 1:
        for line in lines:
            _fill_native_typography(line, page_size)
    return lines


def _rule_overlaps_boundary(
    rule_bbox: BBox,
    boundary_y: float,
    boundary_left: float,
    boundary_right: float,
    tolerance: float,
) -> bool:
    """判断局部横线是否与一个逻辑 cell 的水平边界重合。"""

    rule_y = (rule_bbox[1] + rule_bbox[3]) / 2.0
    if abs(rule_y - boundary_y) > tolerance:
        return False
    overlap = min(rule_bbox[2], boundary_right) - max(rule_bbox[0], boundary_left)
    rule_width = rule_bbox[2] - rule_bbox[0]
    boundary_width = boundary_right - boundary_left
    return overlap > 0 and overlap / max(1e-6, min(rule_width, boundary_width)) >= 0.5


def _non_grid_fraction_rules(
    table_input: NativeTableInput,
    result: NativeTableResult,
) -> list[NativeTableRule]:
    """移除与恢复后 cell 边界重合的横线，仅保留可能的分式线。"""

    tolerance = max(0.75, 0.12 * result.text.median_glyph_height)
    output: list[NativeTableRule] = []
    for rule in table_input.drawing_lines:
        if rule.orientation != "horizontal":
            continue
        local_bbox = page_bbox_to_table_local(rule.bbox, table_input.table_bbox, table_input.angle)
        if local_bbox is None:
            continue
        is_grid_rule = any(
            _rule_overlaps_boundary(
                local_bbox,
                boundary_y,
                cell.bbox[0],
                cell.bbox[2],
                max(tolerance, rule.width),
            )
            for cell in result.cells
            for boundary_y in (cell.bbox[1], cell.bbox[3])
        )
        if not is_grid_rule:
            output.append(rule)
    return output


def _drop_shifted_word_prefixes(chars: list[dict[str, Any]], roles: list[ScriptRole]) -> None:
    """拒绝普通字母词仅首字母偏移的弱候选，完整同基线词由精炼层闭合。"""

    start = 0
    while start < len(chars):
        if not str(chars[start].get("char", "")).isalpha():
            start += 1
            continue
        end = start + 1
        while end < len(chars) and str(chars[end].get("char", "")).isalpha():
            end += 1
        if end - start >= 2 and roles[start] != "body" and all(role == "body" for role in roles[start + 1 : end]):
            roles[start] = "body"
        start = end


def _cell_script_roles(
    lines: list[_LineItem],
    page_size: tuple[float, float],
    tight_bboxes: dict[int, BBox],
    origins: dict[int, tuple[float, float]],
    fraction_members: set[int],
    prepared: dict[int, tuple],
) -> dict[int, ScriptRole]:
    """各类单元格共用行内语义精炼和来源冲突判定，复用已分类的快照行。"""
    roles_by_source: dict[int, ScriptRole] = {}
    for line in lines:
        classified = None
        if id(line) in prepared:
            ordered, raw_roles = prepared[id(line)]
            if not any(raw_roles):
                continue
            classified = (ordered, [None] * len(ordered), [raw_roles])
        chars, roles, _body_counts, _formula_flags = _script_line_char_roles(
            line, page_size, tight_bboxes, origins, fraction_members, prepared=classified
        )
        _drop_shifted_word_prefixes(chars, roles)
        for char, role in zip(chars, roles, strict=True):
            char_idx = char.get("char_idx")
            if not isinstance(char_idx, int) or role == "body":
                continue
            previous = roles_by_source.get(char_idx)
            roles_by_source[char_idx] = role if previous in {None, role} else "body"
    return {source_index: role for source_index, role in roles_by_source.items() if role != "body"}


def _prepare_cell_script_roles(
    lines: list[_LineItem],
    owned_inputs: tuple[Any, dict[int, int]],
) -> dict[int, tuple]:
    """按真实字符次序批量读取快照角色，旋转或修复过的行使用当前字符几何。"""
    evidence, identities = owned_inputs
    prepared = {}
    pending = []
    indices = []
    offsets = [0]

    def flush() -> None:
        """一次分类当前批次，保留原行引用和字符次序供统一的语义阶段使用。"""
        global _owned_cell_batches, _owned_cell_lines, _owned_cell_rechecks
        if not pending:
            return
        classified = evidence.classify_indices(indices, offsets)
        for (line, chars), roles in zip(pending, classified, strict=True):
            if roles is None or len(roles) != len(chars):
                raise ValueError("invalid native table script roles")
            prepared[id(line)] = (chars, roles)
            _owned_cell_rechecks += int(any(roles))
        _owned_cell_batches += 1
        _owned_cell_lines += len(pending)
        pending.clear()
        indices.clear()
        offsets[:] = [0]

    for line in lines:
        if (
            line.angle
            or line.inline_math_regions
            or line.compact_formula_cluster
            or line.restored_inline_cluster
            or line.interior_scripts
        ):
            continue
        chars = _ordered_line_chars(line)
        positions = [identities.get(id(char)) for char in chars]
        if not positions or None in positions:
            continue
        if len(indices) + len(positions) > _OWNED_CELL_BATCH_CHAR_LIMIT:
            flush()
        pending.append((line, chars))
        indices.extend(positions)
        offsets.append(len(indices))
    flush()
    return prepared


def _period_visible_spaces(glyphs, chars_by_source, origins) -> dict[int, bool]:
    """用同一基线的源推进量判定确定可见的空格，保留真实数字分组留白。"""
    decisions = {}
    for left, right in zip(glyphs, glyphs[1:]):
        a, b = left.source_index, right.source_index
        if right.visual_row != left.visual_row or b != a + 2:
            continue
        previous = chars_by_source.get(a, {})
        following = chars_by_source.get(b, {})
        space = chars_by_source.get(a + 1, {})
        if space.get("char") != " " or not previous or not following or previous.get("font") != following.get("font"):
            continue
        first = _coerce_bbox(previous.get("loose_bbox") or previous.get("bbox"))
        second = _coerce_bbox(following.get("loose_bbox") or following.get("bbox"))
        first_origin = origins.get(a) or previous.get("origin")
        second_origin = origins.get(b) or following.get("origin")
        if first is None or second is None or first_origin is None or second_origin is None:
            continue
        em = min(first[3] - first[1], second[3] - second[1])
        if em <= 0 or abs(first_origin[1] - second_origin[1]) > 0.1 * em:
            continue
        gap = second[0] - first[2]
        if 0.14 * em <= gap:
            decisions[b] = True
        elif space.get("is_generated") is False:
            blank = _coerce_bbox(space.get("loose_bbox") or space.get("bbox"))
            if (
                blank is not None
                and blank[2] - blank[0] >= 0.12 * em
                and abs(blank[0] - first[2]) <= 0.1 * em
                and -0.15 * em <= gap <= 0.055 * em
                and second[0] < blank[0] + 0.25 * (blank[2] - blank[0])
            ):
                # 有字体宽度的空白被源文字矩阵完全抵销时，字形连续如普通词或金额。
                decisions[b] = False
    return decisions


def _table_word_boundaries(glyphs, chars_by_source, tight_bboxes, origins) -> set[tuple[int, int]]:
    """按源序一次确认表内相邻词界，单元格渲染只消费实际相邻的来源对。"""
    indices = sorted({glyph.source_index for glyph in glyphs if glyph.source_index in chars_by_source})
    chars = [chars_by_source[index] for index in indices]
    inserted = get_native().text_spacing(chars, tight_bboxes, origins)[0]
    return {(indices[i - 1], indices[i]) for i in inserted}


def _render_styled_cell(
    cell: NativeTableCell,
    glyphs: list[NativeTableGlyph],
    median_height: float,
    roles: dict[int, ScriptRole],
    *,
    chars_by_source: dict[int, Char] | None = None,
    tight_bboxes: dict[int, BBox] | None = None,
    origins: dict[int, tuple[float, float]] | None = None,
    preserve_font_styles: bool = False,
    _word_boundaries: set[tuple[int, int]] | None = None,
    preserve_printed_spacing: bool = False,
) -> str:
    """按原字符来源安全插入上下标及可选的粗斜体，文字不匹配时保持转义回退。"""

    parts = build_cell_text_parts(glyphs, median_height, cell_bbox=cell.bbox)
    if "".join(text for text, _source_index in parts) != cell.content:
        return html.escape(cell.content, quote=False)
    source_spacing = (
        _period_visible_spaces(glyphs, chars_by_source, origins or {})
        if preserve_printed_spacing and chars_by_source is not None
        else {}
    )

    rendered: list[str] = []
    active_role: ScriptRole = "body"
    active_styles = (False, False)
    active_parts: list[str] = []
    styles_by_source = {}
    if preserve_font_styles and chars_by_source:
        styles_by_source = {
            g.source_index: _char_inline_font_styles(chars_by_source[g.source_index])
            for g in glyphs
            if g.source_index in chars_by_source
        }
    break_predecessors = (
        _style_break_predecessors(glyphs, median_height, chars_by_source)
        if styles_by_source and any(source is None and text.isspace() for text, source in parts)
        else {}
    )

    def flush() -> None:
        """提交同角色同字体样式片段，仅生成固定标签并转义原文。"""

        nonlocal active_parts
        if not active_parts:
            return
        content = html.escape("".join(active_parts), quote=False)
        if active_styles[1]:
            content = f"<i>{content}</i>"
        if active_styles[0]:
            content = f"<b>{content}</b>"
        if active_role == "sup":
            rendered.append(f"<sup>{content}</sup>")
        elif active_role == "sub":
            rendered.append(f"<sub>{content}</sub>")
        else:
            rendered.append(content)
        active_parts = []

    if _word_boundaries is None:
        _word_boundaries = _table_word_boundaries(glyphs, chars_by_source or {}, tight_bboxes, origins)
    previous_source = None
    for index, (text, source_index) in enumerate(parts):
        if not text:
            continue
        if source_index is None and (preserve_font_styles or source_spacing) and text.isspace():
            next_source = next(
                (parts[j][1] for j in range(index + 1, len(parts)) if parts[j][0] and parts[j][1] is not None), None
            )
            is_break = previous_source in break_predecessors.get(next_source, ())
            if not is_break and index + 1 < len(parts) and parts[index + 1][1] in source_spacing:
                continue
            if preserve_font_styles:
                next_run = roles.get(next_source, "body"), styles_by_source.get(next_source, (False, False))
                if not is_break and next_source is not None and next_run == (active_role, active_styles):
                    active_parts.append(text)
                else:
                    flush()
                    active_role, active_styles = "body", (False, False)
                    rendered.append("<br>" if is_break else text)
                previous_source = None
                continue
        if preserve_printed_spacing:
            original = (chars_by_source or {}).get(source_index, {}).get("char")
            if original in {"−", "–", "—", "’", "‘", "“", "”"}:
                text = original
        role = roles.get(source_index, "body") if source_index is not None else "body"
        styles = active_styles if source_index is None else styles_by_source.get(source_index, (False, False))
        if (previous_source is not None and source_spacing.get(source_index)) or (
            source_index not in source_spacing
            and role == active_role == "body"
            and (previous_source, source_index) in _word_boundaries
        ):
            if preserve_font_styles and (active_role, active_styles) != (role, styles):
                flush()
                rendered.append(" ")
            else:
                active_parts.append(" ")
        if role != active_role or styles != active_styles:
            flush()
            active_role = role
            active_styles = styles
        active_parts.append(text)
        previous_source = source_index
    flush()
    return "".join(rendered)


def render_native_table_html_with_scripts(
    result: NativeTableResult,
    table_input: NativeTableInput,
    tight_bboxes: dict[int, BBox],
    origins: dict[int, tuple[float, float]],
    *,
    _owned_script_inputs: tuple[Any, dict[int, int]] | None = None,
    preserve_font_styles: bool = False,
    preserve_printed_spacing: bool = False,
) -> str:
    """为高置信原生表格恢复上下标，证据不足时返回原始 HTML。"""

    if not tight_bboxes or not origins:
        return result.html
    if not isinstance(getattr(result, "text", None), NativeTableText):
        return result.html
    chars_by_source = _table_char_map(table_input.chars)
    fraction_rules = _non_grid_fraction_rules(table_input, result)
    prepared_fraction_rules = _prepare_fraction_rules(fraction_rules, table_input.page_size, table_input.angle)
    # 一张表只建立一次来源索引；保持原字典推导式的后项覆盖语义。
    glyph_by_source = {glyph.source_index: glyph for glyph in result.text.glyphs}
    cell_glyphs = {(cell.row, cell.col): _cell_glyphs(result, cell, glyph_by_source) for cell in result.cells}
    cell_lines = {}
    fractions = {}
    for key, glyphs in cell_glyphs.items():
        lines = _cell_visual_lines(glyphs, chars_by_source, table_input.page_size, table_input.angle)
        if not lines:
            continue
        # 每个单元格仅做一次二维合并，快照和当前字符按相同的分段与来源顺序判定。
        cell_lines[key] = _merge_overlapping_inline_text_clusters(lines, table_input.page_size, [])
        cell_chars = [chars_by_source[g.source_index] for g in glyphs if g.source_index in chars_by_source]
        fractions[key] = _fraction_member_indices(
            table_input.page_size, cell_chars, tight_bboxes, fraction_rules, table_input.angle, prepared_fraction_rules
        )
    prepared = {}
    if _owned_script_inputs is not None and table_input.angle == 0:
        eligible = [line for key, lines in cell_lines.items() if not fractions[key] for line in lines]
        prepared = _prepare_cell_script_roles(eligible, _owned_script_inputs)
    cell_roles = {}
    for key, lines in cell_lines.items():
        roles = _cell_script_roles(lines, table_input.page_size, tight_bboxes, origins, fractions[key], prepared)
        if roles:
            cell_roles[key] = roles

    word_boundaries = _table_word_boundaries(result.text.glyphs, chars_by_source, tight_bboxes, origins)
    has_missing_space = False
    for cell in result.cells:
        key = (cell.row, cell.col)
        glyphs = cell_glyphs[key]
        roles = cell_roles.get(key, {})
        if not has_missing_space:
            has_missing_space = any(
                left.visual_row == right.visual_row
                and roles.get(left.source_index, "body") == roles.get(right.source_index, "body") == "body"
                and (left.source_index, right.source_index) in word_boundaries
                for left, right in zip(glyphs, glyphs[1:])
            )
    semantic_style_cells = set()
    if not preserve_font_styles:
        semantic_style_cells = {
            key
            for key, glyphs in cell_glyphs.items()
            if glyphs and _cell_has_internal_style_contrast(glyphs, result.text.median_glyph_height, chars_by_source)
        }
    if not (cell_roles or has_missing_space or preserve_font_styles or preserve_printed_spacing or semantic_style_cells):
        return result.html
    return serialize_native_table_html(
        result.rows,
        result.cells,
        render_cell=lambda cell: _render_styled_cell(
            cell,
            cell_glyphs[(cell.row, cell.col)],
            result.text.median_glyph_height,
            cell_roles.get((cell.row, cell.col), {}),
            chars_by_source=chars_by_source,
            tight_bboxes=tight_bboxes,
            origins=origins,
            preserve_font_styles=preserve_font_styles or (cell.row, cell.col) in semantic_style_cells,
            _word_boundaries=word_boundaries,
            preserve_printed_spacing=preserve_printed_spacing,
        ),
    )


__all__ = ["render_native_table_html_with_scripts"]
