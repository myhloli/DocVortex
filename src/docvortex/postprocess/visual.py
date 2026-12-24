"""视觉主体、标题和脚注的 raw block 关联与分组。"""

from __future__ import annotations

import re
from copy import deepcopy
from typing import Any

from ..content.spans import inline_span_plain_text
from ..content.table.rules import is_table_continuation_text
from ..foundation._geometry import bbox_center_distance, bbox_distance
from ..schema import (
    RAW_CAPTION,
    RAW_FOOTNOTE,
    VISUAL_MAIN_TYPES,
    VISUAL_RELATION_IGNORED_TYPES,
    VISUAL_TYPE_MAPPING,
    BBox,
    BlockType,
)

INLINE_CAPTION_FRAGMENT_TYPES = {BlockType.TEXT, RAW_FOOTNOTE}
STACKED_TABLE_CAPTION_CLUSTER_TYPES = {
    RAW_CAPTION,
    BlockType.TEXT,
    RAW_FOOTNOTE,
}
VISUAL_CHILD_TYPE_MAPPING: dict[str, tuple[str | None, str]] = {
    RAW_CAPTION: (None, "caption"),
    RAW_FOOTNOTE: (None, "footnote"),
    BlockType.IMAGE_CAPTION: (BlockType.IMAGE, "caption"),
    BlockType.IMAGE_FOOTNOTE: (BlockType.IMAGE, "footnote"),
    BlockType.TABLE_CAPTION: (BlockType.TABLE, "caption"),
    BlockType.TABLE_FOOTNOTE: (BlockType.TABLE, "footnote"),
    BlockType.CHART_CAPTION: (BlockType.CHART, "caption"),
    BlockType.CHART_FOOTNOTE: (BlockType.CHART, "footnote"),
    BlockType.CODE_CAPTION: (BlockType.CODE, "caption"),
    BlockType.CODE_FOOTNOTE: (BlockType.CODE, "footnote"),
}

BlockDict = dict[str, Any]

_ENGLISH_TABLE_CAPTION_PREFIX = re.compile(
    r"^(?i:table|tab\.?)(?:\s*(?P<colon>[:：])|\s+(?:\d+[A-Z]?(?:[.\-]\d+[A-Z]?)*|"
    r"[IVXLCDM]+(?:[.\-]\d+[A-Z]?)*|"
    r"[A-Z](?:[.\-]?\d+[A-Z]?(?:[.\-]\d+[A-Z]?)*)?)(?=$|[\s:：.\-—]))"
)


def _get_block_field(block: BlockDict, field_name: str, default: Any = None) -> Any:
    """读取 raw dict block 字段。"""
    return block.get(field_name, default)


def _set_block_field(block: BlockDict, field_name: str, value: Any) -> None:
    """回写 raw dict block 字段。"""
    block[field_name] = value


def _block_index(block: BlockDict) -> int:
    """读取 block 顺序索引，缺失时沿用原有的零值排序语义。"""
    return int(_get_block_field(block, "index", 0) or 0)


def _block_type(block: BlockDict) -> str:
    """读取 block 类型。"""
    return str(_get_block_field(block, "type", "") or "")


def _bbox_for_calculation(bbox: BBox) -> BBox:
    """返回仅用于计算的 bbox 副本，归一化坐标临时放大一千倍。"""
    x0, y0, x1, y1 = bbox
    if all(value <= 1 for value in (x0, y0, x1, y1)):
        return x0 * 1000, y0 * 1000, x1 * 1000, y1 * 1000
    return x0, y0, x1, y1


def _block_bbox(block: BlockDict) -> BBox:
    """读取参与视觉关系判断的 block bbox。"""
    return _bbox_for_calculation(block["bbox"])


def _native_parent_bbox(block: BlockDict) -> BBox | None:
    """校验原生标注父框并转换到与视觉主体相同的计算坐标系。"""
    bbox = block.get("_native_annotation_parent_bbox")
    if isinstance(bbox, (list, tuple)) and len(bbox) == 4 and all(isinstance(v, (int, float)) for v in bbox):
        return _bbox_for_calculation(bbox)
    return None


def _matches_parent_bbox(parent: BlockDict, target: BBox) -> bool:
    """按原生标注的坐标容差判断候选主体是否匹配。"""
    return all(abs(a - b) <= 1e-6 for a, b in zip(_block_bbox(parent), target))


def _is_footnote_of_other_visual(block: BlockDict, parent: BlockDict) -> bool:
    """防止题注兜底覆盖原生分析器已绑定到其他主体的脚注。"""
    target = _native_parent_bbox(block) if _block_type(block) == RAW_FOOTNOTE else None
    return target is not None and not _matches_parent_bbox(parent, target)


def _block_line_items(block: BlockDict) -> list[Any]:
    """读取 raw block 的临时行级元数据。"""
    return list(block.get("lines") or [])


def _is_table_caption_prefix(text: str) -> bool:
    """识别带编号或分隔符的中英文表题，排除“表明”等正文开头。"""
    text = text.strip()
    return (
        re.match(r"^表(?:\s*[\d一二三四五六七八九十百千IVXLCDM]+|\s+\S|[:：])", text) is not None
        or _ENGLISH_TABLE_CAPTION_PREFIX.match(text) is not None
    )


