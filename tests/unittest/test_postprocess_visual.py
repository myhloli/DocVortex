"""视觉块后处理规则的聚焦回归测试。"""

from __future__ import annotations

import pytest

from docvortex.postprocess.visual import (
    VISUAL_MAIN_TYPES,
    _bbox_for_calculation,
    _is_likely_footnote_text,
    _is_table_caption_prefix,
    _is_table_unit_line,
    fallback_inline_caption_fragments,
    fallback_leading_table_continuation_captions,
    fallback_no_bbox_caption_fragments,
    find_best_visual_parent,
    find_stacked_table_caption_cluster,
    is_block_outside_visual_gap,
    regroup_visual_blocks,
)
from docvortex.schema import RAW_CAPTION, RAW_FOOTNOTE, BlockType


def _line_metadata(count: int) -> list[dict[str, list[float]]]:
    """构造仅包含 bbox 的 dict 行级元数据。"""
    return [{"bbox": [0.0, float(index), 1.0, float(index + 1)]} for index in range(count)]


def test_bbox_for_calculation_scales_only_all_unit_range_coordinates() -> None:
    """验证仅四个坐标均不大于一时生成放大后的计算副本。"""
    normalized_bbox = (0.123, 0.221, 0.445, 0.556)

    assert _bbox_for_calculation(normalized_bbox) == (123.0, 221.0, 445.0, 556.0)
    assert normalized_bbox == (0.123, 0.221, 0.445, 0.556)
    assert _bbox_for_calculation((123, 221, 445, 556)) == (123, 221, 445, 556)
    assert _bbox_for_calculation((0.123, 0.221, 0.445, 1.0)) == (123.0, 221.0, 445.0, 1000.0)
    assert _bbox_for_calculation((0.123, 0.221, 0.445, 1.001)) == (0.123, 0.221, 0.445, 1.001)


def test_normalized_dict_bbox_matches_scaled_caption_geometry_without_rewrite() -> None:
    """验证 dict 归一化框与千倍坐标使用相同标题几何且不回写 bbox。"""
    companion = {
        "index": 1,
        "type": BlockType.TEXT,
        "bbox": [0.02, 0.125, 0.1, 0.145],
        "content": "unrelated text",
        "lines": _line_metadata(1),
    }
    normalized_blocks = [
        {
            "index": 0,
            "type": RAW_CAPTION,
            "bbox": [0.7, 0.1, 0.95, 0.12],
            "content": "Table 1",
            "lines": _line_metadata(1),
        },
        companion,
        {
            "index": 2,
            "type": BlockType.TABLE_BODY,
            "bbox": [0.7, 0.15, 0.95, 0.8],
            "content": "",
        },
    ]
    original_bboxes = [list(block["bbox"]) for block in normalized_blocks]
    scaled_blocks = [
        {
            **block,
            "bbox": [value * 1000 for value in block["bbox"]],
        }
        for block in normalized_blocks
    ]

    fallback_inline_caption_fragments(normalized_blocks, VISUAL_MAIN_TYPES)
    fallback_inline_caption_fragments(scaled_blocks, VISUAL_MAIN_TYPES)

    assert companion["type"] == BlockType.TEXT
    assert scaled_blocks[1]["type"] == BlockType.TEXT
    assert [block["bbox"] for block in normalized_blocks] == original_bboxes


def test_normalized_dict_bbox_matches_scaled_visual_parent_without_rewrite() -> None:
    """验证 raw dict 归一化框与千倍坐标选择同一视觉父块且保留原框。"""
    previous_table = {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [0.1, 0.1, 0.4, 0.4]}
    caption = {"index": 1, "type": RAW_CAPTION, "bbox": [0.1, 0.42, 0.4, 0.44]}
    following_table = {"index": 2, "type": BlockType.TABLE_BODY, "bbox": [0.1, 0.8, 0.4, 0.95]}
    normalized_blocks = [previous_table, caption, following_table]
    original_bboxes = [list(block["bbox"]) for block in normalized_blocks]
    scaled_blocks = [{**block, "bbox": [value * 1000 for value in block["bbox"]]} for block in normalized_blocks]

    normalized_parent = find_best_visual_parent(
        caption,
        [previous_table, following_table],
        normalized_blocks,
        {block["index"]: position for position, block in enumerate(normalized_blocks)},
    )
    scaled_parent = find_best_visual_parent(
        scaled_blocks[1],
        [scaled_blocks[0], scaled_blocks[2]],
        scaled_blocks,
        {block["index"]: position for position, block in enumerate(scaled_blocks)},
    )

    assert normalized_parent is previous_table
    assert scaled_parent is scaled_blocks[0]
    assert [block["bbox"] for block in normalized_blocks] == original_bboxes


