"""显示公式的物理行、分数线、页边角色和源字形归属回归。"""

import pytest

from docvortex.analyzers.native.pdf import auxiliary_text as margins
from docvortex.analyzers.native.pdf import formulas
from docvortex.analyzers.native.pdf.layout_diagnostics import block_glyphs, glyph_index_ranges
from docvortex.analyzers.native.pdf.models import _AxisLine, _PageSource, _PreparedPage
from test_pdf_batch2_boundaries import glyph, row


@pytest.mark.parametrize("marker", ["(1)", "(1.13)", "(2.4b)", "(A.1)", "(3.29)", "(17)", "（1）", "(i)", "(*)", "( A.1 )", "( 2. 1 )", "（２\U00100001 １）"])
def test_equation_number_requires_separation(marker):
    """独立编号和空白分隔的编号均可识别，直接紧接函数名的参数不可识别。"""
    assert formulas._standalone_formula_number_marker(marker) == marker
    assert formulas._split_trailing_formula_number("u = v  " + marker) == ("u = v", marker)
    assert formulas._split_trailing_formula_number("P" + marker) is None


@pytest.mark.parametrize("text", ["P({tails} ∩ F)", "P(M)", "P(H)", "P(A)", "f(1)", "f(x)", "P(A|B)", "x = (a + b)"])
def test_function_arguments_preserve_formula_text(text):
    """序列化前后完整保留函数参数以及括号内的数学运算。"""
    line = row(text, 0, 100)
    block = formulas._formula_members_to_block([(line, line.bbox)], (400, 500), 0, anchor_source_index=0)
    assert block["content"] == text


@pytest.mark.parametrize("prefix", ["……", "....", "·", "—", "x = y  ……"])
def test_dotted_leader_retains_marker_and_prefix(prefix):
    """紧接编号的引导点归属前缀，分隔符和编号均保留原字符。"""
    assert formulas._split_trailing_formula_number(prefix + "（C.23）") == (prefix, "（C.23）")


@pytest.mark.parametrize("marker", ["(M)", "(H)", "(A)", "( 1 + 2 )"])
def test_standalone_variables_are_not_numbers(marker):
    """独立变量和运算子式不应获得公式序号角色。"""
    assert formulas._split_trailing_formula_number(marker) is None


def bar(left, y, right):
    """构造一条有宽度的水平分数线或页眉分隔线。"""
    return _AxisLine((left, y - 0.1, right, y + 0.1), 0.2, "horizontal")


@pytest.mark.parametrize("prepared", [False, True])
def test_sequential_margin_digits_on_fraction_bars(prepared):
    """页码序列和分数数字序列同时存在，只有真实页码可获边缘角色。"""
    pages = []
    for i in range(3):
        lines = [row(str(71 + i), 0, 8, 22, 34), row(str(1 + i), 1, 80, 185, 192), row("xy", 2, 96, 183, 194)]
        rules = [bar(182, 93, 195)]
        pages.append(_PreparedPage((400, 800), lines, [], rules, []) if prepared else _PageSource((400, 800), lines, [], rules))
    if prepared:
        margins._classify_repeated_page_marginals(pages)
    else:
        margins._classify_raw_page_marginals(pages)
    for page in pages:
        folio, digit, _ = page.remaining_lines if prepared else page.lines
        assert folio.semantic_type == "page_number"
        assert digit.semantic_type is None


def test_strong_folio_track_wins_before_header_expansion():
    """同一页边出现两条轨迹时保留连续长链，分隔线下的内侧数字不能扩张页眉。"""
    pages = []
    for i in range(5):
        lines = [row(str(32 + i), 0, 8, 25, 37, semantic_type="page_number"), row("running head", 1, 8, 60, 145)]
        if 1 <= i <= 2:
            lines += [
                row(str(i), 2, 68, 230, 235, semantic_type="page_number"),
                row("a + b" if i == 1 else "x / y", 3, 50, 100, 142),
            ]
        pages.append(_PreparedPage((400, 600), lines, [], [bar(40, 31, 353)], []))
    margins._classify_repeated_page_marginals(pages)
    margins._classify_page_number_outer_companions(pages)
    assert [line.semantic_type for line in pages[1].remaining_lines] == ["page_number", "header", None, None]