def _is_likely_footnote_text(text: str) -> bool:
    """识别注释、来源和常见脚注编号，避免将其当作表题。"""
    return (
        re.match(
            r"^(?:(?:注|备注|附注|说明|资料来源|数据来源|信息来源|来源|notes?|(?:data\s+)?sources?)"
            r"\s*[\d一二三四五六七八九十①-⑩]?\s*[:：.、)]"
            r"|[*†‡※]|\(\d+\)|（\d+）|[①-⑩]|\d+[.、)])",
            text.strip(),
            re.IGNORECASE,
        )
        is not None
    )


def _is_table_unit_line(text: str) -> bool:
    """仅将简短独立的单位说明作为表题附行。"""
    text = text.strip()
    return (
        0 < len(text) <= 40
        and "\n" not in text
        and not text.endswith("。")
        and not _is_likely_footnote_text(text)
        and re.search(r"(?:(?:金额|货币|数量)?单位|units?)\s*[:：]", text, re.IGNORECASE) is not None
    )


def fallback_inline_caption_fragments(
    blocks: list[BlockDict],
    visual_main_types: dict[str, str] | set[str],
) -> None:
    """将紧贴视觉主体上方的同行 text/footnote 片段兜底为通用 caption。"""
    if len(blocks) < 2:
        return

    main_types = set(visual_main_types)
    ordered_blocks = sorted(blocks, key=_block_index)
    for pos, block in enumerate(ordered_blocks):
        if _block_type(block) not in INLINE_CAPTION_FRAGMENT_TYPES:
            continue

        previous_block = find_previous_effective_block(ordered_blocks, pos)
        next_block = find_next_effective_block(ordered_blocks, pos)
        if not (
            previous_block
            and next_block
            and _block_type(previous_block) == RAW_CAPTION
            and _block_type(next_block) in main_types
        ):
            continue

        if _is_footnote_of_other_visual(block, next_block) or not is_inline_caption_fragment(previous_block, block, next_block):
            continue

        _set_block_field(block, "type", RAW_CAPTION)

    fallback_stacked_table_caption_fragments(blocks, visual_main_types)
    fallback_table_top_misclassified_footnotes(blocks, visual_main_types)


def _is_no_bbox_table_title_text(text: str) -> bool:
    """从无坐标的普通文本中排除表格引用、引导句和多句正文。"""
    text = text.strip()
    if not _is_table_caption_prefix(text) or "\n" in text or text.endswith((":", "：")) or "。" in text:
        return False
    prefix = _ENGLISH_TABLE_CAPTION_PREFIX.match(text)
    if not prefix:
        return True

    rest = text[prefix.end() :].lstrip()
    if rest.startswith((":", "：", ".", "-", "—")):
        rest = rest[1:].lstrip()
    elif not prefix.group("colon") and re.match(r"[a-z]", rest):
        return False
    return re.search(r"[.!?]\s+[A-Z]", rest) is None


def _is_no_bbox_table_title(block: BlockDict) -> bool:
    """识别原生表题和可提升为表题的普通文本。"""
    return _block_type(block) in {RAW_CAPTION, BlockType.TABLE_CAPTION} or (
        _block_type(block) == BlockType.TEXT and _is_no_bbox_table_title_text(_block_text_content(block))
    )


def _table_title_start_above(blocks: list[BlockDict], table_pos: int, visual_main_types: dict[str, str]) -> int | None:
    """查找紧贴表格上方的标题起点，允许标题与表格之间有一行单位。"""
    if table_pos == 0:
        return None
    above = blocks[table_pos - 1]
    if _is_no_bbox_table_title(above):
        title_pos = table_pos - 1
    elif (
        table_pos >= 2
        and _block_type(above) == BlockType.TEXT
        and _is_table_unit_line(_block_text_content(above))
        and _is_no_bbox_table_title(blocks[table_pos - 2])
    ):
        title_pos = table_pos - 2
    else:
        return None
    if (
        _block_type(blocks[title_pos]) == RAW_CAPTION
        and title_pos > 0
        and visual_main_types.get(_block_type(blocks[title_pos - 1])) not in (None, BlockType.TABLE)
    ):
        return None
    return title_pos


def _has_table_title_below(blocks: list[BlockDict], table_pos: int) -> bool:
    """只检查紧邻表格下方的一行，不跨过正文或其他主体。"""
    return table_pos + 1 < len(blocks) and _is_no_bbox_table_title(blocks[table_pos + 1])


def _fallback_no_bbox_table_captions(
    blocks: list[BlockDict], table_positions: list[int], visual_main_types: dict[str, str]
) -> None:
    """按连续表格两端的标题和表前单位行确定整组表题方向。"""
    starts = [_table_title_start_above(blocks, pos, visual_main_types) for pos in table_positions]
    first = 0
    for last, table_pos in enumerate(table_positions):
        # 只有表间全部内容恰好组成下一张表的标题时，才延续当前组。
        if last + 1 < len(table_positions) and starts[last + 1] == table_pos + 1:
            continue

        has_unit = any(starts[i] == table_positions[i] - 2 for i in range(first, last + 1))
        caption_below = starts[first] is None and not has_unit and _has_table_title_below(blocks, table_pos)
        for i in range(first, last + 1):
            pos = table_positions[i]
            if caption_below:
                # 表间标题此时归前表，不再充当后一张表的上方标题。
                fragments = blocks[pos + 1 : pos + 2]
            elif starts[i] is not None:
                fragments = blocks[starts[i] : pos]
            else:
                continue
            for block in fragments:
                if _block_type(block) == BlockType.TEXT:
                    block["type"] = RAW_CAPTION
        first = last + 1