def test_normalized_dict_bbox_matches_scaled_visual_gap_geometry() -> None:
    """验证归一化框在视觉间隔、相交和重叠判断中与千倍坐标一致。"""
    child = {"index": 0, "type": RAW_CAPTION, "bbox": [0.1, 0.1, 0.4, 0.2]}
    inside_gap = {"index": 1, "type": BlockType.TEXT, "bbox": [0.8, 0.3, 0.9, 0.4]}
    outside_gap = {"index": 2, "type": BlockType.TEXT, "bbox": [0.8, 0.8, 0.9, 0.9]}
    main = {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [0.1, 0.6, 0.4, 0.7]}
    normalized_blocks = [child, inside_gap, outside_gap, main]
    scaled_blocks = [{**block, "bbox": [value * 1000 for value in block["bbox"]]} for block in normalized_blocks]

    assert is_block_outside_visual_gap(inside_gap, child, main) is False
    assert is_block_outside_visual_gap(outside_gap, child, main) is True
    assert is_block_outside_visual_gap(scaled_blocks[1], scaled_blocks[0], scaled_blocks[3]) is False
    assert is_block_outside_visual_gap(scaled_blocks[2], scaled_blocks[0], scaled_blocks[3]) is True


def test_dict_inline_caption_fragment_uses_common_fields() -> None:
    """验证 dict 同行标题片段可原地改成通用 caption。"""
    companion = {
        "index": 1,
        "type": BlockType.TEXT,
        "bbox": [40.0, 0.0, 80.0, 10.0],
        "content": "continued caption",
        "lines": _line_metadata(1),
    }
    blocks = [
        {
            "index": 0,
            "type": RAW_CAPTION,
            "bbox": [0.0, 0.0, 40.0, 10.0],
            "content": "Table 1",
            "lines": _line_metadata(1),
        },
        companion,
        {
            "index": 2,
            "type": BlockType.TABLE_BODY,
            "bbox": [0.0, 15.0, 80.0, 60.0],
            "content": "",
        },
    ]

    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)

    assert companion["type"] == RAW_CAPTION


def test_dict_stacked_caption_fragment_uses_line_metadata() -> None:
    """验证堆叠标题片段根据 dict 的临时 lines 区分单行和多行。"""
    single_line = {
        "index": 1,
        "type": BlockType.TEXT,
        "bbox": [0.0, 12.0, 80.0, 22.0],
        "content": "single line",
        "lines": _line_metadata(1),
    }
    blocks = [
        {
            "index": 0,
            "type": RAW_CAPTION,
            "bbox": [0.0, 0.0, 80.0, 10.0],
            "content": "Table 1",
            "lines": _line_metadata(1),
        },
        single_line,
        {
            "index": 2,
            "type": BlockType.TABLE_BODY,
            "bbox": [0.0, 25.0, 80.0, 60.0],
            "content": "",
        },
    ]

    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)

    assert single_line["type"] == RAW_CAPTION
    single_line["type"] = BlockType.TEXT
    single_line["lines"] = _line_metadata(2)

    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)

    assert single_line["type"] == BlockType.TEXT


def test_dict_leading_table_continuation_reads_top_level_content() -> None:
    """验证 dict 页首续表使用顶层 content 和临时 lines 完成判断。"""
    continuation = {
        "index": 0,
        "type": BlockType.TEXT,
        "bbox": [0.0, 0.0, 80.0, 10.0],
        "content": "Table 1 (continued)",
        "lines": _line_metadata(1),
    }
    blocks = [
        continuation,
        {
            "index": 1,
            "type": BlockType.TABLE_BODY,
            "bbox": [0.0, 15.0, 80.0, 60.0],
            "content": "",
        },
    ]

    fallback_leading_table_continuation_captions(blocks, VISUAL_MAIN_TYPES)

    assert continuation["type"] == RAW_CAPTION