def test_fraction_composite_claims_operator_and_preserves_neighbouring_row():
    """分子、分母先由分数线绑定，再接左侧等号；下一主行和宽间隙外的式子保持独立。"""
    lines = [
        row("P(X) =", 0, 98, 60, 103),
        row("4", 1, 90, 109, 115, height=7),
        row("7", 2, 108, 109, 115, height=7),
        row("z =", 3, 128, 60, 103),
        row("q =", 4, 98, 145, 170),
    ]
    items = [(line, line.bbox) for line in lines]
    layout = formulas.build_layout_evidence([], (480, 600))
    groups = formulas._assemble_fraction_components(items, [[i] for i in range(5)], [bar(108, 102, 116)], [], layout, 9, [])
    assert {frozenset(g) for g in groups} == {frozenset((0, 1, 2)), frozenset((3,)), frozenset((4,))}


@pytest.mark.parametrize("case", ["inline", "display", "tag", "connective", "barrier"])
def test_inline_release_uses_physical_lines_and_preserves_members(case):
    """仅同栏同基线的真实正文可认领小公式，编号、连接词、隔行和容器保持独立。"""
    member = row("x=y", 10, 100, 220, 246, layout_glyph_ranges=glyph_index_ranges([42]))
    host = row(
        "and" if case == "connective" else "The value is given by",
        11,
        86 if case == "display" else 100,
        96,
        215,
        layout_glyph_ranges=glyph_index_ranges([33]),
    )
    body = [row("Full lines establish the column width", i, y, 40, 370) for i, y in enumerate((60, 140, 160))]
    blocks = [{"content": r"x=y\tag{1}" if case == "tag" else "x=y", "bbox": member.bbox, "_formula_members": [10]}]
    restored = formulas._release_inline_equations(
        blocks, [member, host, *body], {10}, [(216, 97, 219, 114)] if case == "barrier" else [], (420, 500), []
    )
    if case == "inline":
        assert not blocks and len(restored) == 1
        assert restored[0].semantic_type is None
        assert restored[0].text.endswith("x=y") and restored[0].text.startswith(host.text)
        assert restored[0].layout_glyph_ranges == glyph_index_ranges([33, 42])
    else:
        assert len(blocks) == 1 and restored == []


@pytest.mark.parametrize("case", ["merge", "gutter_gap", "numbered", "item", "stacked", "table", "prose", "enclosed_title", "margin"])
def test_display_reconciliation_vetoes(case):
    """同带小间隙可合并，栅格、双编号、题项、叠行、实物和正文均阻断认领。"""
    body = [row("There are several words on each physical line.", i, y, 30, 410) for i, y in enumerate((40, 60, 160))]
    blocks = [{"type": "text", "bbox": line.bbox, "content": line.text, "_text_lines": [line]} for line in body]
    a = {
        "type": "equation",
        "bbox": (32 if case == "margin" else 99, 98, 229, 111),
        "content": "x + y =",
        "_layout_glyph_ranges": glyph_index_ranges([3]),
    }
    b = {
        "type": "equation",
        "bbox": (251 if case == "gutter_gap" else 235, 101, 338, 115),
        "content": "u + v",
        "_layout_glyph_ranges": glyph_index_ranges([5]),
    }
    if case == "numbered":
        a["content"] += r"\tag{2}"
        b["content"] += r"\tag{3}"
    elif case == "item":
        b["content"] = "(b) u + v"
    elif case == "stacked":
        b["bbox"] = (110, 108, 249, 121)
    elif case == "table":
        blocks.append({"type": "table", "bbox": (230, 100, 234, 110)})
    elif case == "enclosed_title":
        blocks.append({"type": "paragraph_title", "bbox": (229, 99, 234, 110), "content": "subheading"})
    elif case == "prose":
        prose = row("A separate sentence appears here.", 16, 100, 35, 95)
        blocks.append({"type": "text", "bbox": prose.bbox, "content": prose.text, "_text_lines": [prose]})
    blocks.extend((a, b))
    formulas.reconcile_display_peers(blocks, [a, b], (440, 500), [])
    equations = [block for block in blocks if block["type"] == "equation"]
    if case == "merge":
        assert len(equations) == 1 and equations[0]["content"] == "x + y = u + v"
        assert equations[0]["_tight_output_bbox"] == (99, 98, 338, 115)
        assert block_glyphs(equations[0]) == glyph_index_ranges([3, 5])
    else:
        assert equations == [a, b]


