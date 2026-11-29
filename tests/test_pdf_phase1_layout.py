"""验证版面归属、源字形守恒以及相邻结构的拒绝条件。"""

import pytest

from docvortex.analyzers.native.pdf import formulas, graphics, pipeline
from docvortex.analyzers.native.pdf.layout_diagnostics import block_glyphs, glyph_index_ranges
from docvortex.analyzers.native.pdf.line_layout import _should_connect_semantic_rows
from docvortex.analyzers.native.pdf.models import _LaneBodyProfile, _PageSource, _TextLane
from docvortex.analyzers.native.pdf.text_assembly.footnotes import _build_grouped_page_footnote_blocks
from docvortex.analyzers.native.pdf.text_assembly.merging import _merge_paragraph_formula_context_blocks
from docvortex.analyzers.native.pdf.title_analysis.lane_titles import _classify_paragraph_titles_in_lane
from test_pdf_batch2_boundaries import glyph, row
from test_pdf_batch4_equations import bar


def block(kind, text, box, *indices):
    """创建带真实成员区间的内部输出块。"""
    return dict(type=kind, content=text, bbox=box, angle=0, _layout_glyph_ranges=glyph_index_ranges(indices))


@pytest.mark.parametrize("stop", ["。", ":", "：", "hard", "equation", ""])
def test_loose_rows_respect_breaks_and_independent_crops(stop):
    """松框重叠时仍按印刷行中心执行段界，整组合框不得包住独立公式。"""
    first = block("text", "upper" + (stop if len(stop) == 1 else ""), (12, 10, 90, 21))
    second = block("text", "lower", (12, 20, 90, 31))
    for part in (first, second):
        part.update(_local_line_bboxes=[part["bbox"]], _line_heights=[10])
    first["_paragraph_formula_context"] = True
    second["_hard_break_before"] = stop == "hard"
    crops = [(40, 18, 70, 26)] if stop == "equation" else []
    result = _merge_paragraph_formula_context_blocks([second, first], (100, 150), crops)
    assert len(result) == (2 if stop else 1)


@pytest.mark.parametrize("second_equals", [True, False])
def test_stacked_rhs_requires_independent_left_peers(second_equals):
    """两个等号各对齐一条分数线才能拆分，两行共用左式的推导保持原组。"""
    lines = []
    for i, y in enumerate((90, 120)):
        lines += [
            row("u" if not i else "v", 3 * i, y - 11, 108, 119, height=7),
            row("d", 3 * i + 1, y + 3, 108, 119, height=7),
            row("=" if not i or second_equals else "p", 3 * i + 2, y - 3, 99, 105, height=6),
        ]
    candidates = [(line, line.bbox) for line in lines]
    initial = [{0, 1, 3, 4}, {2}, {5}]
    result = formulas._split_stacked_fraction_rows(candidates, initial, [({0, 1}, 90), ({3, 4}, 120)], 10, [], [])
    assert {frozenset(s) for s in result} == {frozenset(s) for s in ([{0, 1, 2}, {3, 4, 5}] if second_equals else initial)}


@pytest.mark.parametrize("existing", [False, True])
def test_footnote_marker_absorbs_once_preserving_glyphs(existing):
    """重叠标号归相应脚注，编号不重复，页码和远处数字保留。"""
    note = row(
        ("34 " if existing else "") + "entry",
        0,
        100,
        50,
        160,
        semantic_type="page_footnote",
        layout_glyph_ranges=glyph_index_ranges([0, 1]),
    )
    mark = row("34", 1, 98, 50, 59, height=7, layout_glyph_ranges=glyph_index_ranges([8]))
    folio = row("9", 2, 100, 51, 58, semantic_type="page_number")
    far = row("12", 3, 75, 51, 58)
    notes, owned = _build_grouped_page_footnote_blocks([note, mark, folio, far], [{0}], (240, 200))
    assert owned == {0, 1} and notes[0]["content"] == "34 entry"
    assert block_glyphs(notes[0]) == glyph_index_ranges([0, 1, 8])
    assert notes[0]["bbox"][1] <= mark.bbox[1]


@pytest.mark.parametrize(("n", "edge", "found"), [(3, False, True), (2, False, False), (4, True, False)])
def test_single_running_header_needs_repeated_rule_and_header(n, edge, found):
    """单行刊头结合跨页证据保留分隔线，孤页或仅靠边的窄栏目签不足为证。"""
    rule = bar(10, 37, 310)
    pages = [
        _PageSource(
            (320, 500),
            [row("Running header", 0, 15, 11 if edge else 100, 24 if edge else 220, semantic_type="header")],
            [],
            [rule],
        )
        for _ in range(n)
    ]
    assert pipeline._detect_repeated_header_separator_bboxes(pages) == ([{rule.bbox}] if found else [set()]) * n