def test_regroup_visual_blocks_supports_bbox_dicts() -> None:
    """验证带 bbox 的 dict 可沿用现有视觉关系规则生成 dict 两层块。"""
    caption = {
        "index": 0,
        "type": RAW_CAPTION,
        "bbox": [0.0, 0.0, 80.0, 10.0],
        "content": "Figure 1",
        "lines": [{"bbox": [0.0, 0.0, 80.0, 10.0]}],
    }
    body = {
        "index": 1,
        "type": BlockType.IMAGE_BODY,
        "bbox": [0.0, 15.0, 80.0, 60.0],
        "content": "",
    }
    footnote = {
        "index": 2,
        "type": RAW_FOOTNOTE,
        "bbox": [0.0, 65.0, 80.0, 75.0],
        "content": "source",
        "lines": [{"bbox": [0.0, 65.0, 80.0, 75.0]}],
    }

    grouped_blocks, unmatched_blocks = regroup_visual_blocks([caption, body, footnote])

    assert unmatched_blocks == []
    assert len(grouped_blocks[BlockType.IMAGE]) == 1
    image_block = grouped_blocks[BlockType.IMAGE][0]
    assert isinstance(image_block, dict)
    assert image_block["type"] == BlockType.IMAGE
    assert image_block["bbox"] == body["bbox"]
    assert [block["type"] for block in image_block["content"]] == [
        BlockType.IMAGE_CAPTION,
        BlockType.IMAGE_BODY,
        BlockType.IMAGE_FOOTNOTE,
    ]
    image_caption, _, image_footnote = image_block["content"]
    assert "lines" not in image_caption
    assert "lines" not in image_footnote
    assert "lines" in caption
    assert "lines" in footnote
    assert caption["type"] == RAW_CAPTION
    assert footnote["type"] == RAW_FOOTNOTE


def test_regroup_visual_blocks_preserves_dict_visual_metadata() -> None:
    """验证 dict 根节点保留 code subtype、视觉 subtype 与表格合并信息。"""
    blocks = [
        {
            "index": 0,
            "type": BlockType.CODE_BODY,
            "content": "print('ok')",
            "sub_type": "code",
        },
        {
            "index": 1,
            "type": BlockType.IMAGE_BODY,
            "content": "",
            "sub_type": "seal",
        },
        {
            "index": 2,
            "type": BlockType.TABLE_BODY,
            "content": "<table></table>",
            "angle": 0,
            "score": 0.0,
            "cell_merge": [1, 0],
        },
    ]

    grouped_blocks, _ = regroup_visual_blocks(blocks, use_bbox=False)

    code_block = grouped_blocks[BlockType.CODE][0]
    image_block = grouped_blocks[BlockType.IMAGE][0]
    table_block = grouped_blocks[BlockType.TABLE][0]
    assert code_block["sub_type"] == "code"
    assert "sub_type" not in code_block["content"][0]
    assert image_block["sub_type"] == "seal"
    assert "sub_type" not in image_block["content"][0]
    assert "sub_type" not in table_block
    assert "sub_type" not in table_block["content"][0]
    assert table_block["content"][0]["angle"] == 0
    assert table_block["content"][0]["score"] == 0.0
    assert table_block["cell_merge"] == [1, 0]
    assert "cell_merge" not in table_block["content"][0]


def test_regroup_visual_blocks_lifts_cell_merge_to_table() -> None:
    """验证 raw dict 表体的 cell_merge 上浮到 table 根块。"""
    table_body = {
        "index": 0,
        "type": BlockType.TABLE_BODY,
        "bbox": [0.0, 0.0, 80.0, 60.0],
        "content": "<table></table>",
        "cell_merge": [1, 0],
    }

    grouped_blocks, unmatched_blocks = regroup_visual_blocks([table_body])

    assert unmatched_blocks == []
    table_block = grouped_blocks[BlockType.TABLE][0]
    assert table_block["cell_merge"] == [1, 0]
    assert len(table_block["content"]) == 1
    assert "cell_merge" not in table_block["content"][0]


def test_regroup_visual_blocks_without_bbox_prefers_previous_parent() -> None:
    """验证无 bbox 等距匹配优先选择 caption 前方的视觉主体。"""
    image_body = {"index": 0, "type": BlockType.IMAGE_BODY, "content": ""}
    caption = {"index": 1, "type": RAW_CAPTION, "content": "Figure 1"}
    table_body = {"index": 2, "type": BlockType.TABLE_BODY, "content": ""}

    grouped_blocks, unmatched_blocks = regroup_visual_blocks(
        [image_body, caption, table_body],
        use_bbox=False,
    )

    assert unmatched_blocks == []
    assert "bbox" not in grouped_blocks[BlockType.IMAGE][0]
    assert [block["type"] for block in grouped_blocks[BlockType.IMAGE][0]["content"]] == [
        BlockType.IMAGE_BODY,
        BlockType.IMAGE_CAPTION,
    ]
    assert [block["type"] for block in grouped_blocks[BlockType.TABLE][0]["content"]] == [BlockType.TABLE_BODY]