def fallback_no_bbox_caption_fragments(
    blocks: list[BlockDict],
    visual_main_types: dict[str, str],
) -> None:
    """按连续表格的标题方向或图片、图表的后置前缀补全无坐标题注。"""
    caption_prefixes = {
        BlockType.IMAGE: ("图", "fig"),
        BlockType.CHART: ("图", "fig", "chart"),
    }
    ordered_blocks = sorted(blocks, key=_block_index)
    table_positions = [
        pos for pos, block in enumerate(ordered_blocks) if visual_main_types.get(_block_type(block)) == BlockType.TABLE
    ]
    _fallback_no_bbox_table_captions(ordered_blocks, table_positions, visual_main_types)
    for pos, block in enumerate(ordered_blocks[:-1]):
        visual_type = visual_main_types.get(_block_type(block))
        prefixes = caption_prefixes.get(visual_type)
        if not prefixes:
            continue

        next_block = ordered_blocks[pos + 1]
        if _block_type(next_block) != BlockType.TEXT:
            continue

        content = _block_text_content(next_block).strip().lower()
        if any(content.startswith(prefix) for prefix in prefixes):
            _set_block_field(next_block, "type", RAW_CAPTION)


def fallback_leading_table_continuation_captions(
    blocks: list[BlockDict],
    visual_main_types: dict[Any, Any] | set[Any],
) -> None:
    """将页首紧贴表格的续表文本兜底为通用 caption。

    该规则只处理页面有效块开头的 text，避免正文中出现“续表”时被误挂。
    后续 regroup_visual_blocks() 会根据表格主体类型将通用 caption 落成
    table_caption 子块。
    """
    table_main_types = get_table_main_types(visual_main_types)
    if not table_main_types:
        return

    effective_blocks = [
        block for block in sorted(blocks, key=_block_index) if _block_type(block) not in VISUAL_RELATION_IGNORED_TYPES
    ]
    if len(effective_blocks) < 2:
        return

    leading_blocks = []
    cursor = 0
    while cursor < len(effective_blocks):
        block = effective_blocks[cursor]
        if not _is_leading_continuation_text_block(block):
            break
        leading_blocks.append(block)
        cursor += 1

    if not leading_blocks or cursor >= len(effective_blocks):
        return

    table_block = effective_blocks[cursor]
    if _block_type(table_block) not in table_main_types:
        return

    if not _is_leading_continuation_cluster_near_table(leading_blocks, table_block):
        return

    for block in leading_blocks:
        _set_block_field(block, "type", RAW_CAPTION)


def _is_leading_continuation_text_block(block: BlockDict) -> bool:
    """判断页首候选块是否是单行续表文本。"""
    return (
        _block_type(block) in INLINE_CAPTION_FRAGMENT_TYPES
        and is_single_line_caption_fragment(block)
        and is_table_continuation_text(_block_text_content(block))
    )


def _block_text_content(block: BlockDict) -> str:
    """提取视觉块中的可见文本，用于判断表题、单位和续表标记。"""
    content = _get_block_field(block, "content", "")
    if isinstance(content, list):
        return inline_span_plain_text(item for item in content if isinstance(item, dict))
    return content if isinstance(content, str) else ""


def is_transparent_visual_relation_block(block: BlockDict) -> bool:
    """判断视觉关系中可忽略的结构性空块。"""
    if _block_type(block) != BlockType.LIST:
        return False

    content = block.get("content")
    nested_blocks = content if isinstance(content, list) else []
    if nested_blocks:
        return False

    return not _block_text_content(block).strip()


def _is_leading_continuation_cluster_near_table(
    leading_blocks: list[BlockDict],
    table_block: BlockDict,
) -> bool:
    """判断页首续表文本簇是否与后续 table 在几何上相邻。"""
    next_top = _block_bbox(table_block)[1]
    max_child_height = 1

    for block in reversed(leading_blocks):
        if not is_horizontally_near_table(block, table_block):
            return False

        block_bbox = _block_bbox(block)
        block_height = max(block_bbox[3] - block_bbox[1], 1)
        vertical_gap = next_top - block_bbox[3]
        max_gap = stacked_caption_max_gap(max(max_child_height, block_height))
        max_overlap = _stacked_caption_max_overlap(block_height)
        if vertical_gap > max_gap or vertical_gap < -max_overlap:
            return False

        next_top = block_bbox[1]
        max_child_height = max(max_child_height, block_height)

    return True


def fallback_stacked_table_caption_fragments(
    blocks: list[BlockDict],
    visual_main_types: dict[str, str] | set[str],
) -> None:
    """将 table 上方紧贴标题簇里的 text/footnote 片段兜底为 caption。"""
    table_main_types = get_table_main_types(visual_main_types)
    if not table_main_types:
        return

    for table_block in blocks:
        if _block_type(table_block) not in table_main_types:
            continue

        caption_cluster = find_stacked_table_caption_cluster(table_block, blocks)
        if not caption_cluster:
            continue

        last_caption_pos = find_last_caption_position(caption_cluster)
        if last_caption_pos is None:
            continue

        for block in caption_cluster[last_caption_pos + 1 :]:
            if (
                _block_type(block) in INLINE_CAPTION_FRAGMENT_TYPES
                and is_single_line_caption_fragment(block)
                and not _is_footnote_of_other_visual(block, table_block)
            ):
                _set_block_field(block, "type", RAW_CAPTION)


