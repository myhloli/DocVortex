"""核对局部排版证据的正反例及实际成员归属。"""

from types import SimpleNamespace

import pytest

from docvortex.analyzers.native.pdf import formulas, tagged
from docvortex.analyzers.native.pdf.layout_overlap_risk import shattered_display_bands
from docvortex.analyzers.native.pdf.layout_risk_scoring import assess_layout_pages
from docvortex.analyzers.native.pdf.line_layout import _inflated_lane_pitch, _local_inflated_pitch
from docvortex.analyzers.native.pdf.models import _LaneBodyProfile, _TextLane
from docvortex.analyzers.native.pdf.pipeline import _compact_prepared_lines
from docvortex.analyzers.native.pdf.native_text import terminal_triangle_rows, replace_terminal_rows
from docvortex.analyzers.native.pdf.title_analysis.lane_titles import _two_line_numbered_lead
from docvortex.analyzers.native.pdf.title_analysis.page_titles import _caption_continuation_sources
from test_pdf_batch2_boundaries import glyph, row


@pytest.mark.parametrize("defect", ["none", "short", "source", "visual", "height", "pitch"])
def test_local_inflated_run(defect):
    """混排行距须有至少四条连续同高度原始行支持。"""
    lines = [
        row("sample", i, y, height=13, baseline=y + 9, visual_row_id=i) for i, y in enumerate([0, 10, 20, 30, 65, 91, 125, 153])
    ]
    if defect == "short":
        lines.pop(3)
    elif defect == "source":
        lines[3].source_index += 1
    elif defect == "visual":
        lines[3].visual_row_id += 1
    elif defect == "height":
        lines[3].effective_height = 12
    elif defect == "pitch":
        lines[3].baseline += 2
    lane = _TextLane(10, 170, [(line, line.bbox) for line in lines])
    assert _inflated_lane_pitch(lane) is None
    assert _local_inflated_pitch(lane, lines[1], lines[2]) == (10 if defect == "none" else None)


def test_physical_table_body_and_open_side():
    """同基线多列只算一行，证据充足时仍须经过闭合黑框验证。"""
    cells = [
        SimpleNamespace(chars=[glyph("a", i, x, y, 5)]) for i, (x, y) in enumerate([(12, 6), (45, 20), (15, 20.2), (20, 36)])
    ]
    assert tagged._physical_table_body(cells[:3]) is None
    body = tagged._physical_table_body(cells)
    assert body == (15, 16.5, 50, 37.5)
    horizontal = [(11, y, 59, y + 1) for y in (10, 28, 40)]
    vertical = [(x, 11, x + 1, 40) for x in (10, 36, 59)]
    rules = [
        SimpleNamespace(bbox=b, orientation=axis)
        for axis, boxes in (("vertical", vertical), ("horizontal", horizontal))
        for b in boxes
    ]
    black = SimpleNamespace(fill_visible=True, fill_rgba=(0, 0, 0, 255), rectangle_bboxes=horizontal + vertical)
    bounds = (12, 2.5, 50, 37.5)
    assert tagged._closed_table_frame(bounds, body, [], rules, [black]) == (10, 2.5, 60, 41)
    assert tagged._closed_table_frame(bounds, body, [], rules[1:], [black]) == bounds
    assert tagged._closed_table_frame(bounds, body, [(53, 20, 55, 25)], rules, [black]) == bounds


@pytest.mark.parametrize(
    "case", ["prose", "short", "left", "graphic", "equation", "intervening", "different_row", "off_margin"]
)
def test_terminal_marker_ownership(case):
    """只接到同一行的正文，单词尾行需要上一行正文栏缘支持。"""
    intro = row("The preceding sentence fills the column", 0, 10, 11, 170, baseline=17)
    host = row(
        "tail." if case == "short" else "there are several outcomes.",
        1,
        23,
        10,
        95,
        baseline=30,
        visual_row_id=1,
        chars=[glyph("a", 1, 12, 30, 8)],
    )
    marker = row("▲", 2, 23, 162, 170, 7, visual_row_id=1, chars=[glyph("▲", 2, 162, 30, 7)])
    lines = [intro, host, marker]
    if case == "equation":
        host.text = "P(X) = 1."
    elif case == "left":
        marker.bbox = (2, 23, 9, 30)
    elif case == "intervening":
        lines.append(row("=", 3, 23, 110, 119, visual_row_id=1))
    elif case == "different_row":
        marker.visual_row_id = 2
    elif case == "off_margin":
        marker.bbox = (195, 23, 202, 30)
    rows = terminal_triangle_rows(lines, [(120, 22, 180, 32)] if case == "graphic" else [], (200, 250))
    result = replace_terminal_rows(lines, rows)
    if case in {"prose", "short"}:
        assert host.text[-1] == "." and result[0] is intro and len(result) == 2
        host = result[1]
        assert host.text.endswith(" ▲")
        assert host.paragraph_terminal and formulas._detached_math_line_has_prose(host)
        assert [c["char_idx"] for c in host.chars] == [1, 2]
        assert host.bbox == host.ink_bbox == (10, 23, 170, 33)
    else:
        assert result == lines and "▲" not in host.text