@pytest.mark.parametrize(("dy", "math", "excluded"), [(0, True, True), (21, True, False), (0, False, False)])
def test_caption_keeps_strokes_in_graphic_and_rejects_detached_fraction(dy, math, excluded):
    """分数线要有上下文字及独立图芯；图内同样的细线和无数学证据的画线保留。"""
    stroke = (60, 50 + dy, 77, 50.2 + dy)
    lines = [row("x", 0, 40 + dy, 60, 76, height=7)]
    if math:
        lines.append(row("v", 1, 53 + dy, 60, 76, height=7))
    floor = graphics._graphic_math_floor([stroke, (30, 84, 200, 145)], lines, 320, 10, 20)
    assert (floor > 20) is excluded
    if excluded:
        assert floor >= lines[-1].bbox[3]


@pytest.mark.parametrize(("stamped", "merged"), [("", True), (r"\tag{4}", True), (r"\tag{5}", False)])
def test_nested_equations_keep_tag_and_distinct_source_glyphs(stamped, merged):
    """嵌套裁片只合并一次；冲突编号是硬边界，编号始终留在右侧。"""
    outer = block("equation", r"u + v\tag{4}", (20, 40, 111, 75), 2)
    inner = block("equation", "v" + stamped, (94, 50, 113, 62), 8)
    blocks = [outer, inner]
    formulas._absorb_nested_equations(blocks)
    assert len(blocks) == (1 if merged else 2)
    if merged:
        assert outer["content"] == r"u + v\tag{4}"
        assert outer["bbox"] == outer["_tight_output_bbox"] == (20, 40, 113, 75)
        assert block_glyphs(outer) == glyph_index_ranges([2, 8])


@pytest.mark.parametrize(("height", "offset", "joined"), [(17, 0, True), (7, 0, False), (17, 20, False)])
def test_delimiter_ink_must_bridge_shared_band(height, offset, joined):
    """横向间隔只有被足够高且同行的未映射墨迹桥接才能合并。"""
    assert (
        formulas._bridged_math_gap(
            (45, 40, 90, 55), (108, 42, 160, 58), [(97, 39 + offset, 101, 39 + offset + height)], 10, 400
        )
        is joined
    )


@pytest.mark.parametrize("outside", [False, True])
def test_stack_between_equations_requires_fraction_bar_and_delimiters(outside):
    """上下数学短行应处在左右两公式之间，并由同一分数线和括号确证。"""
    a = block("equation", "f(x) =", (30, 45, 85, 73))
    b = block("equation", "= z", (192 if outside else 135, 45, 215, 73))
    n = block("paragraph_title", "ab3", (94, 46, 122, 55), 2)
    d = block("text", "c2", (98, 62, 116, 72), 4)
    blocks = [a, n, d, b]
    parts = formulas._stacked_display_fractions(blocks, [a, b], [(85, 45, 90, 73), (124, 45, 129, 73)], [bar(94, 59, 122)], 10)
    assert len(parts) == int(not outside)
    if parts:
        assert parts[0]["content"] == "ab3\nc2"
        assert block_glyphs(parts[0]) == glyph_index_ranges([2, 4])


@pytest.mark.parametrize("both", [True, False])
def test_moderate_horizontal_overlap_needs_two_equations(both):
    """两个同行公式可横向交叉，正文碎片不能凭同样的交叠比例扩大裁框。"""
    lines = [row("The full column is established here.", i, y, 20, 400) for i, y in enumerate([15, 35, 185])]
    blocks = [dict(type="text", content=line.text, bbox=line.bbox, _text_lines=[line]) for line in lines]
    a = block("equation", "u + v", (80, 90, 207, 126))
    b = block("equation" if both else "text", "= z", (180, 100, 247, 116))
    blocks += [a, b]
    formulas.reconcile_display_peers(blocks, [a, b] if both else [a], (420, 220), [])
    assert len(blocks) == (4 if both else 5)