def fallback_table_top_misclassified_footnotes(
    blocks: list[BlockDict],
    visual_main_types: dict[str, str] | set[str],
) -> None:
    """在表顶缺少已知标题时，按文本或排版线索恢复误标为脚注的表题。"""
    if not any(_block_type(block) == RAW_FOOTNOTE for block in blocks):
        return

    table_main_types = get_table_main_types(visual_main_types)
    for table in blocks:
        if _block_type(table) not in table_main_types:
            continue
        cluster = find_stacked_table_caption_cluster(table, blocks)
        if not cluster or find_last_caption_position(cluster) is not None:
            continue
        bottom = cluster[-1]
        if (
            _block_type(bottom) != RAW_FOOTNOTE
            or not is_single_line_caption_fragment(bottom)
            or _is_footnote_of_other_visual(bottom, table)
        ):
            continue

        text = _block_text_content(bottom)
        is_unit = _is_table_unit_line(text)
        if is_unit or _is_table_caption_prefix(text):
            bottom["type"] = RAW_CAPTION
            if is_unit and len(cluster) >= 2:
                above = cluster[-2]
                if (
                    _block_type(above) == RAW_FOOTNOTE
                    and is_single_line_caption_fragment(above)
                    and not _is_footnote_of_other_visual(above, table)
                    and _is_table_caption_prefix(_block_text_content(above))
                ):
                    above["type"] = RAW_CAPTION
            continue

        if _is_likely_footnote_text(text) or text.strip().endswith(("。", ".")):
            continue
        if _is_separated_table_top_footnote(bottom, table, blocks):
            bottom["type"] = RAW_CAPTION


def _is_separated_table_top_footnote(bottom: BlockDict, table: BlockDict, blocks: list[BlockDict]) -> bool:
    """检查表顶候选行是否通过留白或对齐方式与上方内容分开。"""
    left, top, right, bottom_y = _block_bbox(bottom)
    table_left, table_top, table_right, _ = _block_bbox(table)
    height = max(bottom_y - top, 1.0)
    gap_to_table = max(table_top - bottom_y, 0.0)
    if gap_to_table > max(8.0, height * 0.8):
        return False

    upper = None
    max_overlap = _stacked_caption_max_overlap(height)
    for block in blocks:
        if block is table or block is bottom or _block_type(block) in VISUAL_RELATION_IGNORED_TYPES:
            continue
        bbox = _block_bbox(block)
        if (bbox[1] + bbox[3]) / 2 >= top or bbox[3] > top + max_overlap:
            continue
        if is_horizontally_near_table(block, table) and (upper is None or bbox[3] > _block_bbox(upper)[3]):
            upper = block
    if upper is None:
        return False

    upper_bbox = _block_bbox(upper)
    gap_above = max(top - upper_bbox[3], 0.0)
    if gap_above > max(gap_to_table * 2.0, height * 0.6):
        return True

    width = max(table_right - table_left, 1.0)
    center = (table_left + table_right) / 2
    centered = abs((left + right) / 2 - center) <= width * 0.12
    right_aligned = abs(right - table_right) <= width * 0.08 and left > center
    return (
        _block_type(upper) == RAW_FOOTNOTE
        and gap_to_table <= max(6.0, height * 0.5)
        and left - upper_bbox[0] >= width * 0.15
        and (centered or right_aligned)
    )


def get_table_main_types(visual_main_types: dict[str, str] | set[str]) -> set[str]:
    """根据调用方传入的视觉主体类型，找出 table 对应的主体类型。"""
    if isinstance(visual_main_types, dict):
        return {block_type for block_type, visual_type in visual_main_types.items() if visual_type == BlockType.TABLE}

    main_types = set(visual_main_types)
    return main_types & {BlockType.TABLE, BlockType.TABLE_BODY}


def find_stacked_table_caption_cluster(
    table_block: BlockDict,
    blocks: list[BlockDict],
) -> list[BlockDict]:
    """按几何位置收集紧贴 table 上方的 caption/text/footnote 标题簇。"""
    table_bbox = _block_bbox(table_block)
    table_top = table_bbox[1]
    # 同栏的前一张表或节标题会结束上一组表题，不能跨过它们把正文接到下一张表。
    barriers = {BlockType.TABLE, BlockType.TABLE_BODY, BlockType.DOC_TITLE, BlockType.PARAGRAPH_TITLE}
    allowed = STACKED_TABLE_CAPTION_CLUSTER_TYPES | barriers
    above_candidates = []
    for block in blocks:
        kind = _block_type(block)
        if block is table_block or kind not in allowed:
            continue
        _, top, _, bottom = _block_bbox(block)
        if kind in barriers:
            if top >= table_top or bottom > table_top + 2.0:
                continue
        elif (top + bottom) / 2 >= table_top or bottom > table_top + _stacked_caption_max_overlap(bottom - top):
            continue
        if is_horizontally_near_table(block, table_block):
            above_candidates.append(block)
    if not above_candidates:
        return []

    caption_cluster = []
    next_top = table_top
    max_child_height = 1
    for block in sorted(
        above_candidates,
        key=lambda x: (_block_bbox(x)[1], _block_index(x)),
        reverse=True,
    ):
        if _block_type(block) in barriers:
            break
        block_bbox = _block_bbox(block)
        block_height = max(block_bbox[3] - block_bbox[1], 1)
        max_allowed_gap = stacked_caption_max_gap(max(max_child_height, block_height))
        vertical_gap = next_top - block_bbox[3]
        center_y = (block_bbox[1] + block_bbox[3]) / 2
        if center_y >= next_top or not -_stacked_caption_max_overlap(block_height) <= vertical_gap <= max_allowed_gap:
            break

        caption_cluster.append(block)
        next_top = block_bbox[1]
        max_child_height = max(max_child_height, block_height)

    return list(reversed(caption_cluster))