def test_cross_row_glyph_assigned_to_fraction_on_its_own_baseline():
    """混入上一行积分 run 的数字按真实墨迹回到下一行，三个输出框和诊断成员互斥。"""
    lines, rules = [], []
    for i in range(3):
        y = 80 + 32 * i
        cs = [glyph("=", i, 100, y + 1, 3), glyph("u", 10 + i, 110, y + 2, 9)]
        lines.append(row("=u", i, y - 5, 100, 115, chars=cs))
        rules.append(bar(132, y, 140))
        if i != 1:
            lines.append(row("5", 20 + i, y - 12, 133, 139, chars=[glyph("5", 20 + i, 133, y - 7, 7)]))
        lines.append(row("7", 30 + i, y + 3, 133, 139, chars=[glyph("7", 30 + i, 133, y + 7, 7)]))
    tall = glyph("∫", 50, 120, 82, 23)
    misplaced = glyph("1", 51, 133, 104, 7)
    lines.append(row("1 ∫", 50, 66, 120, 139, height=43, chars=[misplaced, tall]))
    blocks, remaining = formulas.recover_aligned_derivation_rows(lines, rules, [], (380, 500), diagnostics=True)
    assert not remaining and len(blocks) == 3
    assert [block_glyphs(b) for b in blocks] == [
        glyph_index_ranges(ids) for ids in ((0, 10, 20, 30, 50), (1, 11, 31, 51), (2, 12, 22, 32))
    ]
    assert all(a["bbox"][3] < b["bbox"][1] for a, b in zip(blocks, blocks[1:]))


@pytest.mark.parametrize("offset, released", [(0, True), (35, False)])
def test_flush_wrap_requires_column_edge_and_preserves_fraction_order(offset, released):
    """紧接满行正文且左缘对齐的单个分式才回填，并按分子、分母、主行的次序书写。"""
    host = row("The remaining value can be written as x =", 0, 80, 30, 350)
    body = [host, *(row("These are full width body lines.", i, 40 + 12 * i, 30, 350) for i in (1, 2, 3))]
    x = 30 + offset
    members = [
        row("3", 10, 94, x, x + 5, height=6),
        row("8", 11, 102, x, x + 5, height=6),
        row("· 4 = 1.5", 12, 97, x + 9, x + 55),
    ]
    bounds = (x, 94, x + 55, 108)
    blocks = [{"type": "equation", "bbox": bounds, "content": "3 8 · 4 = 1.5", "_formula_members": [10, 11, 12]}]
    restored = formulas._release_inline_equations(blocks, body + members, {10, 11, 12}, [], (400, 600), [bar(x, 101, x + 6)])
    assert bool(restored) == released
    if released:
        assert not blocks
        assert restored[0].semantic_type is None
        assert restored[0].text.split() == ["3/8", "·", "4", "=", "1.5"]


@pytest.mark.parametrize("boxed", [False, True])
def test_below_rule_number_cannot_expand_into_body(boxed):
    """普通分隔线下的遗留页码没有扩张权，独立装饰框内仅保留与页码同行的刊头。"""
    number = row("19", 2, 61, 326, 340, semantic_type="page_number")
    header = row("publication", 0, 18, 50, 100, semantic_type="header")
    between = row("x + y", 1, 46, 80, 120)
    peer = row("Section", 3, 61, 120, 220)
    rules = [bar(25, 44, 370)]
    if boxed:
        rules.extend([bar(25, 79, 370), _AxisLine((369, 44, 370, 79), 1, "vertical")])
    page = _PreparedPage((400, 600), [number, header, between, peer], [], rules, [])
    margins._classify_page_number_outer_companions([page])
    assert number.semantic_type == "page_number" and between.semantic_type is None
    assert peer.semantic_type == ("header" if boxed else None)


@pytest.mark.parametrize("horizontal", [True, False])
def test_fraction_union_leaves_independent_ink_outside(horizontal):
    """分别在水平连接和分数线上下合并时阻止新框吞入夹缝中的独立字形。"""
    if horizontal:
        lines = [row("x =", 0, 92, 50, 85), row("y =", 1, 96, 92, 108), row("k", 2, 103, 88, 90, height=2)]
        rules = []
    else:
        lines = [row("x", 0, 90, 50, 90, height=8), row("y", 1, 103, 70, 90, height=8), row("k", 2, 104, 52, 60, height=5)]
        rules = [bar(70, 101, 90)]
    groups = [[0], [1], [2]]
    layout = formulas.build_layout_evidence([], (480, 600))
    actual = formulas._assemble_fraction_components([(line, line.bbox) for line in lines], groups, rules, [], layout, 10, [])
    assert all(not {0, 1}.issubset(group) for group in actual)