@pytest.mark.parametrize("lhs", ["x =", "label"])
def test_type3_brace_requires_math_lhs_and_aligned_branch_rows(lhs):
    """错误映射为普通字母的高字形只有在等号和两行对齐分支之间才是括号。"""
    brace = row("µ", 1, 48, 50, 56, height=34)
    brace.chars = [dict(char="µ", tight_bbox=brace.bbox)]
    lines = [row(lhs, 0, 57, 22, 46), brace]
    for i, (y, word) in enumerate([(54, "if sample qualifies"), (72, "otherwise,")]):
        branch = row("1,", 2 + i * 2, y - 7, 59, 68)
        branch.chars = [glyph("1", 10 + i, 59, y, 8), glyph(",", 12 + i, 65, y, 8)]
        cond = row(word, 3 + i * 2, y - 7, 78, 146)
        cond.chars = [glyph(word[0], 15 + i, 78, y, 8)]
        lines.extend((branch, cond))
    evidence = formulas._piecewise_condition_members(lines)
    assert evidence == ({3: (1, 2, "1,"), 5: (1, 4, "1,")} if lhs.endswith("=") else None)


@pytest.mark.parametrize(("color", "join"), [((36, 32, 31), False), ((235, 90, 35), True), (None, True)])
def test_semantic_row_color_boundary(color, join):
    """两行有可靠且明显不同的颜色才阻断同字号语义行连接。"""
    lines = [
        row("Heading", 0, 40, 30, 110, semantic_type="paragraph_title", dominant_rgb=(241, 89, 33)),
        row("Next", 1, 53, 30, 100, semantic_type="paragraph_title", dominant_rgb=color),
    ]
    items = [(line, line.bbox) for line in lines]
    lane = _TextLane(left=30, right=150, lines=items)
    assert _should_connect_semantic_rows(*items, lane, 3, [], []) is join


@pytest.mark.parametrize(("nominal", "expected"), [(10, None), (16, "paragraph_title")])
def test_full_width_nominal_prose_size_and_genuine_large_heading(nominal, expected):
    """宽正文偶因数学升部略高；真实大字号标题仍按留白与字号提升。"""
    lines = [
        row("Continuous body words", 0, 30, 20, 310, native_typographic_scale=10),
        row("Full width row", 1, 56, 20, 310, height=12.1 if nominal == 10 else 16, native_typographic_scale=nominal),
        row("Another long physical row", 2, 86, 20, 310, native_typographic_scale=10),
        row("The paragraph continues", 3, 100, 20, 300, native_typographic_scale=10),
    ]
    lane = _TextLane(left=20, right=310, lines=[(line, line.bbox) for line in lines])
    _classify_paragraph_titles_in_lane(
        lane,
        _LaneBodyProfile(10, None, None, 4, {}),
        340,
        310,
        [],
        document_title_bottom=None,
        preserve_front_matter_boundaries=False,
        physical_gaps={},
        grid_title_suppressions=set(),
        document_body_profile=None,
        document_title_profile=None,
        page_index=2,
    )
    assert lines[1].semantic_type == expected


@pytest.mark.parametrize("left_host", [True, False])
def test_inline_fraction_does_not_release_the_display_above_it(left_host):
    """正文夹住分式且上一完整等式墨迹独立时，不能把两行一同还给段落。"""
    upper = row("x = 12 × 3 = 36 (g)", 8, 50, 30, 145)
    numerator = row("12", 9, 68, 112, 124, height=7)
    denominator = row("25", 10, 83, 112, 124, height=7)
    hosts = [row("is the conversion factor.", 12, 74, 126, 272)]
    if left_host:
        hosts.append(row("The factor is", 11, 74, 26, 108))
    found = formulas._isolated_display_above_inline_fraction([numerator, upper, denominator], hosts)
    assert found is (upper if left_host else None)


def test_tagged_piecewise_crop_claims_only_enclosed_connectives():
    """有分支和编号的公式只接回框内连接词，段外同词和右侧编号的次序不变。"""
    owner = block("equation", r"x = ⎨v for a > 0\tag{3}", (20, 80, 270, 125), 1)
    inside = block("text", "otherwise,", (98, 106, 140, 117), 2)
    between = block("text", "and", (145, 94, 161, 106), 3)
    outside = block("text", "otherwise.", (98, 131, 140, 144), 4)
    blocks = [owner, inside, between, outside]
    formulas._absorb_nested_equations(blocks)
    assert blocks == [owner, outside]
    assert owner["content"].endswith(r"otherwise, and\tag{3}")
    assert block_glyphs(owner) == glyph_index_ranges([1, 2, 3])


