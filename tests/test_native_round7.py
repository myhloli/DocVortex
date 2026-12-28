"""第七轮阶段缓存、普通字符源几何与物化复用的独立差分。"""

from copy import deepcopy
import math
import random

import pytest


from docvortex.analyzers.native.pdf.models import _LineItem, _TextLane
from docvortex.analyzers.native.pdf.title_analysis import body_profile, page_titles
from docvortex.analyzers.native.pdf import char_geometry
from docvortex._compute_backend import get_native
from docvortex.document.pdf.native_contracts import PDFPageTextGeometry
from docvortex.document.pdf.text import dedup
from docvortex.document.pdf.text._contracts import Bbox
from docvortex.analyzers.native.pdf.inline import detection, matching


def _profile_lane(seed):
    """构造排序、字号、字体平局及混合语义均可变化的栏成员。"""
    rng = random.Random(seed)
    rows = []
    for index in range(40):
        left = rng.choice([0.0, 30.0, 60.0])
        box = (left, float(index * 15), left + rng.choice([40.0, 80.0, 160.0]), float(index * 15 + 10))
        line = _LineItem("Section" if index % 3 == 0 else "Body text.", box, 0, index)
        line.effective_height = rng.choice([8.0, 10.0, 12.0])
        line.font_signature = (rng.choice(["A", "B"]), rng.choice([0, 64]))
        line.font_coverage = 1.0
        line.dominant_font_weight = rng.choice([400.0, 700.0])
        rows.append((line, box))
    rng.shuffle(rows)
    return _TextLane(0.0, 220.0, rows)


def test_profile_cache_preserves_first_sort_and_invalidates_semantics(monkeypatch):
    """第一次排序前后的字体首命中不可混用，语义变化须重算。"""
    lane = _profile_lane(7)
    expected_lane = deepcopy(lane)
    original = body_profile._infer_lane_body_profile
    calls = []

    def counted(value):
        """记录真实参考统计调用，检查缓存不会重复扫描稳定栏。"""
        calls.append(1)
        return original(value)

    monkeypatch.setattr(body_profile, "_infer_lane_body_profile", counted)
    context = body_profile._LaneProfileContext([lane])
    assert context.profile(lane) == original(expected_lane)
    assert [row[0].source_index for row in lane.lines] == [row[0].source_index for row in expected_lane.lines]
    assert context.profile(lane) == original(expected_lane)
    assert context.profile(lane) == original(expected_lane)
    assert len(calls) == 2
    lane.lines[0][0].semantic_type = "paragraph_title"
    expected_lane.lines[0][0].semantic_type = "paragraph_title"
    context.invalidate(lane.lines[0][0])
    assert context.profile(lane) == original(expected_lane)
    assert len(calls) == 3


@pytest.mark.parametrize("change", ["geometry", "font", "order", "members", "boundary"])
def test_profile_new_stage_rebuilds_mutated_state(change):
    """新分析阶段不沿用旧几何、字体、成员、栏界或顺序的缓存。"""
    lane = _profile_lane(3)
    old = body_profile._LaneProfileContext([lane])
    old.profile(lane)
    if change == "geometry":
        lane.lines[0][0].effective_height = 30.0
    elif change == "font":
        lane.lines[0][0].font_signature = ("C", 0)
    elif change == "order":
        lane.lines.reverse()
    elif change == "members":
        lane.lines.pop()
    else:
        lane.right = 400.0
    expected = deepcopy(lane)
    context = body_profile._LaneProfileContext([lane])
    assert context.profile(lane) == body_profile._infer_lane_body_profile(expected)
    assert [row[0].source_index for row in lane.lines] == [row[0].source_index for row in expected.lines]


@pytest.mark.parametrize(
    "em, repaired, effective, expected, canonical",
    [(0, False, 0, 5, 5), (9, False, 6, 6, 9), (9, True, 6, 9, 9), (0.05, True, 7, 0.1, 0.1)],
)
def test_line_scale_shared_across_stages(em, repaired, effective, expected, canonical):
    """逐行查询与标题快照共用字体修复条件、局部框高度和最小尺度。"""
    from docvortex.analyzers.native.pdf.line_layout import _line_canonical_style_scale, _line_effective_height

    box = (2, 3, 30, 8)
    line = _LineItem("Heading", box, 0, 1, effective_height=effective, em_height=em, style_scale_repaired=repaired)
    context = body_profile._LaneProfileContext([_TextLane(0, 50, [(line, box)])])
    assert context.height(line, box) == _line_effective_height(line, box) == expected
    assert _line_canonical_style_scale(line, box) == canonical