@pytest.mark.parametrize(
    "case", ["bands", "no_title", "one_band", "number", "prose", "gutter", "separated", "gap", "vertical", "one_equation"]
)
def test_shattered_display_domain(case):
    """只有含孤立数学标题的两组同栏横向碎片计分，正文栏沟和孤立编号均能否决。"""
    blocks = []
    for y in (0.20, 0.30):
        for kind, left, right, value in [
            ("equation", 0.32, 0.393, ""),
            ("equation", 0.407, 0.46, ""),
            ("paragraph_title", 0.47, 0.485, "="),
        ]:
            blocks.append(dict(type=kind, bbox=[left, y, right, y + 0.016], content=value))
    if case == "no_title":
        blocks[2]["type"] = blocks[5]["type"] = "text"
    elif case == "one_band":
        blocks = blocks[:3]
    elif case in {"number", "prose"}:
        blocks[2]["content"] = blocks[5]["content"] = "(3.2)" if case == "number" else "data = 1"
    elif case == "gutter":
        blocks.extend(
            dict(type="text", bbox=box, content="Ordinary column text.")
            for box in [[0.17, 0.20, 0.39, 0.36], [0.41, 0.21, 0.66, 0.37]]
        )
    elif case == "separated":
        for block in blocks[3:]:
            block["bbox"][1] += 0.4
            block["bbox"][3] += 0.4
    elif case == "gap":
        blocks[0]["bbox"][2] -= 0.02
    elif case == "vertical":
        blocks[0]["bbox"][1] -= 0.009
        blocks[0]["bbox"][3] -= 0.009
    elif case == "one_equation":
        blocks[0]["type"] = "text"
    assert shattered_display_bands(blocks) == (case == "bands")
    if case == "bands":
        score = assess_layout_pages([blocks])[0]
        assert score.domain_points["fragmentation"] == 20 and score.confidence == 0.8
        assert any("横向碎裂" in reason for reason in score.reasons)


@pytest.mark.parametrize("case", ["caption", "terminal", "scale", "distance", "heading", "no_visual", "misaligned"])
def test_short_caption_continuation(case):
    """图旁同字号、正常节奏的续句免于标题提升。"""
    first = row(
        "Fig. 9. A drawing of the",
        0,
        60,
        75,
        175,
        baseline=67,
        visual_row_id=1,
        native_typographic_scale=10,
        caption_start=True,
    )
    tail = row("two regions.", 1, 72, 75, 125, baseline=79, visual_row_id=2, native_typographic_scale=10)
    if case == "terminal":
        first.text += " region."
    if case == "scale":
        tail.native_typographic_scale = 12
    if case == "distance":
        tail.baseline += 12
    if case == "heading":
        tail.text = "Results"
    if case == "misaligned":
        tail.bbox = (90, 72, 140, 82)
    protected = _caption_continuation_sources([first, tail], [] if case == "no_visual" else [(10, 54, 69, 100)])
    assert protected == ({0, 1} if case == "caption" else set())


@pytest.mark.parametrize("case", ["pair", "label", "short", "scale", "source", "pitch", "third", "no_witness"])
def test_numbered_pair(case):
    """两行引导语须有独立的栏内正文行距，原有三行路径及独立标签不进入。"""
    lines = [
        row("The independent preceding body row", i, i * 13, baseline=i * 13 + 8, visual_row_id=i, native_typographic_scale=10)
        for i in range(6)
    ]
    lead, tail = lines[-2:]
    lead.text = "Remark 3.4. Consider the distribution of this sum"
    lead.numbered_run_in_lead = True
    tail.text = "when the events overlap."
    tail.bbox = (10, 65, 82, 75)
    if case == "label":
        lead.text = "Definition 2 (some mathematical term)"
    if case == "short":
        lead.bbox = (10, 52, 120, 62)
    if case == "scale":
        tail.native_typographic_scale = 9
    if case == "source":
        tail.source_index += 1
    if case == "pitch":
        tail.baseline += 3
    if case == "third":
        lines.append(row("under broad assumptions.", 6, 78, baseline=86, visual_row_id=6, native_typographic_scale=10))
    if case == "no_witness":
        lines = lines[2:]
    _compact_prepared_lines(lines, (200, 250))
    rows = [(line, line.bbox) for line in lines]
    assert _two_line_numbered_lead(rows, lines.index(lead), 160, _LaneBodyProfile(10, None, None, 2, {})) == (case == "pair")