@pytest.mark.parametrize("inside", [True, False])
def test_whole_replacement_checks_unrelated_output_boxes(monkeypatch, inside):
    """完整分量只在新增边界没有覆盖第三个裁图时替换原分量。"""
    a = {"type": "equation", "content": "a", "bbox": (10, 20, 25, 30), "_formula_members": [0]}
    y = 23 if inside else 36
    other = {"type": "equation", "content": "k", "bbox": (33, y, 39, y + 4), "_formula_members": [1]}
    whole = {"type": "equation", "content": "a+b", "bbox": (10, 20, 55, 30), "_formula_members": [0, 2]}

    def components(lines, tables, size, **options):
        """提供两轮检测各自的候选裁图以检查实际替换路径。"""
        return ([whole], {0, 2}) if "drawing_lines" in options else ([a, other], {0, 1})

    monkeypatch.setattr(formulas, "_recover_detached_display_components", components)
    result, _ = formulas._build_formula_like_blocks([], [], (480, 600))
    assert {block["content"] for block in result} == ({"a", "k"} if inside else {"a+b", "k"})


@pytest.mark.parametrize("last_text, expected", [("≈", True), ("to obtain x", False)])
def test_two_ruled_fractions_need_a_continuous_math_row(last_text, expected):
    """同基线上的两个分式可形成独立算式，带未结束的正文短语时保留自然阅读顺序。"""
    lines = [
        row("The answer is given by x =", 0, 98, 60, 155),
        row("a", 1, 90, 160, 166, height=7),
        row("2", 2, 104, 160, 166, height=7),
        row("=", 3, 99, 171, 176, height=5),
        row("b", 4, 90, 182, 188, height=7),
        row("3", 5, 104, 182, 188, height=7),
        row(last_text, 6, 98, 193, 220),
    ]
    blocks, claimed = [], set()
    formulas._recover_fraction_chains(lines, blocks, claimed, [bar(159, 101, 167), bar(181, 101, 189)], [], (480, 600))
    assert len(blocks) == int(expected)
    assert claimed == (set(range(7)) if expected else set())


def test_chained_fraction_groups_check_the_entire_joined_box():
    """第三次连接不能跨过早先分量一侧的独立上标，即使最后两个局部框都避开了它。"""
    lines = [
        row("x =", 0, 100, 50, 70, height=12),
        row("+ y", 1, 96, 75, 93, height=12),
        row("+ z", 2, 91, 99, 121, height=12),
        row("k", 3, 92, 54, 60, height=3),
    ]
    items = [(line, line.bbox) for line in lines]
    layout = formulas.build_layout_evidence([], (480, 600))
    groups = formulas._assemble_fraction_components(items, [[i] for i in range(4)], [], [], layout, 10, [])
    assert any(set(group) == {0, 1} for group in groups)
    assert all(not {0, 1, 2}.issubset(group) for group in groups)


def test_overbar_between_wide_equations_does_not_merge_rows():
    """短顶线下方紧贴整行公式时，两端大幅超出的上下长公式不能被误当分子和分母合并。"""
    lines = [
        row("sin(a - b) = QT = PS - PR", 0, 100, 80, 360, height=10),
        row("cos(a - b) = OS + ST = OS + RQ", 1, 116, 80, 380, height=10),
    ]
    items = [(line, line.bbox) for line in lines]
    layout = formulas.build_layout_evidence([], (500, 600))
    groups = formulas._assemble_fraction_components(items, [[0], [1]], [bar(170, 115, 184)], [], layout, 10, [])
    assert sorted(groups) == [[0], [1]]


def test_wide_tagged_formula_member_rejects_substantial_prose():
    """含单个等号的近满栏说明句不能凭右缘编号进入宽公式主体，纯英文标识算式仍保留。"""
    anchor = row("（13. 6）", 0, 100, 396, 428, height=12)
    anchor.style_scale_repaired = True
    prose = row("常用标准物（δ = 0）为：有机溶剂中用四甲基硅烷", 1, 120, 30, 405, height=12)
    formula = row("a + b = c + d + e + f + g", 2, 100, 30, 405, height=12)
    named = row("GPTScore=∑t wtlogP(pt|p<t,T(d,a,S))", 3, 100, 30, 405, height=12)
    assert not formulas._is_wide_tagged_formula_member(anchor, prose, prose.bbox, 420.0)
    assert formulas._is_wide_tagged_formula_member(anchor, formula, formula.bbox, 420.0)
    assert formulas._is_wide_tagged_formula_member(anchor, named, named.bbox, 420.0)