@pytest.mark.parametrize("seed", range(20))
@pytest.mark.parametrize("operation", ["centered", "emphasized", "demote"])
def test_title_decisions_match_uncached_stage(seed, operation, monkeypatch):
    """原候选遍历与语义写入连续发生时，缓存仍与逐次统计一致。"""
    lane = _profile_lane(seed)
    lane.lines.sort(key=lambda row: row[0].source_index)
    if operation == "demote":
        for line, _box in lane.lines[::3]:
            line.semantic_type = "paragraph_title"
    expected = deepcopy(lane)
    function = {
        "centered": page_titles._classify_cross_lane_centered_section_titles,
        "emphasized": page_titles._classify_cross_lane_emphasized_section_titles,
        "demote": page_titles._demote_cross_lane_body_continuation_titles,
    }[operation]
    args = [] if operation == "demote" else [220.0, 650.0, []]
    kwargs = {} if operation == "demote" else {"document_title_bottom": None}
    if operation == "centered":
        kwargs["page_index"] = 1
    elif operation == "emphasized":
        kwargs["document_body_profile"] = None
    function(list(lane.lines), [lane], *args, **kwargs)
    with monkeypatch.context() as patch:
        patch.setattr(
            body_profile._LaneProfileContext, "profile", lambda self, value: body_profile._infer_lane_body_profile(value)
        )
        function(list(expected.lines), [expected], *args, **kwargs)
    assert lane == expected


@pytest.mark.parametrize("angle", [0, 90, 180, 270])
@pytest.mark.parametrize("seed", range(16))
def test_plain_source_geometry_matches_reference(angle, seed, native_golden):
    """比较原逐字符源框路径，覆盖旋转、裁剪、无效框和字符筛选。"""
    rng = random.Random(seed)
    chars, tight, origins, loose = [], {}, {}, {}
    for index in range(40):
        x, y = float(rng.randrange(-10, 110)), float(rng.randrange(-10, 110))
        box = (x, y, x + rng.choice([0.0, 3.0, 20.0]), y + 9.0)
        chars.append({"char": rng.choice("A1中 α²\t"), "char_idx": index, "bbox": box, "rotation": rng.choice([0.0, 1.0])})
        if index % 5:
            tight[index] = (x, y + 1.0, x + 3.0, y + 8.0)
        if index % 7:
            origins[index] = (x, y + 8.0)
        loose[index] = (x, y, x + 5.0, y + 9.0)
    geometry = PDFPageTextGeometry(chars, tight, origins, loose)
    line = _LineItem("test", (0.0, 0.0, 100.0, 100.0), angle, 0, chars=chars)
    original = deepcopy((line, geometry))
    for anchors in (False, True):
        actual = list(char_geometry._prepared_line_geometry(line, geometry, (100.0, 100.0), anchors_only=anchors))
        native_golden(actual)
    assert (line, geometry) == original


@pytest.mark.parametrize("value", [math.nan, math.inf, 10**400])
def test_plain_source_rejects_unsupported_coordinates(value):
    """拒绝非有限和超出浮点范围的坐标。"""
    native = get_native()
    assert (
        native.source_rows_plain([(0, (0.0, value, 2.0, 3.0), None, (0.0, 1.0, 2.0, 3.0), (0.0, 3.0), 0.0)], (10.0, 10.0), 0)
        is None
    )


def test_plain_source_keeps_zero_bits_and_coordinate_identity():
    """极值与未旋转结果保持原浮点来源及正负零位。"""
    native = get_native()
    import struct

    box = (-0.0, 0.0, 2.0, 3.0)
    origin = (-0.0, 3.0)
    fast = native.source_rows_plain([(7, box, None, box, origin, 0.0)], (10.0, 10.0), 0)[0][1]
    # 裁剪将框的左侧负零归到页面正零，未裁剪的原点保留负零。
    clipped = (0.0, 0.0, 2.0, 3.0)
    old = (clipped, clipped, origin, clipped, clipped, origin)
    assert [struct.pack("!d", number) for row in fast for number in row] == [
        struct.pack("!d", number) for row in old for number in row
    ]
    assert fast[0] is fast[3] and fast[1] is fast[4] and fast[2] is fast[5]
    assert fast[0][2] is box[2]