def test_regroup_visual_blocks_supports_code_footnote() -> None:
    """验证具体 code_footnote 可直接归入 code，且不会残留为额外顶层块。"""
    code_body = {
        "index": 0,
        "type": BlockType.CODE_BODY,
        "content": "print('ok')",
        "sub_type": "code",
    }
    code_footnote = {
        "index": 1,
        "type": BlockType.CODE_FOOTNOTE,
        "content": "runtime note",
    }

    grouped_blocks, unmatched_blocks = regroup_visual_blocks(
        [code_body, code_footnote],
        use_bbox=False,
    )

    assert unmatched_blocks == []
    assert [child["type"] for child in grouped_blocks[BlockType.CODE][0]["content"]] == [
        BlockType.CODE_BODY,
        BlockType.CODE_FOOTNOTE,
    ]


def test_regroup_visual_blocks_without_bbox_keeps_text_as_barrier() -> None:
    """验证无 bbox 模式不会跨过普通文本关联 caption。"""
    caption = {"index": 0, "type": RAW_CAPTION, "content": "Table 1"}
    text = {"index": 1, "type": BlockType.TEXT, "content": "paragraph"}
    table_body = {"index": 2, "type": BlockType.TABLE_BODY, "content": ""}

    grouped_blocks, unmatched_blocks = regroup_visual_blocks(
        [caption, text, table_body],
        use_bbox=False,
    )

    assert unmatched_blocks == [caption]
    assert [block["type"] for block in grouped_blocks[BlockType.TABLE][0]["content"]] == [BlockType.TABLE_BODY]


def test_no_bbox_caption_fallback_uses_office_prefixes() -> None:
    """验证无 bbox 的 table/image/chart 后置文本按 Office 前缀提升。"""
    cases = [
        (BlockType.TABLE_BODY, "Table 1", RAW_CAPTION),
        (BlockType.IMAGE_BODY, "图 1", RAW_CAPTION),
        (BlockType.CHART_BODY, "Chart 1", RAW_CAPTION),
        (BlockType.IMAGE_BODY, "ordinary text", BlockType.TEXT),
    ]

    for main_type, content, expected_type in cases:
        blocks = [
            {"index": 0, "type": main_type, "content": ""},
            {"index": 1, "type": BlockType.TEXT, "content": content},
        ]

        fallback_no_bbox_caption_fragments(blocks, VISUAL_MAIN_TYPES)

        assert blocks[1]["type"] == expected_type


def test_table_caption_and_unit_text_cues() -> None:
    """验证表题、单位行和脚注的文本边界，避免把正文或含单位的注释当成表题。"""
    for title in (
        " 表十二 ",
        "表IV",
        "表：收入",
        "表 收入",
        "TABLE 1",
        "Table 1",
        "Table 1.2",
        "Tab. 2",
        "tab: Revenue",
        "Table: Revenue",
        "Table I",
        "Table II",
        "Table IV",
        "Table A",
        "Table A-1",
        "Table S1",
    ):
        assert _is_table_caption_prefix(title)
    for prose in (
        "表明公司盈利",
        "表中数据",
        "表示增长",
        "表格如下",
        "tablets are small",
        "Table in cell",
        "Table in appendix",
        "Table below shows...",
        "Table iv",
    ):
        assert not _is_table_caption_prefix(prose)
    for unit in ("单位：万元", "单位:元", "单位：万元、%", "（金额单位：元）", "币种：人民币 单位：万元", " Unit: USD "):
        assert _is_table_unit_line(unit)
    for note in (
        "注：金额单位：万元",
        "备注1：金额",
        "数据来源：年报",
        "Notes: USD",
        "SOURCE: A",
        "Data source: 2025 annual report.",
        "†说明",
        "（2）说明",
        "①说明",
        "1. 说明",
    ):
        assert _is_likely_footnote_text(note)
        assert not _is_table_unit_line(note)
    for text in ("", "单位：元。", "单位：元\n按年统计", "单位：" + "元" * 38):
        assert not _is_table_unit_line(text)


