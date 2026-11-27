"""验证源行与表格、图片和公式碎片评分所需的物证及相近反例。"""

from types import SimpleNamespace

import pytest

from docvortex.analyzers.native.pdf.layout_fragment_risk import shattered_math_risk
from docvortex.analyzers.native.pdf.layout_grid_risk import unowned_grid_risk
from docvortex.analyzers.native.pdf.layout_image_risk import image_prose_absorption_risk
from docvortex.analyzers.native.pdf.layout_native_conflicts import nested_block_risk
from docvortex.analyzers.native.pdf.layout_overlap_risk import overlap_risk
from docvortex.analyzers.native.pdf.layout_risk_scoring import assess_layout_pages
from docvortex.analyzers.native.pdf.layout_table_integrity import table_row_integrity_risk


def _block(kind, box, text):
    """为独立交付块保留真实单行范围。"""
    return {"type": kind, "bbox": box, "content": text, "lines": [{"bbox": box}]}


def _line(x, y, value):
    """以 PDF 点描述一行等宽字符，保存用于重建表行的独立字框。"""
    chars = [{"char": ch, "bbox": (x + i, y, x + i + 1, y + 2)} for i, ch in enumerate(value)]
    return {"rotation": 0, "bbox": (x, y, x + len(value), y + 2), "spans": [{"chars": chars, "text": value}]}


@pytest.mark.parametrize("data_rows", [1, 3])
def test_row_collapse_requires_two_glued_numeric_columns(data_rows):
    """整张表压平和仅中间一行粘连都需要同一行两列的原值复核。"""
    first, second = ("123", "456") if data_rows == 1 else ("1.12.1", "4.15.1")
    body = f"<tr><td>{first}</td><td>{second}</td></tr>"
    markup = "<table><tr><th>A</th><th>B</th></tr>" + body + "<tr><td>正常</td></tr>" * (data_rows - 1) + "</table>"
    table = _block("table", (0.1, 0.1, 0.8, 0.6), markup)
    suffix = "" if data_rows == 1 else ".1"
    lines = [_line(x, 12 + 5 * i, f"{n + i}{suffix}") for i in range(7) for x, n in [(15, 1), (45, 4)]]
    assert table_row_integrity_risk([table], (100, 100), lines, None)[0] == 50
    for separated in ["4 5 6", "4<br>5<br>6", "ordinary wrapped prose", "999"]:
        clean = dict(table, content=markup.replace(second, separated))
        assert table_row_integrity_risk([clean], (100, 100), lines, None) is None
    assert table_row_integrity_risk([dict(table, angle=90)], (100, 100), lines, None) is None


@pytest.mark.parametrize(
    "label,ruled,expected",
    [
        ("合计", False, 30),
        ("Subtotal", False, 30),
        ("项目", True, 30),
        ("Note:", True, 0),
        ("资料来源：", True, 0),
        ("注：", False, 0),
    ],
)
def test_missing_summary_requires_unowned_non_note_row(label, ruled, expected):
    """表宽横线或汇总标签可证明漏行；单元已交付给任意角色时均保护。"""
    table = _block("table", (0.1, 0.1, 0.8, 0.5), "<table/>")
    lines = [_line(14, 51, label), _line(60, 51, "100")]
    geom = SimpleNamespace(drawing_lines=[SimpleNamespace(orientation="horizontal", bbox=(10, 54, 80, 54))] if ruled else [])
    result = table_row_integrity_risk([table], (100, 100), lines, geom)
    assert (result[0] if result else 0) == expected
    for kind in ("caption", "footnote", "text", "image"):
        assert table_row_integrity_risk([table, _block(kind, (0.1, 0.50, 0.8, 0.54), label)], (100, 100), lines, geom) is None