@pytest.mark.parametrize("seed", range(24))
def test_stream_mapping_matches_exhaustive_sources(seed, native_golden):
    """普通映射流对照原完整分组，包含连字、重复来源和异常汉字映射。"""
    rng = random.Random(seed)
    font = {"name": "A", "size": 10.0, "flags": 0, "weight": 400.0}
    chars = []
    for index in range(80):
        left = float(index // 3 * 5)
        chars.append(
            {
                "char": rng.choice("AAff 人人⼈1 "),
                "char_idx": index,
                "source_indices": (index,),
                "bbox": Bbox([left, 0.0, left + 4.0, 10.0]),
                "origin": (left, 9.0),
                "font": font,
                "rotation": 0.0,
                "writing_angle": 0.0,
                "text_object_id": index // 7,
            }
        )
    before = deepcopy([{**char, "bbox": tuple(char["bbox"].bbox)} for char in chars])
    native_golden(dedup._deduplicated_glyphs(chars))
    assert [{**char, "bbox": tuple(char["bbox"].bbox)} for char in chars] == before
    for glyph in dedup._deduplicated_glyphs(chars):
        if len(glyph.chars) == 1 and glyph.chars[0] == chars[glyph.chars[0]["char_idx"]]:
            assert glyph.chars[0] is chars[glyph.chars[0]["char_idx"]]


@pytest.mark.parametrize("seed", range(12))
def test_style_preparation_matches_original_materialization(seed):
    """无绘图线的字体样式应按行号保序，并保持原始字符只读。"""
    rng = random.Random(seed)
    lines = []
    for number in range(20):
        chars = []
        for index, text in enumerate("A1 • 中文f"):
            left = float(index * 5)
            chars.append(
                {
                    "char": text,
                    "char_idx": index,
                    "bbox": (left, 0.0, left + 4.0, 10.0),
                    "font": {"name": "A", "flags": 0, "weight": rng.choice([400.0, 700.0])},
                }
            )
        lines.append(_LineItem("text", (0.0, 0.0, 50.0, 10.0), 0, number, chars=chars))
    before = deepcopy(lines)
    actual = detection.detect_pdf_text_style_lines(lines, [])
    assert [line.source_index for line in actual] == list(range(20))
    assert all(line.text == "A1•中文f" for line in actual)
    assert all(style.styles == ("bold",) for line in actual for style in line.style_ranges)
    assert lines == before


def test_projection_cache_tracks_content_and_bounds():
    """精确内容变化、重复身份、公式与超长文本均保持原投影且容量有界。"""
    cache = matching._ContentProjectionCache()
    block = {"content": "A\\(x\\)B"}
    first = cache.project(block, block["content"])
    assert first == matching._project_content_chars(block["content"])
    assert cache.project(block, block["content"]) is first
    block["content"] = "<b>A</b>1"
    assert cache.project(block, block["content"]) == matching._project_content_chars(block["content"])
    for index in range(300):
        item = {"content": str(index) * 40}
        assert cache.project(item, item["content"]) == matching._project_content_chars(item["content"])
        assert len(cache.values) <= 256 and cache.characters <= 8192
    long = {"content": "A" * 8193}
    count = len(cache.values)
    assert cache.project(long, long["content"]) == matching._project_content_chars(long["content"])
    assert len(cache.values) == count and id(long) not in cache.values


def test_native_mapping_geometry_keeps_boundaries_and_float_sources(native_golden):
    """融合准备以原相邻成员比较共享阈值，极值框复用首字符浮点来源。"""
    chars = []
    font = {"name": "A", "size": 10.0, "flags": 0}
    for index, x in enumerate([-0.0, 0.001, 0.0021, 0.0031]):
        chars.append(
            {
                "char": "A",
                "char_idx": index,
                "source_indices": (index,),
                "font": font,
                "bbox": Bbox([x, 0.0, x + 4.0, 10.0]),
                "origin": (x, 9.0),
                "rotation": 0.0,
                "writing_angle": 0.0,
                "text_object_id": 1,
            }
        )
    groups = dedup._deduplicated_glyphs(chars)
    assert [[ch["char_idx"] for ch in group.chars] for group in groups] == [[0], [1], [2, 3]]
    assert groups[0].box[0] is chars[0]["bbox"].bbox[0]
    native_golden(dedup._deduplicated_glyphs(chars))


def test_native_mapping_keeps_mixed_glyph_groups(native_golden):
    """异字符保护组不触发全页二次准备，Unicode 及来源仍与穷举路径一致。"""
    chars = [
        {
            "char": text,
            "char_idx": index,
            "source_indices": (index,),
            "font": {"name": "A"},
            "bbox": Bbox([0.0, 0.0, 4.0, 10.0]),
            "origin": (0.0, 9.0),
            "rotation": 0.0,
            "text_object_id": 1,
        }
        for index, text in enumerate("⼈人")
    ]
    native_golden(dedup._deduplicated_glyphs(chars))
    assert dedup._deduplicated_glyphs(chars)[0].chars[0]["source_indices"] == (0, 1)