def find_last_caption_position(caption_cluster: list[BlockDict]) -> int | None:
    """定位标题簇里的最后一个 caption，避免吸收上一张表的尾注。"""
    for pos in range(len(caption_cluster) - 1, -1, -1):
        if _block_type(caption_cluster[pos]) == RAW_CAPTION:
            return pos
    return None


def is_horizontally_near_table(block: BlockDict, table_block: BlockDict) -> bool:
    """判断标题簇候选块是否横向落在 table 范围附近。"""
    table_bbox = _block_bbox(table_block)
    block_bbox = _block_bbox(block)
    table_width = max(table_bbox[2] - table_bbox[0], 1)
    tolerance = max(12, table_width * 0.03)
    return not (block_bbox[2] < table_bbox[0] - tolerance or block_bbox[0] > table_bbox[2] + tolerance)


def is_single_line_caption_fragment(block: BlockDict) -> bool:
    """判断待兜底片段是否是单行块，避免吞掉多行正文。"""
    return len(_block_line_items(block) or [None]) <= 1


def stacked_caption_max_gap(block_height: float) -> float:
    """计算堆叠标题簇允许的最大纵向间距。"""
    return max(12, block_height * 1.5)


def _stacked_caption_max_overlap(block_height: float) -> float:
    """容许表题行与下一行或表顶轻微相交。"""
    return max(2.0, block_height * 0.3)


def find_previous_effective_block(ordered_blocks: list[BlockDict], pos: int) -> BlockDict | None:
    """向前查找参与视觉关系判断的有效块，跳过页眉页脚等外围块。"""
    for index in range(pos - 1, -1, -1):
        block = ordered_blocks[index]
        if _block_type(block) not in VISUAL_RELATION_IGNORED_TYPES:
            return block
    return None


def find_next_effective_block(ordered_blocks: list[BlockDict], pos: int) -> BlockDict | None:
    """向后查找参与视觉关系判断的有效块，跳过页眉页脚等外围块。"""
    for index in range(pos + 1, len(ordered_blocks)):
        block = ordered_blocks[index]
        if _block_type(block) not in VISUAL_RELATION_IGNORED_TYPES:
            return block
    return None


def is_inline_caption_fragment(
    previous_caption: BlockDict,
    text_block: BlockDict,
    next_visual: BlockDict,
) -> bool:
    """判断当前块是否是前一 caption 的同行补充片段。"""
    caption_bbox = _block_bbox(previous_caption)
    text_bbox = _block_bbox(text_block)
    visual_bbox = _block_bbox(next_visual)

    caption_height = max(caption_bbox[3] - caption_bbox[1], 1)
    text_height = max(text_bbox[3] - text_bbox[1], 1)
    if not _same_caption_line(caption_bbox, text_bbox, caption_height, text_height):
        return False

    vertical_gap_to_visual = visual_bbox[1] - max(caption_bbox[3], text_bbox[3])
    max_allowed_gap = max(12, max(caption_height, text_height) * 1.5)
    return 0 <= vertical_gap_to_visual <= max_allowed_gap


def _same_caption_line(first: BBox, second: BBox, first_height: float, second_height: float) -> bool:
    """按纵向重叠比例或中心高度差判断两段题注是否同行。"""
    overlap = min(first[3], second[3]) - max(first[1], second[1])
    center_diff = abs((first[1] + first[3]) / 2 - (second[1] + second[3]) / 2)
    return overlap / min(first_height, second_height) >= 0.6 or center_diff <= max(first_height, second_height) * 0.5