@pytest.mark.parametrize("rectangles", [True, False])
def test_grid_needs_intersections_and_unowned_ink(rectangles):
    """有格内文字的实线网格和闭合单元可独立作证，空格、单框和已有表图均受保护。"""
    xs, ys = (10, 40, 72), (20, 35, 50, 65)
    cells = [(x, y, r, b) for x, r in zip(xs, xs[1:]) for y, b in zip(ys, ys[1:])]
    rails = [SimpleNamespace(orientation="horizontal", bbox=(10, y, 72, y)) for y in ys]
    rails.extend(SimpleNamespace(orientation="vertical", bbox=(x, 20, x, 65)) for x in xs)
    paths = [SimpleNamespace(stroke_visible=True, rectangle_bboxes=cells)]
    g = SimpleNamespace(drawing_lines=[] if rectangles else rails, path_infos=paths if rectangles else [])
    blocks = [
        _block("text", ((x + 2) / 100, (y + 2) / 100, (r - 2) / 100, (b - 2) / 100), "grid value") for x, y, r, b in cells
    ]
    assert unowned_grid_risk(blocks, (100, 100), g)
    assert not unowned_grid_risk([], (100, 100), g)
    assert not unowned_grid_risk(blocks, (100, 100), SimpleNamespace(drawing_lines=rails[:4], path_infos=[]))
    for kind in ("image", "chart", "table"):
        assert not unowned_grid_risk([*blocks, _block(kind, (0.1, 0.2, 0.72, 0.65), "")], (100, 100), g)


def test_math_shards_require_local_math_and_disrupted_layout():
    """交错公式与干净释义列、远距算式、图表内公式具有不同的归属。"""
    shards = [
        _block("text", (x, y, x + 0.035, y + 0.012), v)
        for x, y, v in ((0.2, 0.30, "α"), (0.26, 0.30, "="), (0.32, 0.30, "∑"), (0.32, 0.32, "2"), (0.37, 0.30, "x"))
    ]
    assert shattered_math_risk(shards)
    assert not shattered_math_risk(shards[:4])
    assert not shattered_math_risk([dict(b, content="term") for b in shards])
    assert not shattered_math_risk([dict(b, type="equation") for b in shards])
    for kind in ("table", "image", "chart", "code"):
        assert not shattered_math_risk([*shards, _block(kind, (0.18, 0.25, 0.42, 0.38), "")])
    glossary = [
        _block("text", (x, 0.2 + i * 0.025, x + w, 0.213 + i * 0.025), v)
        for i in range(6)
        for x, w, v in ((0.1, 0.04, "α"), (0.2, 0.26, "Definition of the variable"))
    ]
    assert not shattered_math_risk(glossary)


@pytest.mark.parametrize("dy,expected", [(0, True), (-0.22, False), (0.5, False)])
def test_body_footnote_participates_in_both_collisions(dy, expected):
    """顶端和底端的脚注不参与碰撞，正文区脚注可作为嵌套父块和重叠文字。"""
    note = _block("page_footnote", (0.1, 0.3 + dy, 0.7, 0.45 + dy), "A full paragraph of text")
    note["lines"] = [{"bbox": (0.1, y + dy, 0.7, y + 0.02 + dy)} for y in (0.31, 0.35, 0.39)]
    child = _block("paragraph_title", (0.2, 0.35 + dy, 0.35, 0.37 + dy), "title")
    assert bool(nested_block_risk([note, child])) == expected
    assert bool(overlap_risk([note, child])) == expected


def test_image_owns_prose_run_or_duplicates_separate_delivery():
    """长句和交付段落分别验证吞并、重复；声明归属、普通图例和背景排除。"""
    image = _block("image", (0.1, 0.1, 0.85, 0.85), "")
    rows = [
        dict(_line(15, y, "The adjacent discussion describes the measurements in detail."), bbox=(15, y, 72, y + 2))
        for y in (25, 28, 31)
    ]
    assert image_prose_absorption_risk([image], (100, 100), lambda: rows)[0] == 35
    assert not image_prose_absorption_risk([image], (100, 100), lambda: rows[:2])
    assert not image_prose_absorption_risk([image], (100, 100), lambda: [_line(15, y, "Boston") for y in (25, 28, 31)])
    owners = [
        _block("text", (0.14, y, 0.73, y + 0.04), "This delivered paragraph has several complete sentences. " * 2)
        for y in (0.24, 0.4, 0.6)
    ]
    assert image_prose_absorption_risk([image, *owners], (100, 100), lambda: rows)[0] == 30
    assert not image_prose_absorption_risk([image, dict(owners[0], bbox=(0.1, 0.2, 0.8, 0.4))], (100, 100), lambda: rows)
    declared = [dict(b, _native_annotation_parent_bbox=image["bbox"]) for b in owners]
    assert not image_prose_absorption_risk([image, *declared], (100, 100), lambda: [])
    assert not image_prose_absorption_risk([dict(image, bbox=(0, 0, 1, 1)), *owners], (100, 100), lambda: rows)