def test_tag_brackets_cannot_stand_in_for_a_piecewise_delimiter():
    """编号自身的花括号不能充当分段函数的左括号证据。"""
    owner = block("equation", r"u = v for x > 0\tag{4}", (20, 80, 270, 125))
    note = block("text", "and", (145, 94, 161, 106))
    blocks = [owner, note]
    formulas._absorb_nested_equations(blocks)
    assert blocks == [owner, note]


def test_numbered_display_returns_offset_prose_but_keeps_its_own_colon():
    """只有偏离公式主体的引句或下一标题才退出，同行带冒号的数学成员保留。"""
    lead = row("常数 K：", 0, 60, 10, 38)
    operator = row("K =", 1, 82, 55, 80)
    suffix = row("其中：", 2, 82, 85, 110)
    tag = row("(3.2)", 3, 82, 260, 285)
    heading = row("2. 变化规律", 4, 106, 20, 86)
    items = [(line, line.bbox) for line in (lead, operator, suffix, tag, heading)]
    assert [line for line, _ in formulas._exclude_numbered_formula_prose_edges(items, tag, 10)] == [operator, suffix, tag]


def test_nested_piecewise_conditions_follow_the_correct_branch():
    """左右两式各自的末支条件和中间连词按原页顺序排列。"""
    left = block("equation", "f = ⎨1 for p\n0,\n⎩" + r"\tag{3}", (10, 40, 210, 96))
    right = block("equation", "g = 2 for q\n0,", (110, 40, 195, 96))
    blocks = [
        left,
        right,
        block("text", "otherwise.", (140, 80, 191, 90)),
        block("text", "and", (82, 60, 102, 75)),
        block("text", "otherwise,", (42, 80, 77, 90)),
    ]
    formulas._absorb_nested_equations(blocks)
    assert blocks == [left]
    assert left["content"] == "f = ⎨1 for p\n0, otherwise,\n⎩ and g = 2 for q\n0, otherwise." + r"\tag{3}"


def test_full_width_example_preserves_explicit_paragraph_boundary():
    """常规字号满行例题即使被排除为标题，也必须把已确认的例题段首传给导出。"""
    source = [
        ("Prior paragraph.", 30, 10),
        ("Example 2.7. Suppose values are independent", 60, 12.1),
        ("with common probability and", 77, 12.1),
        ("then use the following distribution.", 94, 10),
    ]
    lines = [row(text, i, y, 20, 310, height=h, native_typographic_scale=10) for i, (text, y, h) in enumerate(source)]
    pipeline._compact_prepared_lines(lines, (340, 310))
    lane = _TextLane(left=20, right=310, lines=[(line, line.bbox) for line in lines])
    _classify_paragraph_titles_in_lane(
        lane,
        _LaneBodyProfile(10, None, None, 4, {}),
        340,
        310,
        [],
        document_title_bottom=None,
        preserve_front_matter_boundaries=False,
        physical_gaps={},
        grid_title_suppressions=set(),
        document_body_profile=None,
        document_title_profile=None,
        page_index=2,
    )
    assert lines[1].semantic_type is None and lines[1].numbered_run_in_start


@pytest.mark.parametrize("trailing_factor", [True, False])
def test_stacked_split_preserves_complete_continuations(trailing_factor):
    """乘法续项只截到等式中段时不得拆分；已到行尾时仍可还原各自的完整分式。"""
    lines = []
    for y in (60, 90):
        lines.extend(
            [
                row("· z =", len(lines), y - 3, 29, 47, height=6),
                row("u", len(lines) + 1, y - 10, 52, 59, height=7),
                row("v", len(lines) + 2, y + 3, 52, 59, height=7),
                row("(1 + q)", len(lines) + 3, y - 4, 64 if trailing_factor else 130, 160, height=9),
            ]
        )
    groups = [{1, 2, 5, 6}, {0}, {3}, {4}, {7}]
    result = formulas._split_stacked_fraction_rows(
        [(line, line.bbox) for line in lines], groups, [({1, 2}, 60), ({5, 6}, 90)], 10, [], []
    )
    expected = groups if trailing_factor else [{0, 1, 2}, {4, 5, 6}, {3}, {7}]
    assert {frozenset(group) for group in result} == {frozenset(group) for group in expected}