@pytest.mark.parametrize("case", ["split", "tight", "lowercase", "unfinished", "indented", "unstable"])
def test_tagged_pitch_split(case):
    """同 P 内双倍行距、同左缘及句界须同时成立，并逐段保留富文本和原字形。"""
    texts = ["We study", "the case.", "Only then", "it works."]
    ys = [20, 30, 50, 60]
    if case == "tight":
        ys = [20, 30, 47, 57]
    if case == "lowercase":
        texts[2] = "only then"
    if case == "unfinished":
        texts[1] = "the case"
    if case == "unstable":
        ys[-1] += 5
    lines = []
    members = []
    idx = 0
    for i, (t, y) in enumerate(zip(texts, ys)):
        x = 22 if i == 2 and case == "indented" else 10
        chars = []
        for v in t:
            chars.append(glyph(v, idx, x, y, 8))
            idx += 1
        members.append(SimpleNamespace(chars=tuple(chars)))
        lines.append(SimpleNamespace(box=(x, y - 6, 80, y + 2), text=t, baseline=y, em=10))
    content = [
        dict(type="text", content=" ".join(texts[:2]) + " "),
        dict(type="text", content=" ".join(texts[2:]), styles=["italic"]),
    ]
    parts = tagged._paragraph_pitch_groups(lines, content, members)
    assert bool(parts) == (case == "split")
    if parts:
        assert [p[0][0]["content"] for p in parts] == ["We study the case.", "Only then it works."]
        assert parts[1][0][0]["styles"] == ["italic"] and parts[0][1] + parts[1][1] == members


@pytest.mark.parametrize("case", ["note", "no_ref", "flat", "full_width", "table_edge", "above", "wrong_ref", "intervening"])
def test_bottom_note_corroboration(case):
    """脚注必须同时具备短分隔线、升高的小号首标和正文中的同号上标。"""

    def stream(values):
        """构造带真实基线和字高证据的成员流。"""
        chars = []
        for i, (value, x, y, size) in enumerate(values):
            c = glyph(value, i, x, y, size)
            c["loose_bbox"] = c["bbox"]
            chars.append(c)
        return [SimpleNamespace(chars=chars)]

    note_chars = stream([("4", 10, 82, 6), ("T", 15, 86, 10)])
    ref_chars = stream([("X", 30, 30, 10), ("5" if case == "wrong_ref" else "4", 35, 26, 6)])
    if case == "flat":
        note_chars[0].chars[0]["origin"] = (10, 86)
    note = dict(
        type="text",
        content=[dict(type="text", content="4 Text")],
        bbox=[0.1, 0.79 if case != "above" else 0.69, 0.9, 0.90],
        _pdf_structure=dict(node_id="note"),
    )
    ref = dict(
        type="text", content=[dict(type="text", content="X4")], bbox=[0.2, 0.2, 0.6, 0.35], _pdf_structure=dict(node_id="ref")
    )
    rules = [SimpleNamespace(orientation="horizontal", bbox=(10, 76, 95 if case == "full_width" else 40, 77))]
    if case == "table_edge":
        rules.append(SimpleNamespace(orientation="vertical", bbox=(10, 55, 11, 77)))
    assembler = SimpleNamespace(
        collect_layout_diagnostics=False,
        page=SimpleNamespace(size=(100, 100)),
        roles={"note": "P", "ref": "P"},
        members={"note": note_chars, "ref": ref_chars},
        table_geometry=lambda: (rules, []),
    )
    blocks = [note] if case == "no_ref" else [note, ref]
    if case == "intervening":
        blocks.append(dict(type="image", bbox=[0.15, 0.772, 0.36, 0.779]))
    tagged._PageAssembler.promote_bottom_notes(assembler, blocks)
    assert (note["type"] == "page_footnote") == (case == "note")