@pytest.mark.parametrize("role", ["header", "footer"])
def test_only_high_precision_margins_are_scored(role):
    """页边文字须叠入表或公式，或位于两个有真实行框的同栏正文之间。"""
    note = _block(role, (0.1, 0.4, 0.5, 0.42), "continued")
    above = _block("text", (0.1, 0.38, 0.75, 0.40), "First paragraph")
    below = _block("text", (0.1, 0.42, 0.75, 0.44), "Second paragraph")
    for kind in ("table", "equation"):
        assert (
            assess_layout_pages([[note, _block(kind, (0.09, 0.39, 0.6, 0.43), "")]])[0].domain_points["container_integrity"]
            == 25
        )
    assert assess_layout_pages([[above, note, below]])[0].domain_points["grouping_and_order"] == 25
    assert all(
        a.confidence == 1
        for a in assess_layout_pages([[note, below], [above, note], [note, _block("code", note["bbox"], "code")]])
    )


def test_short_prose_run_needs_adjacent_clipped_delivery():
    """两行独占正文还需要紧接被同一图框截断的段落。"""
    image = _block("image", (0.10, 0.2, 0.83, 0.82), "beginning of the next sentence")
    clipped = _block("text", (0.10, 0.17, 0.68, 0.22), "The paragraph continues across the picture")
    rows = [dict(_line(10, y, "and continues on the following printed line"), bbox=(10, y, 67, y + 2)) for y in (23, 26)]
    assert image_prose_absorption_risk([image, clipped], (100, 100), lambda: rows)[0] == 35
    assert not image_prose_absorption_risk([image], (100, 100), lambda: rows)


def test_long_numeric_cells_on_single_baselines_are_not_glued():
    """完整数值在同一源行已出现时，不从其他相邻行借用两段短数字。"""
    table = _block("table", (0.1, 0.1, 0.8, 0.6), "<table><tr><td>12</td><td>45</td></tr><tr><td>data</td></tr></table>")
    lines = [
        _line(x, 14 + 5 * i, text)
        for i, values in enumerate([("1", "4"), ("2", "5"), ("12", "45"), ("3", "6")])
        for x, text in zip((15, 50), values)
    ]
    assert not table_row_integrity_risk([table], (100, 100), lines, None)


def test_two_math_signs_need_three_stacked_atoms():
    """仅有两个显著数学符号时，同基线的数字串不足，独立堆叠的分子分母才成立。"""
    terms = [
        _block("text", (x, 0.30, x + 0.03, 0.312), v)
        for x, v in ((0.2, "="), (0.24, "α"), (0.28, "2"), (0.32, "3"), (0.36, "4"))
    ]
    assert not shattered_math_risk(terms)
    lower = [_block("text", (x, 0.315, x + 0.03, 0.327), "6") for x in (0.28, 0.32, 0.36)]
    assert shattered_math_risk(terms + lower)


@pytest.mark.parametrize(
    "ending,next_line,expected",
    [
        ("continued", "in the following section", True),
        ("continued.", "in the following section", False),
        ("continued", "A new section starts", False),
    ],
)
def test_clipped_sentence_requires_exact_unowned_continuation(ending, next_line, expected):
    """正文末行须在图边被截断，下一行必须对齐、未被交付且与图内投影一致。"""
    text = _block("text", (0.1, 0.10, 0.5, 0.24), "The experiment " + ending)
    text["lines"] = [{"bbox": (0.1, 0.20, 0.5, 0.24)}]
    image = _block("image", (0.08, 0.23, 0.70, 0.72), next_line)
    line = dict(_line(10, 25, next_line), bbox=(10, 25, 32, 29))
    risk = image_prose_absorption_risk([image, text], (100, 100), lambda: [line])
    assert (risk[0] if risk else 0) == (35 if expected else 0)
    owner = _block("text", (0.10, 0.25, 0.32, 0.29), next_line)
    assert not image_prose_absorption_risk([image, text, owner], (100, 100), lambda: [line])
    assert not image_prose_absorption_risk([dict(image, content="different text"), text], (100, 100), lambda: [line])