@pytest.mark.parametrize("blocked", [True, False])
def test_piecewise_condition_cannot_enclose_another_branch_crop(monkeypatch, blocked):
    """条件扩框遇到已独立识别的上一支时，条件文字保留且不与另一张裁图重复。"""
    owner = dict(type="equation", bbox=(60, 92, 112, 127), content="f = {1,\n0,", _formula_members=[0, 1])
    upper = dict(type="equation", bbox=(128, 94, 195, 105), content="if x > 0", _formula_members=[2])
    condition = row("otherwise.", 3, 113, 129, 177)
    condition.ink_bbox = condition.bbox
    initial = [owner, upper] if blocked else [owner]

    def detect(lines, tables, size, **options):
        """控制检测阶段的两个独立候选，使断言直接覆盖真实条件认领路径。"""
        return ([], set()) if "drawing_lines" in options else (initial, {0, 1, 2})

    monkeypatch.setattr(formulas, "_recover_detached_display_components", detect)
    result, remaining = formulas._build_formula_like_blocks(
        [row("f =", 0, 101, 60, 86), row("0,", 1, 113, 95, 110), condition],
        [],
        (300, 220),
        piecewise_conditions={3: (0, 1, "0,")},
    )
    assert sum("otherwise." in b["content"] for b in result) == int(not blocked)
    assert (condition in remaining) is blocked
    if blocked:
        assert owner["bbox"][2] < upper["bbox"][0]


@pytest.mark.parametrize(("relation", "joins"), [("＝", True), ("+", False)])
def test_narrow_column_fraction_uses_aligned_equality(relation, joins):
    """窄栏中，紧邻分数线的等号允许按字号续接，普通加号仍受栏宽限制。"""
    rows = [
        row(relation, 0, 99, 50, 56, height=2),
        row("u", 1, 91, 64, 73, height=7),
        row("v", 2, 104, 64, 73, height=7),
    ]
    result = formulas._assemble_fraction_components(
        [(line, line.bbox) for line in rows],
        [[0], [1], [2]],
        [bar(63, 100, 74)],
        [],
        formulas.build_layout_evidence([], (220, 310)),
        10,
        [],
    )
    assert (sorted(map(sorted, result)) == [[0, 1, 2]]) is joins


@pytest.mark.parametrize(("gaps_have_ink", "prose"), [(True, False), (False, False), (True, True)])
def test_split_arithmetic_row_requires_printed_operators(gaps_have_ink, prose):
    """仅两个真实运算符能桥接三个片段，计算式裁图保留墨迹，带说明的同行保留文字。"""
    lines = [
        row(t, i, 100, left, right, split_from_row=True, visual_row_id=17, layout_glyph_ranges=glyph_index_ranges([i]))
        for i, (t, left, right) in enumerate(
            [
                ("R", 50, 57),
                ("2.3", 69, 81),
                ("4)0.5" + (" for the measured sample" if prose else ""), 93, 160),
            ]
        )
    ]
    blocks = []
    ink = [(59, 104, 65, 106), (84, 103, 90, 107)] if gaps_have_ink else [(59, 104, 65, 106)]
    remaining = formulas._restore_split_calculation_rows(lines, (310, 280), ink, blocks, [])
    if not gaps_have_ink:
        assert remaining == lines and not blocks
    elif prose:
        assert not blocks and len(remaining) == 1 and remaining[0].title_suppressed
        assert "for the measured sample" in remaining[0].text
        assert remaining[0].layout_glyph_ranges == glyph_index_ranges(range(3))
    else:
        assert not remaining and len(blocks) == 1
        assert blocks[0]["bbox"] == (50, 100, 160, 110) and block_glyphs(blocks[0]) == glyph_index_ranges(range(3))


@pytest.mark.parametrize(("has_rule", "numbered"), [(False, True), (True, True), (True, False)])
def test_inline_fraction_belongs_to_solution_sentence(has_rule, numbered):
    """真正的分数线将分子分母分给同行解题说明，上一行例题保持独立。"""
    lines = [
        row("Example 7.2. Evaluate the mean.", 0, 40, 20, 240, paragraph_terminal=True, numbered_run_in_lead=numbered),
        row("Given p =", 1, 58, 30, 80),
        row("1", 2, 53, 85, 90, height=6),
        row("6", 3, 65, 85, 90, height=6),
        row("for all possible outcomes.", 4, 58, 95, 200),
    ]
    source = formulas._restore_inline_fraction_sentences(lines, [bar(84, 63, 91)] if has_rule else [], (320, 240))
    assert source[0] is lines[0]
    if has_rule and numbered:
        assert len(source) == 2 and source[1].text == "Given p = 1/6 for all possible outcomes."
        assert source[1].bbox == (30, 53, 200, 71)
    else:
        assert source == lines