@pytest.mark.parametrize("case", ["suffix", "separate_comma", "clause", "barrier", "gap", "tag", "intervening", "no_operator"])
def test_domain_suffix_members(case):
    """公式中的逗号条件可由两个源行组成，正文、编号及图形屏障不可跨越。"""
    core = row("x / y", 0, 30, 20, 70)
    parts = [row(", u ∈ S", 1, 30, 72, 99)]
    if case == "separate_comma":
        parts = [row(",", 1, 30, 72, 74), row("u ∈ S", 2, 30, 85, 101)]
    if case == "clause":
        parts[0].text = ", where x = y"
    if case == "gap":
        parts[0].bbox = (86, 30, 120, 40)
    if case == "no_operator":
        parts[0].text = ", u"
    block = dict(type="equation", content=core.text, bbox=core.bbox, _formula_members=[0])
    if case == "tag":
        block["content"] += r"\tag{1}"
    claimed = {0}
    lines = [core, *parts]
    if case == "intervening":
        lines.append(row("(2)", 5, 31, 70, 72))
    formulas._attach_formula_domain_suffixes(
        [block], lines, claimed, [(71, 29, 74, 41)] if case == "barrier" else [], (180, 120)
    )
    if case in {"suffix", "separate_comma"}:
        assert claimed == set(range(len(lines))) == set(block["_formula_members"])
        assert block["content"].endswith(", u ∈ S") and block["bbox"][2] == parts[-1].bbox[2]
    else:
        assert claimed == {0}


@pytest.mark.parametrize("case", ["superset", "equal", "foreign", "double_tag"])
def test_enclosing_equation_members(case):
    """同一编号的严格扩集可以补成员，等集、异号及外部成员仍保留旧裁图。"""
    box = (50, 50, 145, 77)
    band = dict(bbox=box, _formula_members=[7, 8, 9], content=r"x(y)\tag{4}")
    enclosing = dict(bbox=(50.5, 50.5, 144.5, 76.5), _formula_members=[7, 9], content=r"x\tag{4}")
    child = dict(bbox=(70, 60, 76, 68), _formula_members=[8], content="y")
    if case == "equal":
        enclosing["_formula_members"].append(8)
    if case == "foreign":
        child["_formula_members"].append(10)
    if case == "double_tag":
        child["content"] += r"\tag{5}"
    assert formulas._keep_enclosing_formula(band, box, [enclosing, child]) == (case != "superset")


def test_terminal_marker_with_inline_script_and_punctuation():
    """源行被上标拆开时保留三个文字片段及末尾标点；非正文起头的同形显示式保持独立。"""
    intro = row("Several measurements share this bound", 0, 10, 10, 170, baseline=17)
    for prefix, expected in (("the answer is", True), ("P(A | B) =", False)):
        host = row(prefix, 1, 23, 10, 80, baseline=30, visual_row_id=1, chars=[glyph("x", 1, 10, 30, 8)])
        power = row("2", 2, 22, 80, 85, 6, visual_row_id=2, chars=[glyph("2", 2, 80, 26, 6)])
        tail = row(".", 3, 27, 85, 88, 4, visual_row_id=3, chars=[glyph(".", 3, 85, 30, 4)])
        marker = row("▲", 4, 23, 162, 170, 7, visual_row_id=3, chars=[glyph("▲", 4, 162, 30, 7)])
        lines = [intro, host, power, tail, marker]
        result = replace_terminal_rows(lines, terminal_triangle_rows(lines, [], (200, 250)))
        if expected:
            assert len(result) == 2 and result[1].text.endswith("2. ▲")
            assert [c["char_idx"] for c in result[1].chars] == [1, 2, 3, 4]
        else:
            assert result == [intro, host, power, tail, marker]


def test_terminal_prose_cannot_flatten_stacked_domain_fraction():
    """同列数字被分数线隔开时保留上下成员，避免把二分之一误写成二十一。"""
    intro = row("An independent line of ordinary prose", 0, 6, 10, 180, baseline=14)
    first = row("the result is", 1, 22, 10, 80, baseline=29, visual_row_id=1, chars=[glyph("x", 1, 10, 29, 8)])
    numerator = row("1", 2, 22, 81, 86, 6, visual_row_id=2, chars=[glyph("1", 2, 81, 25, 5)])
    denominator = row("2.", 3, 28, 81, 89, 6, visual_row_id=3, chars=[glyph("2", 3, 81, 32, 5)])
    marker = row("▲", 4, 22, 172, 180, 8, visual_row_id=3, chars=[glyph("▲", 4, 172, 29, 8)])
    lines = [intro, first, numerator, denominator, marker]
    rule = SimpleNamespace(orientation="horizontal", bbox=(80, 27, 87, 27.4))
    assert not terminal_triangle_rows(lines, [], (200, 260), [rule])