@pytest.mark.parametrize(
    "pair,expected", [(("12.08", "10.65"), True), (("12", "15"), False), (("1", "2"), False), (("12", "12"), False)]
)
def test_one_missing_html_row_requires_two_exact_measurement_pairs(pair, expected):
    """仅少一行时，两列都须粘连相邻基线上的不同测量值，分隔符可以否决拼接。"""
    markup = "<table><tr><td>0.85100.8765</td><td>" + "".join(pair) + "</td></tr><tr><td>other</td></tr></table>"
    table = _block("table", (0.1, 0.1, 0.8, 0.6), markup)
    values = [("0.8510", pair[0]), ("0.8765", pair[1]), ("99", "98")]
    lines = [_line(x, 14 + 6 * i, value) for i, row in enumerate(values) for x, value in zip((15, 55), row)]
    risk = table_row_integrity_risk([table], (100, 100), lines, None)
    assert (risk[0] if risk else 0) == (50 if expected else 0)
    assert not table_row_integrity_risk([dict(table, content=markup.replace("00.8", "0 0.8"))], (100, 100), lines, None)


def test_skip_grid_risk_avoids_vector_read_only_when_explicit():
    """网格摘要独立于冲突摘要，显式跳过时不应读取矢量。"""
    from unittest.mock import Mock
    from docvortex.analyzers.native.pdf.layout_risk_scoring import score_layout_pages

    read_vector = Mock(return_value=((100, 100), SimpleNamespace(drawing_lines=[], path_infos=[])))
    blocks = [_block("text", (0.1, y, 0.8, y + 0.05), "ordinary paragraph") for y in (0.1, 0.3)]
    for score in (assess_layout_pages, score_layout_pages):
        score([blocks], vector_geometry=read_vector, skip_vector_conflict={0}, skip_grid_risk={0})
        assert read_vector.call_count == 0
        score([blocks], vector_geometry=read_vector, skip_vector_conflict={0})
        read_vector.assert_called_once_with(0)
        read_vector.reset_mock()


@pytest.mark.parametrize(
    "first,second",
    [
        (("29,256.", "7,059.9"), ("66", "4")),
        (("10,258", "+15"), (".9", "0.5%")),
        (("12,", "17."), ("34,56", "9.8")),
        (("12.45", "98.76"), ("6", "5")),
    ],
)
def test_two_line_amounts_do_not_prove_collapsed_rows(first, second):
    """窄列换行保留一个金额，或在标点处断开，不能凭两条基线判为吞行。"""
    cells = "".join(f"<td>{a}{b}</td>" for a, b in zip(first, second))
    table = _block("table", (0.1, 0.1, 0.8, 0.6), f"<table><tr>{cells}</tr><tr><td>other</td></tr></table>")
    lines = [
        _line(x, 14 + 6 * i, value)
        for i, row in enumerate([first, second, ("30", "40"), ("50", "60")])
        for x, value in zip((15, 50), row)
    ]
    assert table_row_integrity_risk([table], (100, 100), lines, None) is None


@pytest.mark.parametrize(
    "role,top,expected", [("footer", 0.945, False), ("footer", 0.897, True), ("header", 0.078, True), ("header", 0.045, False)]
)
def test_marginal_intrusion_body_band_keeps_edge_overlap(role, top, expected):
    """版权栏内的相邻行不触发正文侵入，靠边的表格或公式仍可独立证明重叠。"""
    box = (0.3, top, 0.68, top + 0.010)
    margin = _block(role, box, "Publication information")
    above = _block("text", (0.29, top - 0.013, 0.70, top - 0.002), "Publication")
    below = _block("text", (0.29, top + 0.012, 0.70, top + 0.023), "Copyright and DOI")
    assessment = assess_layout_pages([[above, margin, below]])[0]
    assert assessment.confidence == (0.75 if expected else 1.0)
    for kind in ("equation", "table"):
        assert assess_layout_pages([[margin, _block(kind, box, "")]])[0].domain_points["container_integrity"] == 25