def regroup_visual_blocks(
    blocks: list[BlockDict],
    *,
    use_bbox: bool = True,
) -> tuple[dict[Any, list[BlockDict]], list[BlockDict]]:
    """按 bbox 或纯阅读顺序将通用 caption/footnote 归入视觉主体。"""
    ordered_blocks = sorted(blocks, key=_block_index)
    if use_bbox:
        visual_relation_blocks = [block for block in ordered_blocks if not is_transparent_visual_relation_block(block)]
    else:
        visual_relation_blocks = ordered_blocks
    position_by_index = {_block_index(block): pos for pos, block in enumerate(visual_relation_blocks)}
    main_blocks = [block for block in visual_relation_blocks if _block_type(block) in VISUAL_MAIN_TYPES]
    child_blocks = [block for block in visual_relation_blocks if _block_type(block) in VISUAL_CHILD_TYPE_MAPPING]

    grouped_children: dict[int, dict[str, list[BlockDict]]] = {
        _block_index(block): {"captions": [], "footnotes": []} for block in main_blocks
    }
    unmatched_child_blocks: list[BlockDict] = []

    for child_block in child_blocks:
        child_visual_type, child_kind = VISUAL_CHILD_TYPE_MAPPING[_block_type(child_block)]
        candidate_main_blocks = [
            main_block
            for main_block in main_blocks
            if child_visual_type is None or VISUAL_MAIN_TYPES[_block_type(main_block)] == child_visual_type
        ]
        parent_block = find_best_visual_parent(
            child_block,
            candidate_main_blocks,
            visual_relation_blocks,
            position_by_index,
            use_bbox=use_bbox,
        )
        if parent_block is None:
            unmatched_child_blocks.append(child_block)
            continue

        grouped_children[_block_index(parent_block)][f"{child_kind}s"].append(child_block)

    grouped_blocks: dict[str, list[BlockDict]] = {
        BlockType.IMAGE: [],
        BlockType.TABLE: [],
        BlockType.CHART: [],
        BlockType.CODE: [],
    }

    for main_block in main_blocks:
        main_index = _block_index(main_block)
        visual_type = VISUAL_MAIN_TYPES[_block_type(main_block)]
        mapping = VISUAL_TYPE_MAPPING[visual_type]
        main_sub_type = str(_get_block_field(main_block, "sub_type", "") or "")
        main_guess_lang = str(_get_block_field(main_block, "guess_lang", "") or "")
        body_block = deepcopy(main_block)
        _set_block_field(body_block, "type", mapping["body"])
        body_block.pop("sub_type", None)
        body_block.pop("guess_lang", None)
        table_cell_merge_is_set = visual_type == BlockType.TABLE and "cell_merge" in body_block
        table_cell_merge = body_block.pop("cell_merge", None) if table_cell_merge_is_set else None

        captions: list[BlockDict] = []
        for caption in sorted(
            grouped_children[main_index]["captions"],
            key=_block_index,
        ):
            child_block = deepcopy(caption)
            _set_block_field(child_block, "type", mapping["caption"])
            child_block.pop("lines", None)
            captions.append(child_block)

        footnotes: list[BlockDict] = []
        for footnote in sorted(
            grouped_children[main_index]["footnotes"],
            key=_block_index,
        ):
            child_block = deepcopy(footnote)
            _set_block_field(child_block, "type", mapping["footnote"])
            child_block.pop("lines", None)
            footnotes.append(child_block)

        child_items = sorted(
            [body_block, *captions, *footnotes],
            key=_block_index,
        )
        two_layer_block: BlockDict = {
            "index": main_index,
            "type": visual_type,
            "content": child_items,
        }
        if main_sub_type:
            two_layer_block["sub_type"] = main_sub_type
        if visual_type == BlockType.CODE and main_guess_lang:
            two_layer_block["guess_lang"] = main_guess_lang
        if table_cell_merge_is_set:
            two_layer_block["cell_merge"] = table_cell_merge
        if "bbox" in main_block:
            two_layer_block["bbox"] = deepcopy(main_block["bbox"])

        grouped_blocks[visual_type].append(two_layer_block)

    for blocks_of_type in grouped_blocks.values():
        blocks_of_type.sort(key=_block_index)

    return grouped_blocks, unmatched_child_blocks


def _table_chain_has_caption_at_end(
    blocks: list[BlockDict],
    pos: int,
    step: int,
    main_types: dict[Any, Any],
    type_by_index: dict[int, str] | None,
) -> bool:
    """从表格向一侧跨过仅由题注连接的相邻表，判断最外侧是否有题注。"""
    while True:
        cursor = pos + step
        while 0 <= cursor < len(blocks):
            child_visual_type, kind = VISUAL_CHILD_TYPE_MAPPING.get(block_type(blocks[cursor], type_by_index), (None, None))
            if kind != "caption" or child_visual_type not in (None, BlockType.TABLE):
                break
            cursor += step
        if cursor == pos + step:
            return False
        if not 0 <= cursor < len(blocks):
            return True
        visual_type = main_types.get(block_type(blocks[cursor], type_by_index))
        if visual_type != BlockType.TABLE:
            # 向上遇到其他视觉主体时，紧随其后的通用题注归该主体；显式 table_caption 仍属本表。
            if step < 0 and visual_type is not None:
                first_caption_type = block_type(blocks[cursor - step], type_by_index)
                return VISUAL_CHILD_TYPE_MAPPING.get(first_caption_type, (None, None))[0] == BlockType.TABLE
            return True
        pos = cursor


def _same_table_caption_cluster(upper: BlockDict, lower: BlockDict, tables: list[BlockDict]) -> bool:
    """仅合并同栏的同行或紧邻表题片段，新表题前缀会切断标题簇。"""
    if _is_table_caption_prefix(_block_text_content(lower)):
        return False
    if not any(is_horizontally_near_table(upper, table) and is_horizontally_near_table(lower, table) for table in tables):
        return False
    a, b = _block_bbox(upper), _block_bbox(lower)
    upper_height, lower_height = max(a[3] - a[1], 1.0), max(b[3] - b[1], 1.0)
    if _same_caption_line(a, b, upper_height, lower_height):
        return True
    gap = b[1] - a[3]
    return a[1] + a[3] < b[1] + b[3] and -_stacked_caption_max_overlap(upper_height) <= gap <= stacked_caption_max_gap(
        max(upper_height, lower_height)
    )