def test_context_group_cannot_step_over_appendix_example():
    """中间数学碎片也要遵守附录编号例题的段首，不得将其前后正文传递合并。"""
    lines = [
        row(t, i, y, 20, 150)
        for i, (t, y) in enumerate(
            [
                ("the proof above", 40),
                ("Example A.8. Let a value be given", 54),
                ("the new derivation", 68),
            ]
        )
    ]
    pipeline._compact_prepared_lines(lines, (200, 200))
    assert lines[1].numbered_run_in_lead
    blocks = [
        dict(
            type="text",
            content=line.text,
            bbox=line.bbox,
            _local_line_bboxes=[line.bbox],
            _line_heights=[10],
            _text_lines=[line],
            _paragraph_formula_context=True,
        )
        for line in lines
    ]
    output = _merge_paragraph_formula_context_blocks(blocks, (200, 200))
    assert [b["content"] for b in output] == [lines[0].text, lines[1].text + " " + lines[2].text]


def test_enclosed_radical_ink_has_one_owner_and_keeps_tag_last():
    """左根号细线与右定界符归还公式，正文和裁框外形状不被接入。"""
    owner = block("equation", r"u + v\tag{7}", (70, 90, 180, 105), 0, 1)
    owner.update(_tight_output_bbox=owner["bbox"], _formula_members=[0, 1])
    accent = row(
        "bar",
        2,
        92,
        90,
        100,
        height=1,
        paragraph_formula_context=True,
        ink_bbox=(90, 92, 100, 93),
        layout_glyph_ranges=glyph_index_ranges([2]),
    )
    outside = row("bar", 3, 113, 90, 100, height=1, paragraph_formula_context=True, ink_bbox=(90, 113, 100, 114))
    claimed = {0, 1}
    digit = row("3", 1, 94, 91, 98, height=7)
    formulas._claim_enclosed_math_accents([owner], [digit, accent, outside], claimed)
    assert claimed == set(owner["_formula_members"]) == {0, 1, 2}
    assert owner["content"] == r"u + v bar\tag{7}" and block_glyphs(owner) == glyph_index_ranges(range(3))


def test_quantum_inline_crop_leaves_the_adjacent_prose_outside():
    """真页中根号及定界符只属于公式，左边的引词没有把上段外框扩到公式上。"""
    from pathlib import Path
    from docvortex.analyzers.native import PdfModel
    from docvortex.analyzers.native.pdf.layout_risk import _block_text
    from docvortex.document.pdf import PDFDocument

    source = Path(__file__).parent / "unittest/pdfs/flash_layout/quantum_appendix_layout.pdf"
    with PDFDocument(str(source)) as pdf:
        blocks = PdfModel().predict(pdf)[1]
    (eq,) = [b for b in blocks if b["type"] == "equation" and b["bbox"][1] < 0.15]
    (lead,) = [b for b in blocks if _block_text(b).startswith("We use a pair")]
    (word,) = [b for b in blocks if _block_text(b) == "states"]
    assert lead["bbox"][3] <= eq["bbox"][1] and word["bbox"][2] <= eq["bbox"][0]
    assert eq["bbox"][2] >= 0.912
    assert all(_block_text(b).strip() not in {"ffiffiffi", "p Þ"} for b in blocks)


@pytest.mark.parametrize("comma_y", [97, 75])
def test_split_upper_condition_needs_its_own_branch_comma(comma_y):
    """上支在同一基线确有逗号才能整组接回，其他行的标点不能代替分支证据。"""
    owner = block("equation", "1/2 ,\n0,", (35, 92, 90, 125), 0, 1)
    owner["_formula_members"] = [0, 1]
    peer = block("equation", "if x > 0", (108, 92, 160, 103), 2)
    peer["_formula_members"] = [2]
    lower = row("otherwise.", 3, 112, 108, 148)
    comma = row(",", 1, comma_y, 86, 90, height=3)
    blocks = [owner, peer]
    claimed = formulas._claim_matching_branch_condition(owner, lower, "0,", blocks, [comma], (35, 92, 148, 125))
    assert claimed is (comma_y == 97)
    if claimed:
        assert blocks == [owner] and owner["content"] == "1/2 , if x > 0\n0,"
        assert owner["_formula_members"] == [0, 1, 2] and block_glyphs(owner) == glyph_index_ranges(range(3))
    else:
        assert blocks == [owner, peer] and owner["_formula_members"] == [0, 1]