@pytest.mark.parametrize("left,height,expected", [(0.12, 0.018, 0.75), (0.25, 0.018, 1.0), (0.12, 0.009, 1.0)])
def test_cropped_body_at_bottom_requires_matching_column_and_line_height(left, height, expected):
    """紧裁试题可排到纸边，须由版心内相同栏缘和行高证明；小号或偏移行不能作证。"""
    body = _block("text", (left, 0.5, 0.7, 0.5 + height), "Earlier body paragraph")
    above = _block("text", (0.12, 0.923, 0.7, 0.941), "End of the previous question")
    margin = _block("footer", (0.12, 0.945, 0.55, 0.963), "Which answer is correct?")
    below = _block("text", (0.12, 0.968, 0.7, 0.986), "First possible answer")
    assert assess_layout_pages([[body, above, margin, below]])[0].confidence == expected


def test_ambiguous_integers_need_independent_three_line_evidence():
    """两列纯整数不能证明合行，同一 HTML 行的两组三行原值可以独立作证。"""
    row = "<tr><td>1099</td><td>217326</td><td>1,0001,5002,500</td><td>2,17032,22534,395</td></tr>"
    markup = f"<table><tr><th>测量</th></tr>{row}<tr><td>other</td></tr></table>"
    table = _block("table", (0.05, 0.1, 0.98, 0.65), markup)
    values = [
        ("10", "217", "1,000", "2,170"),
        ("99", "326", "1,500", "32,225"),
        ("7", "8", "2,500", "34,395"),
        ("11", "12", "13", "14"),
        ("15", "16", "17", "18"),
    ]
    lines = [_line(x, 14 + i * 6, value) for i, items in enumerate(values) for x, value in zip((10, 29, 48, 73), items)]
    assert table_row_integrity_risk([table], (100, 100), lines, None)[0] == 50
    clean = dict(table, content=markup.replace("32,22534,395", "32,225 34,395"))
    assert table_row_integrity_risk([clean], (100, 100), lines, None) is None


def test_table_note_above_separate_page_number_is_still_in_body_band():
    """表注末行下方还有独立页码时，页面底部的多行表注仍在版心内。"""
    above = _block("text", (0.09, 0.906, 0.91, 0.918), "Supplementary table")
    margin = _block("footer", (0.09, 0.920, 0.91, 0.953), "Continued description")
    below = _block("text", (0.09, 0.954, 0.32, 0.965), "End of description")
    number = _block("page_number", (0.45, 0.978, 0.50, 0.988), "117")
    assert assess_layout_pages([[above, margin, below, number]])[0].confidence == 0.75


@pytest.mark.parametrize(
    "values,points",
    [
        ([("570±210", "84.67"), ("(540±220)", "(+0.57)")], 0),
        ([("9,666", "8,012"), ("2.42%", "3.29%")], 0),
        ([("0.8510", "12.08"), ("0.8765", "10.65")], 50),
        ([("570±210", "84.67"), ("(540±220)", "(+0.57)"), ("610±80", "88.20")], 50),
    ],
)
def test_paired_subvalues_only_exempt_two_baselines(values, points):
    """两行括号附值或计数占比保留；普通双行测量与夹有附值的三行粘连仍扣五十分。"""
    cells = "".join(f"<td>{''.join(column)}</td>" for column in zip(*values))
    markup = f"<table><tr><th>A</th><th>B</th></tr><tr>{cells}</tr></table>"
    table = _block("table", (0.1, 0.1, 0.8, 0.6), markup)
    lines = [
        _line(x, 14 + 6 * i, value)
        for i, row in enumerate([("A", "B"), *values, ("End", "Note")])
        for x, value in zip((15, 50), row)
    ]
    risk = table_row_integrity_risk([table], (100, 100), lines, None)
    assert (risk[0] if risk else 0) == points