def _table_caption_cluster_bbox(
    blocks: list[BlockDict],
    child_pos: int,
    tables: list[BlockDict],
    first_pos: int,
    last_pos: int,
    type_by_index: dict[int, str] | None,
) -> BBox:
    """只在候选表之间扩展连续题注，以整簇外框计算到两表的距离。"""
    left, top, right, bottom = _block_bbox(blocks[child_pos])
    shared_tables = [table for table in tables if is_horizontally_near_table(blocks[child_pos], table)]
    if not shared_tables:
        return left, top, right, bottom
    for step in (-1, 1):
        pos = child_pos
        while first_pos < pos + step < last_pos:
            neighbor = blocks[pos + step]
            if child_kind_from_type(block_type(neighbor, type_by_index)) != "caption":
                break
            next_tables = [table for table in shared_tables if is_horizontally_near_table(neighbor, table)]
            if not next_tables:
                break
            upper, lower = (neighbor, blocks[pos]) if step < 0 else (blocks[pos], neighbor)
            if not _same_table_caption_cluster(upper, lower, next_tables):
                break
            shared_tables = next_tables
            x0, y0, x1, y1 = _block_bbox(neighbor)
            left, top, right, bottom = min(left, x0), min(top, y0), max(right, x1), max(bottom, y1)
            pos += step
    return left, top, right, bottom


def find_best_visual_parent(
    child_block: BlockDict,
    main_blocks: list[BlockDict],
    ordered_blocks: list[BlockDict],
    position_by_index: dict[int, int],
    main_type_to_visual_type: dict[Any, Any] | None = None,
    type_by_index: dict[int, str] | None = None,
    use_bbox: bool = True,
) -> BlockDict | None:
    """为通用 caption/footnote 查找最合适的视觉主体。"""
    if main_type_to_visual_type is None:
        main_type_to_visual_type = VISUAL_MAIN_TYPES
    candidates = []
    for main_block in main_blocks:
        if not is_visual_neighbor(
            child_block,
            main_block,
            ordered_blocks,
            position_by_index,
            type_by_index=type_by_index,
            use_bbox=use_bbox,
        ):
            continue

        candidates.append(main_block)

    if not candidates:
        return None

    # 原生视觉证据已确认父框时，仅在合法邻居中唯一匹配，不能被通用距离规则重新绑定。
    target = _native_parent_bbox(child_block) if use_bbox else None
    if target is not None:
        matches = [main for main in candidates if _matches_parent_bbox(main, target)]
        if len(matches) == 1:
            return matches[0]

    min_effective_index_diff = min(
        effective_visual_index_diff(
            child_block,
            main_block,
            ordered_blocks,
            type_by_index=type_by_index,
        )
        for main_block in candidates
    )
    closest_index_candidates = [
        main_block
        for main_block in candidates
        if effective_visual_index_diff(
            child_block,
            main_block,
            ordered_blocks,
            type_by_index=type_by_index,
        )
        == min_effective_index_diff
    ]

    if len(closest_index_candidates) == 1:
        return closest_index_candidates[0]

    child_kind = child_kind_from_type(block_type(child_block, type_by_index))
    between_tables = child_kind == "caption" and all(
        main_type_to_visual_type.get(block_type(main_block, type_by_index)) == BlockType.TABLE
        for main_block in closest_index_candidates
    )
    if between_tables:
        positions = [position_by_index[_block_index(main)] for main in closest_index_candidates]
        first_pos, last_pos = min(positions), max(positions)

    if not use_bbox:
        if between_tables:
            first_has_above = _table_chain_has_caption_at_end(
                ordered_blocks, first_pos, -1, main_type_to_visual_type, type_by_index
            )
            last_has_below = _table_chain_has_caption_at_end(
                ordered_blocks, last_pos, 1, main_type_to_visual_type, type_by_index
            )
            if first_has_above or not last_has_below:
                return max(closest_index_candidates, key=_block_index)
        child_index = _block_index(child_block)
        previous_candidates = [main_block for main_block in closest_index_candidates if _block_index(main_block) < child_index]
        if previous_candidates:
            return max(previous_candidates, key=_block_index)
        return min(closest_index_candidates, key=_block_index)

    child_bbox = _block_bbox(child_block)
    if between_tables:
        child_bbox = _table_caption_cluster_bbox(
            ordered_blocks,
            position_by_index[_block_index(child_block)],
            closest_index_candidates,
            first_pos,
            last_pos,
            type_by_index,
        )
    edge_distances = [
        (
            main_block,
            bbox_distance(child_bbox, _block_bbox(main_block)),
        )
        for main_block in closest_index_candidates
    ]
    edge_values = [edge_distance for _, edge_distance in edge_distances]
    if max(edge_values) - min(edge_values) > 2:
        return min(
            edge_distances,
            key=lambda item: (item[1], _block_index(item[0])),
        )[0]

    if between_tables:
        # 表格 caption 位于两个表之间且距离接近时，优先归属后一个表。
        return max(closest_index_candidates, key=_block_index)

    if child_kind == "footnote":
        # 视觉脚注位于两个主体之间且距离接近时，优先归属前一个主体。
        return min(closest_index_candidates, key=_block_index)

    return min(
        closest_index_candidates,
        key=lambda main_block: (
            bbox_center_distance(
                child_bbox,
                _block_bbox(main_block),
            ),
            _block_index(main_block),
        ),
    )