def test_release_terminal_keeps_display_component_and_other_lane():
    """锚点与正文退出后保留一个完整双行公式，并且不改动另一栏的裁图。"""
    first = row("x + y", 11, 20, 22, 81)
    second = row("= z", 12, 34, 25, 67)
    tail = row("This ends the proof.", 13, 60, 10, 82)
    marker = row("▲", 14, 60, 140, 148)
    merged = row("This ends the proof. ▲", 13, 60, 10, 148)
    untouched = dict(type="equation", bbox=(160, 20, 210, 40), _formula_members=[41], content="u/v")
    blocks = [
        dict(type="equation", bbox=(10, 20, 148, 70), _formula_members=[11, 12, 13, 14], content="x + y = z"),
        untouched,
    ]
    claimed = {11, 12, 13, 14, 41}
    result = formulas._release_terminal_rows(
        {frozenset((13, 14)): merged}, [first, second, tail, marker], blocks, claimed, [], (220, 200)
    )
    assert result == [merged] and untouched in blocks and len(blocks) == 2
    display = next(b for b in blocks if b is not untouched)
    assert display["_formula_members"] == [11, 12] and display["bbox"] == (22, 20, 81, 44)
    assert "proof" not in display["content"]


@pytest.mark.parametrize("case", ["collision", "one_header", "folio", "nearby", "running_title", "tag"])
def test_fragmented_integral_with_marginal_glyphs(case):
    """两个数学页眉与被包含的数学正文需要同时存在；正常页眉、页码和编号均不足以回退。"""
    from docvortex.analyzers.native.pdf.layout_overlap_risk import fragmented_marginal_equation

    blocks = [
        dict(type="equation", bbox=[0.2, 0.14, 0.6, 0.22], content=""),
        dict(type="header", bbox=[0.24, 0.12, 0.28, 0.17], content="∫ 3"),
        dict(type="header", bbox=[0.42, 0.12, 0.46, 0.17], content="∫ 8"),
        dict(type="text", bbox=[0.3, 0.18, 0.38, 0.20], content="4 · 200"),
    ]
    if case == "one_header":
        blocks.pop(1)
    elif case == "folio":
        blocks[1]["type"] = "page_number"
    elif case == "nearby":
        blocks[3]["bbox"] = [0.3, 0.23, 0.38, 0.25]
    elif case == "running_title":
        blocks[1]["content"] = "Chapter 3"
    elif case == "tag":
        blocks[3]["content"] = "(4.2)"
    assert fragmented_marginal_equation(blocks) == (case == "collision")
    if case == "collision":
        score = assess_layout_pages([blocks])[0]
        assert score.domain_points["fragmentation"] == 20 and score.confidence <= 0.8


@pytest.mark.parametrize("foreign", [False, True])
def test_coincident_display_requires_contiguous_source_members(foreign):
    """起点相同的相邻数学片段可重组，源序中夹有外部成员时保持原裁图。"""
    lines = [row(str(n), n, 20 + n * 2, 27, 32 + n) for n in range(6)]
    small = dict(type="equation", content="x²", _formula_members=[0, 1, 2], _tight_output_bbox=(22, 24, 40, 42))
    large = dict(type="equation", content="x+y", _formula_members=[3, 4, 6 if foreign else 5], _tight_output_bbox=(22, 24, 89, 66))
    blocks = [small, large]
    formulas._join_coincident_display_fragments(blocks, lines, (200, 240))
    if foreign:
        assert blocks == [small, large]
    else:
        assert len(blocks) == 1 and sorted(blocks[0]["_formula_members"]) == list(range(6))


@pytest.mark.parametrize("case", ["continuous", "period", "indent", "intervening", "large_gap", "regular_text"])
def test_promoted_terminal_line_continues_unfinished_paragraph(case):
    """只有相邻、同栏且确属未完句的假标题才接回上一段。"""
    from docvortex.analyzers.native.pdf.pipeline import _terminal_sentence_predecessor

    prior = row("The conclusion follows", 6, 24, 10, 160, baseline=31)
    tail = row("from the assumptions.", 7, 39, 10, 90, baseline=46)
    marker = row("▲", 8, 39, 153, 160)
    host = row("from the assumptions. ▲", 7, 39, 10, 160, baseline=46)
    if case == "indent":
        host.bbox = (35, 39, 160, 49)
    if case == "large_gap":
        host.baseline += 12
    if case == "intervening":
        prior.source_index -= 1
    blocks = [
        dict(type="text", bbox=prior.bbox, content=prior.text + ("." if case == "period" else ""), _text_lines=[prior]),
        dict(type="text" if case == "regular_text" else "paragraph_title", bbox=tail.bbox, _text_lines=[tail]),
        dict(type="text", bbox=marker.bbox, _text_lines=[marker]),
    ]
    assert _terminal_sentence_predecessor(blocks, [1, 2], {7, 8}, host) == (0 if case == "continuous" else None)