def _table_annotations(blocks: list[dict], *, use_bbox: bool) -> list[tuple[list[str], list[str]]]:
    """按表格顺序提取最终的表题和脚注，同时检查没有未归属的子块。"""
    grouped, unmatched = regroup_visual_blocks(blocks, use_bbox=use_bbox)
    assert unmatched == []
    return [
        (
            [child["content"] for child in table["content"] if child["type"] == BlockType.TABLE_CAPTION],
            [child["content"] for child in table["content"] if child["type"] == BlockType.TABLE_FOOTNOTE],
        )
        for table in grouped[BlockType.TABLE]
    ]


@pytest.mark.parametrize(
    ("items", "expected"),
    [
        (
            ["表 1 资产", "单位：万元", None, "表 2 负债", "单位：万元", None],
            [["表 1 资产", "单位：万元"], ["表 2 负债", "单位：万元"]],
        ),
        (["Table 1", None, "Table 2", None], [["Table 1"], ["Table 2"]]),
        (["Table in cell", None], [[]]),
        (["Table in cell", "Unit: USD", None], [[]]),
        (["Table II", "Unit: USD", None], [["Table II", "Unit: USD"]]),
        (["Table II", None, "Table A", None], [["Table II"], ["Table A"]]),
        (["正文", None, "表 2", None], [[], ["表 2"]]),
        ([None, "Table 1", None, "Table 2", None, "Table 3"], [["Table 1"], ["Table 2"], ["Table 3"]]),
        ([None, "表明公司盈利", None], [[], []]),
        (["表 1", None, "表 2", "正文", None], [["表 1"], []]),
        ([None, "表 2", "单位：元", None, "表 3"], [[], ["表 2", "单位：元"]]),
        ([None, "单位：万元", None, "Table 2"], [[], ["Table 2"]]),
    ],
)
def test_no_bbox_table_caption_direction(items: list[str | None], expected: list[list[str]]) -> None:
    """用 None 表示表体，验证上下题注、无题首表和正文隔断后的实际归属。"""
    blocks = [
        {"index": i, "type": BlockType.TABLE_BODY if text is None else BlockType.TEXT, "content": text or ""}
        for i, text in enumerate(items)
    ]
    fallback_no_bbox_caption_fragments(blocks, VISUAL_MAIN_TYPES)

    assert _table_annotations(blocks, use_bbox=False) == [(titles, []) for titles in expected]
    assert [b["content"] for b in blocks if b["type"] == BlockType.TEXT] == [
        text for text in items if text is not None and not any(text in titles for titles in expected)
    ]


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("Table 2 shows the revenue by region.", BlockType.TEXT),
        ("Table 2 shows the revenue by region. It excludes refunds.", BlockType.TEXT),
        ("Table I-2 shows the revenue by region.", BlockType.TEXT),
        ("Table I.2 shows the revenue by region.", BlockType.TEXT),
        ("Table 2A shows the revenue by region.", BlockType.TEXT),
        ("Table S-2 shows the revenue by region.", BlockType.TEXT),
        ("Table 2. It shows revenue. It excludes refunds.", BlockType.TEXT),
        ("Table 2\nRevenue", BlockType.TEXT),
        ("表 1 展示了公司收入。", BlockType.TEXT),
        ("表 1 情况如下：", BlockType.TEXT),
        ("Table II", RAW_CAPTION),
        ("Table IV", RAW_CAPTION),
        ("Table I-2: Revenue by region", RAW_CAPTION),
        ("Table 2A: Revenue by region", RAW_CAPTION),
        ("Table 1. Summary of results", RAW_CAPTION),
        ("Table 2 Revenue by Region", RAW_CAPTION),
        ("Table 2: revenue", RAW_CAPTION),
        ("Tab.: revenue", RAW_CAPTION),
    ],
)
def test_no_bbox_standalone_table_title(text: str, expected: str) -> None:
    """独立表格上方只提升表题，保留引用表格的正文和引导句。"""
    blocks = [{"index": 0, "type": BlockType.TEXT, "content": text}, {"index": 1, "type": BlockType.TABLE_BODY}]
    fallback_no_bbox_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert blocks[0]["type"] == expected