def effective_visual_index_diff(
    child_block: BlockDict,
    main_block: BlockDict,
    ordered_blocks: list[BlockDict],
    type_by_index: dict[int, str] | None = None,
) -> int:
    """按有效块序列计算视觉子块与主体距离，吸收的 image 子成员视为零成本。"""
    position_by_index = {_block_index(block): position for position, block in enumerate(ordered_blocks)}
    child_pos = position_by_index[_block_index(child_block)]
    main_pos = position_by_index[_block_index(main_block)]
    start_pos = min(child_pos, main_pos)
    end_pos = max(child_pos, main_pos)
    skipped_child_count = 0
    child_kind = child_kind_from_type(block_type(child_block, type_by_index))

    for block in ordered_blocks[start_pos + 1 : end_pos]:
        if child_kind_from_type(block_type(block, type_by_index)) == child_kind:
            skipped_child_count += 1

    return end_pos - start_pos - skipped_child_count


def is_visual_neighbor(
    child_block: BlockDict,
    main_block: BlockDict,
    ordered_blocks: list[BlockDict],
    position_by_index: dict[int, int],
    type_by_index: dict[int, str] | None = None,
    use_bbox: bool = True,
) -> bool:
    """判断视觉标题或脚注与主体之间是否仅隔着允许跳过的关联块。"""
    child_kind = child_kind_from_type(block_type(child_block, type_by_index))
    child_index = _block_index(child_block)
    main_index = _block_index(main_block)
    if child_kind == "footnote" and child_index < main_index:
        return False

    if child_kind == "caption":
        allowed_between_kinds = {"caption"}
    else:
        allowed_between_kinds = {"caption", "footnote"}

    child_pos = position_by_index[child_index]
    main_pos = position_by_index[main_index]
    start_pos = min(child_pos, main_pos) + 1
    end_pos = max(child_pos, main_pos)

    for pos in range(start_pos, end_pos):
        between_block = ordered_blocks[pos]
        between_kind = child_kind_from_type(block_type(between_block, type_by_index))
        if between_kind in allowed_between_kinds:
            continue
        if use_bbox and is_block_outside_visual_gap(
            between_block,
            child_block,
            main_block,
        ):
            continue
        return False

    return True


def is_block_outside_visual_gap(
    between_block: BlockDict,
    child_block: BlockDict,
    main_block: BlockDict,
) -> bool:
    """判断阅读顺序夹在中间的块是否没有落入视觉父子块的垂直间隔。"""
    visual_gap = vertical_gap_between_blocks(child_block, main_block)
    if visual_gap is None:
        return False

    if is_bbox_overlapping_visual_relation_block(
        _block_bbox(between_block),
        _block_bbox(child_block),
        _block_bbox(main_block),
    ):
        return False

    if not is_bbox_intersecting_vertical_gap(_block_bbox(between_block), visual_gap):
        return True

    return False


def vertical_gap_between_blocks(
    first_block: BlockDict,
    second_block: BlockDict,
) -> tuple[float, float] | None:
    """计算两个块上下分离时的垂直间隔；发生纵向重叠时保持严格阻断。"""
    first_bbox = _block_bbox(first_block)
    second_bbox = _block_bbox(second_block)
    if first_bbox[3] <= second_bbox[1]:
        return first_bbox[3], second_bbox[1]
    if second_bbox[3] <= first_bbox[1]:
        return second_bbox[3], first_bbox[1]
    return None


def is_bbox_intersecting_vertical_gap(bbox: BBox, vertical_gap: tuple[float, float]) -> bool:
    """判断 bbox 是否与视觉父子块之间的垂直间隔相交。"""
    bbox = _bbox_for_calculation(bbox)
    gap_top, gap_bottom = vertical_gap
    return bbox[1] < gap_bottom and bbox[3] > gap_top


def is_bbox_overlapping_visual_relation_block(bbox: BBox, child_bbox: BBox, main_bbox: BBox) -> bool:
    """判断 bbox 是否覆盖到父子块本身；覆盖时不能当作普通 index 噪声跳过。"""
    return are_bboxes_overlapping(bbox, child_bbox) or are_bboxes_overlapping(bbox, main_bbox)


def are_bboxes_overlapping(first_bbox: BBox, second_bbox: BBox) -> bool:
    """判断两个 bbox 是否存在二维相交。"""
    first_bbox = _bbox_for_calculation(first_bbox)
    second_bbox = _bbox_for_calculation(second_bbox)
    return not (
        first_bbox[2] <= second_bbox[0]
        or first_bbox[0] >= second_bbox[2]
        or first_bbox[3] <= second_bbox[1]
        or first_bbox[1] >= second_bbox[3]
    )


def block_type(block: BlockDict, type_by_index: dict[int, str] | None = None) -> str:
    """读取块类型；本地 Hybrid 会传入改写前的原始类型映射。"""
    if type_by_index is not None:
        return type_by_index[_block_index(block)]
    return _block_type(block)


def child_kind_from_type(block_type: str) -> str | None:
    """读取通用或已分类视觉子块的 caption/footnote 角色。"""
    child_mapping = VISUAL_CHILD_TYPE_MAPPING.get(block_type)
    return child_mapping[1] if child_mapping else None