@pytest.mark.parametrize("title_type", [RAW_CAPTION, BlockType.TEXT])
def test_no_bbox_figure_caption_before_tables_with_titles_below(title_type: str) -> None:
    """前图的原生题注不影响后续两张表的下置表题识别与归属。"""
    blocks = [
        {"index": 0, "type": BlockType.IMAGE_BODY},
        {"index": 1, "type": RAW_CAPTION, "content": "Figure 1"},
        {"index": 2, "type": BlockType.TABLE_BODY},
        {"index": 3, "type": title_type, "content": "Table A"},
        {"index": 4, "type": BlockType.TABLE_BODY},
        {"index": 5, "type": title_type, "content": "Table B"},
    ]
    if title_type == BlockType.TEXT:
        fallback_no_bbox_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    grouped, unmatched = regroup_visual_blocks(blocks, use_bbox=False)
    assert unmatched == []
    image = grouped[BlockType.IMAGE][0]
    assert [child["content"] for child in image["content"] if child["type"] == BlockType.IMAGE_CAPTION] == ["Figure 1"]
    assert [
        [child["content"] for child in table["content"] if child["type"] == BlockType.TABLE_CAPTION]
        for table in grouped[BlockType.TABLE]
    ] == [["Table A"], ["Table B"]]


def test_no_bbox_typed_table_caption_after_image_counts_as_above_table() -> None:
    """图片后紧邻的显式 table_caption 属于后表，应作为表上方向证据。"""
    blocks = [
        {"index": 0, "type": BlockType.IMAGE_BODY},
        {"index": 1, "type": BlockType.TABLE_CAPTION, "content": "Table 1"},
        {"index": 2, "type": BlockType.TABLE_BODY},
        {"index": 3, "type": RAW_CAPTION, "content": "Table 2"},
        {"index": 4, "type": BlockType.TABLE_BODY},
        {"index": 5, "type": RAW_CAPTION, "content": "Additional results"},
    ]
    grouped, unmatched = regroup_visual_blocks(blocks, use_bbox=False)
    assert unmatched == []
    assert [child["type"] for child in grouped[BlockType.IMAGE][0]["content"]] == [BlockType.IMAGE_BODY]
    assert [
        [child["content"] for child in table["content"] if child["type"] == BlockType.TABLE_CAPTION]
        for table in grouped[BlockType.TABLE]
    ] == [["Table 1"], ["Table 2", "Additional results"]]


@pytest.mark.parametrize("caption_type", [BlockType.IMAGE_CAPTION, BlockType.CHART_CAPTION, BlockType.CODE_CAPTION])
def test_no_bbox_non_table_caption_does_not_signal_title_below(caption_type: str) -> None:
    """末表后的其他视觉题注不能把表间题注改判为前表下置标题。"""
    blocks = [
        {"index": 0, "type": BlockType.TABLE_BODY},
        {"index": 1, "type": RAW_CAPTION, "content": "Table B"},
        {"index": 2, "type": BlockType.TABLE_BODY},
        {"index": 3, "type": caption_type},
    ]
    parent = find_best_visual_parent(blocks[1], [blocks[0], blocks[2]], blocks, {i: i for i in range(4)}, use_bbox=False)
    assert parent is blocks[2]


@pytest.mark.parametrize("below", [False, True])
def test_no_bbox_native_table_captions_follow_chain_direction(below: bool) -> None:
    """原生 Word 题注无需前缀兜底，连续三表由整组两端确定上下方向。"""
    blocks = []
    for i, title in enumerate(("资产", "负债", "收入")):
        caption = {"index": 2 * i + int(below), "type": RAW_CAPTION, "content": title}
        table = {"index": 2 * i + int(not below), "type": BlockType.TABLE_BODY}
        blocks.extend([table, caption] if below else [caption, table])

    assert _table_annotations(blocks, use_bbox=False) == [(["资产"], []), (["负债"], []), (["收入"], [])]


@pytest.mark.parametrize("consecutive", [False, True])
@pytest.mark.parametrize(("scale", "overlap"), [(1, 1), (1, 4), (1000, 1), (1000, 4)])
def test_stacked_table_title_and_unit_share_parent(consecutive: bool, scale: int, overlap: int) -> None:
    """表题单独看更靠近前表，单位行与表顶微交时应以整簇距离归入后表。"""
    blocks = [
        {"index": 1, "type": RAW_CAPTION, "content": "表 6-2 收入", "bbox": [150, 104, 350, 120]},
        {"index": 2, "type": BlockType.TEXT, "content": "单位:万元", "bbox": [390, 119, 500, 136 + overlap]},
        {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [50, 136, 500, 250]},
    ]
    if consecutive:
        blocks.insert(0, {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]})
    for block in blocks:
        block["bbox"] = [v / scale for v in block["bbox"]]
    original = [list(block["bbox"]) for block in blocks]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)

    expected = [([], [])] if consecutive else []
    assert _table_annotations(blocks, use_bbox=True) == [*expected, (["表 6-2 收入", "单位:万元"], [])]
    assert [block["bbox"] for block in blocks] == original


def test_staggered_table_captions_in_different_columns_stay_separate() -> None:
    """左右栏表题即使同行或中间片段靠近栏缝，也不能跨栏合并成同一簇。"""
    blocks = [
        {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 250, 100]},
        {"index": 1, "type": RAW_CAPTION, "content": "Table 1", "bbox": [80, 102, 220, 118]},
        {"index": 2, "type": RAW_CAPTION, "content": "Revenue", "bbox": [330, 103, 470, 119]},
        {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [300, 121, 500, 250]},
    ]
    assert _table_annotations(blocks, use_bbox=True) == [(["Table 1"], []), (["Revenue"], [])]

    bridged = [
        {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 250, 100]},
        {"index": 1, "type": RAW_CAPTION, "content": "Table 1", "bbox": [80, 102, 220, 118]},
        {"index": 2, "type": RAW_CAPTION, "content": "(USD)", "bbox": [220, 103, 288, 119]},
        {"index": 3, "type": RAW_CAPTION, "content": "Revenue", "bbox": [330, 104, 470, 120]},
        {"index": 4, "type": BlockType.TABLE_BODY, "bbox": [300, 121, 500, 250]},
    ]
    assert _table_annotations(bridged, use_bbox=True) == [(["Table 1", "(USD)"], []), (["Revenue"], [])]


def test_stacked_table_captions_split_at_new_table_prefix() -> None:
    """两行各自以表号开头时，即使紧邻也应分别按距离选择表格。"""
    blocks = [
        {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]},
        {"index": 1, "type": RAW_CAPTION, "content": "Table 1", "bbox": [150, 102, 350, 118]},
        {"index": 2, "type": RAW_CAPTION, "content": "Table 2", "bbox": [150, 120, 350, 136]},
        {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [50, 138, 500, 250]},
    ]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert _table_annotations(blocks, use_bbox=True) == [(["Table 1"], []), (["Table 2"], [])]


@pytest.mark.parametrize("barrier", [BlockType.TABLE_BODY, BlockType.PARAGRAPH_TITLE])
def test_stacked_table_caption_stops_at_overlapping_barrier(barrier: str) -> None:
    """前表或节标题即使压入表顶两点，也不能越过它收集上方题注。"""
    title = {"index": 0, "type": RAW_CAPTION, "bbox": [50, 80, 300, 94]}
    previous = {"index": 1, "type": barrier, "bbox": [50, 95, 500, 102]}
    table = {"index": 2, "type": BlockType.TABLE_BODY, "bbox": [50, 100, 500, 250]}
    assert find_stacked_table_caption_cluster(table, [title, previous, table]) == []


@pytest.mark.parametrize(
    ("upper", "lower", "footnotes", "captions"),
    [
        ("按单项计提坏账准备", "单位:元", ["按单项计提坏账准备"], ["单位:元"]),
        ("表 6-3 利润表", "单位:万元", [], ["表 6-3 利润表", "单位:万元"]),
        ("注1：按年计提。", "注2：按月计提。", ["注1：按年计提。", "注2：按月计提。"], []),
        (None, "注：金额单位：万元", ["注：金额单位：万元"], []),
        (None, "Data source: 2025 annual report.", ["Data source: 2025 annual report."], []),
        (None, "Data sources: annual reports", ["Data sources: annual reports"], []),
        (None, "All figures are estimates.", ["All figures are estimates."], []),
        (None, "表 6-3 利润表", [], ["表 6-3 利润表"]),
    ],
)
def test_table_top_footnote_text_recovery(upper: str | None, lower: str, footnotes: list[str], captions: list[str]) -> None:
    """仅恢复误标的表题与单位行，前表的真实脚注仍归前表。"""
    blocks = [{"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]}]
    if upper:
        blocks.append({"index": 1, "type": RAW_FOOTNOTE, "content": upper, "bbox": [50, 102, 400, 116]})
    blocks.extend(
        [
            {"index": 2, "type": RAW_FOOTNOTE, "content": lower, "bbox": [50, 118, 300, 132]},
            {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [50, 134, 500, 250]},
        ]
    )
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert _table_annotations(blocks, use_bbox=True) == [([], footnotes), (captions, [])]


@pytest.mark.parametrize("text", ["Unit: USD", "Table 2", "Revenue"])
def test_table_top_footnote_keeps_native_parent(text: str) -> None:
    """即使文本或间距符合表题条件，也保留已绑定前表的脚注。"""
    blocks = [
        {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]},
        {
            "index": 1,
            "type": RAW_FOOTNOTE,
            "content": text,
            "bbox": [150, 118, 350, 132],
            "_native_annotation_parent_bbox": (0.05, 0.02, 0.5, 0.1),
        },
        {"index": 2, "type": BlockType.TABLE_BODY, "bbox": [50, 134, 500, 250]},
    ]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert _table_annotations(blocks, use_bbox=True) == [([], [text]), ([], [])]


@pytest.mark.parametrize("title_top", [102, 118])
def test_native_footnote_stays_bound_next_to_known_caption(title_top: int) -> None:
    """已有表题时，同行和堆叠片段兜底也不能改写前表的原生脚注。"""
    previous = {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]}
    title = {"index": 1, "type": RAW_CAPTION, "content": "Table 2", "bbox": [50, title_top, 300, title_top + 14]}
    note = {"index": 2, "type": RAW_FOOTNOTE, "content": "Unit: USD", "bbox": [350, 118, 500, 132]}
    note["_native_annotation_parent_bbox"] = previous["bbox"]
    blocks = [previous, title, note, {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [50, 134, 500, 250]}]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert note["type"] == RAW_FOOTNOTE


def test_table_top_unit_does_not_promote_native_footnote_above() -> None:
    """单位行可恢复为本表题注，但不能连带提升已绑定前表的上一行。"""
    previous = {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]}
    title = {"index": 1, "type": RAW_FOOTNOTE, "content": "Table 1", "bbox": [50, 102, 400, 116]}
    title["_native_annotation_parent_bbox"] = previous["bbox"]
    unit = {"index": 2, "type": RAW_FOOTNOTE, "content": "Unit: USD", "bbox": [350, 118, 500, 132]}
    unit["_native_annotation_parent_bbox"] = [0.05, 0.134, 0.5, 0.25]
    blocks = [previous, title, unit, {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [50, 134, 500, 250]}]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert _table_annotations(blocks, use_bbox=True) == [([], ["Table 1"]), (["Unit: USD"], [])]


def test_standalone_table_top_footnote_requires_text_cue_without_context() -> None:
    """独立表格可凭单位行恢复题注，无上文时不凭位置恢复普通脚注。"""
    text = {"index": 0, "type": BlockType.TEXT, "content": "正文", "bbox": [50, 20, 500, 40]}
    unit = {"index": 1, "type": RAW_FOOTNOTE, "content": "单位:元", "bbox": [400, 84, 500, 98]}
    table = {"index": 2, "type": BlockType.TABLE_BODY, "bbox": [50, 100, 500, 250]}
    blocks = [text, unit, table]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    assert _table_annotations(blocks, use_bbox=True) == [(["单位:元"], [])]
    assert text["type"] == BlockType.TEXT

    for content, expected in [("单位:元", RAW_CAPTION), ("营收明细", RAW_FOOTNOTE)]:
        line = {**unit, "type": RAW_FOOTNOTE, "content": content}
        fallback_inline_caption_fragments([line, table], VISUAL_MAIN_TYPES)
        assert line["type"] == expected


@pytest.mark.parametrize(
    ("text", "gap", "left", "right", "recover"),
    [
        ("2025年营收明细", 30, 50, 200, True),
        ("2025年营收明细", 2, 200, 350, True),
        ("2025年营收明细", 2, 370, 495, True),
        ("2025年营收明细", 2, 50, 200, False),
        ("来源：年报", 30, 200, 350, False),
        ("本表按年统计。", 30, 200, 350, False),
    ],
)
def test_table_top_footnote_geometry(text: str, gap: int, left: int, right: int, recover: bool) -> None:
    """用上方留白或相对前一脚注的横向偏移区分表题和连续脚注。"""
    blocks = [
        {"index": 0, "type": BlockType.TABLE_BODY, "bbox": [50, 20, 500, 100]},
        {"index": 1, "type": RAW_FOOTNOTE, "content": "说明文字", "bbox": [50, 102, 400, 116]},
        {"index": 2, "type": RAW_FOOTNOTE, "content": text, "bbox": [left, 116 + gap, right, 130 + gap]},
        {"index": 3, "type": BlockType.TABLE_BODY, "bbox": [50, 132 + gap, 500, 250]},
    ]
    fallback_inline_caption_fragments(blocks, VISUAL_MAIN_TYPES)
    footnotes = ["说明文字"] if recover else ["说明文字", text]
    assert _table_annotations(blocks, use_bbox=True) == [([], footnotes), ([text] if recover else [], [])]
