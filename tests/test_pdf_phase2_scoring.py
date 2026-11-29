"""验证第二轮伪置信度校准及相邻的干净版式。"""

from itertools import pairwise

import pytest

from docvortex.analyzers.native.pdf.layout_fragment_risk import shattered_math_risk
from docvortex.analyzers.native.pdf.layout_native_conflicts import nested_block_risk
from docvortex.analyzers.native.pdf.layout_overlap_risk import overlap_risk
from docvortex.analyzers.native.pdf.layout_risk_scoring import assess_layout_pages
from docvortex.document.pdf.native_contracts import PDFPageVectorGeometry, PDFPathInfo


def _block(kind, box, text="", lines=()):
    """构造归一化独立块，按需提供实际行框。"""
    return {"type": kind, "bbox": box, "content": text, "lines": [{"bbox": b} for b in lines]}


def _paragraph(top=0.20, rows=4, width=0.60):
    """在已知行距的正文中留下可容纳独立碎片的行间空白。"""
    lines = [(0.10, top + i * 0.03, 0.10 + width, top + i * 0.03 + 0.012) for i in range(rows)]
    return _block("text", (*lines[0][:2], *lines[-1][2:]), "Continuous paragraph with multiple lines.", lines)


@pytest.mark.parametrize("numerator,denominator", [("𝐶₂₈𝐶₁₄", "𝐶₃"), ("𝜃₁", "π"), ("Δ", "λ")])
def test_unicode_stacked_math_requires_local_structure(numerator, denominator):
    """兼容字形、带下标的连乘和希腊原子都能为两个相邻分式提供堆叠证据。"""
    boxes = [
        (0.21, 0.30, 0.25, 0.312),
        (0.21, 0.317, 0.25, 0.33),
        (0.28, 0.30, 0.31, 0.312),
        (0.28, 0.317, 0.31, 0.33),
        (0.25, 0.312, 0.27, 0.322),
        (0.17, 0.31, 0.20, 0.322),
    ]
    shards = [_block("text", box, t) for box, t in zip(boxes, (numerator, denominator, "23", "47", "＝", "P＝"), strict=True)]
    assert shattered_math_risk(shards)
    assert not shattered_math_risk([*shards, _block("table", (0.15, 0.29, 0.32, 0.34))])
    assert not shattered_math_risk([dict(b, content="ordinary") for b in shards])


def test_unicode_glossary_and_flat_index_labels_remain_clean():
    """独立释义列和单行编号即使采用数学字体也不构成破碎公式。"""
    terms = [
        _block("text", (x, 0.3 + i * 0.027, x + w, 0.314 + i * 0.027), t)
        for i, atom in enumerate(("𝛼", "𝛽", "𝜃", "𝜎", "𝜋"))
        for x, w, t in ((0.2, 0.025, atom), (0.28, 0.24, "Definition of this quantity"))
    ]
    assert shattered_math_risk(terms) is None
    flat = [
        _block("text", (x, 0.3, x + 0.03, 0.315), t)
        for x, t in zip((0.12, 0.17, 0.22, 0.27, 0.32), ("𝐶₂", "𝐶₃", "=", "12", "45"), strict=True)
    ]
    assert shattered_math_risk(flat) is None


@pytest.mark.parametrize("role,points", [("equation", 15), ("paragraph_title", 8), ("text", 0), ("list", 0)])
def test_partial_penetration_respects_child_role_and_corridor(role, points):
    """六成侵入的公式和小标题计分；绕排正文以及真实栏外边注保持正常。"""
    parent = _paragraph()
    child = _block(role, (0.3, 0.18, 0.40, 0.23), "Local heading")
    risk = nested_block_risk([parent, child])
    assert (risk[0] if risk else 0) == points
    narrow = _paragraph(width=0.12)
    narrow["bbox"] = parent["bbox"]
    assert nested_block_risk([narrow, child]) is None
    assert nested_block_risk([_paragraph(rows=2), child]) is None


def test_partial_equation_in_gap_before_line_number_remains_clean():
    """一个远端编号不能把短正文列与编号之间的整条空白认作走廊。"""
    parent = _paragraph(width=0.17)
    parent["bbox"] = (0.1, 0.2, 0.83, 0.302)
    parent["lines"].append({"bbox": (0.8, 0.29, 0.83, 0.302)})
    detached = _block("equation", (0.36, 0.278, 0.55, 0.316))
    assert nested_block_risk([parent, detached]) is None


def test_independent_parent_collisions_accumulate_once_and_cap():
    """不同父段的独立侵入相加，同一对又有行框碰撞时只算一次。"""
    blocks = []
    for top in (0.12, 0.29, 0.46, 0.63, 0.80):
        blocks.extend([_paragraph(top), _block("equation", (0.3, top - 0.02, 0.47, top + 0.03))])
    for count, expected in ((1, 15), (2, 30), (5, 60)):
        assert assess_layout_pages([blocks[: 2 * count]])[0].domain_points["spatial_collision"] == expected


@pytest.mark.parametrize("rows,width,expected", [(7, 0.30, 15), (4, 0.30, 9), (7, 0.12, 9)])
def test_wide_display_in_long_parent_keeps_full_weight(rows, width, expected):
    """显示式宽度和正文规模共同决定能否采用单个小公式折扣。"""
    parent = _paragraph(rows=rows)
    eq = _block("equation", (0.22, 0.24, 0.22 + width, 0.255))
    assert nested_block_risk([parent, eq])[0] == expected


def test_nested_slivers_in_whitespace_and_collision_with_ink():
    """行间小碎片与实压父行的短字分开计分，多个碎片与公式只累计一次。"""
    parent = _paragraph()
    sliver = _block("paragraph_title", (0.14, 0.214, 0.169, 0.224), "j=2")
    second = _block("text", (0.33, 0.244, 0.354, 0.254), "±k")
    eq = _block("equation", (0.38, 0.22, 0.59, 0.265))
    assert nested_block_risk([parent, sliver, second, eq])[0] == 23
    assert nested_block_risk([parent, sliver])[0] == 4
    assert nested_block_risk([parent, dict(sliver, bbox=(0.14, 0.201, 0.169, 0.211))])[0] == 8
    assert nested_block_risk([parent, dict(sliver, content="long marker")])[0] == 8


def test_small_subscripts_in_separate_paragraphs_keep_local_severity():
    """多个段落各自掉出少量上下标时，只按最重的一段扣分。"""
    blocks = []
    for top in (0.2, 0.6):
        blocks.append(_paragraph(top))
        for x in (0.2, 0.4):
            blocks.append(_block("paragraph_title", (x, top, x + 0.01, top + 0.01), "2"))
    assert nested_block_risk(blocks)[0] == 16


def test_independent_moderate_equation_collisions_escalate_gently():
    """第二处中等交叠轻度加分，不能把孤立的小片段直接升级为严重冲突。"""
    outer = _block("equation", (0.1, 0.1, 0.6, 0.2))
    small = _block("equation", (0.2, 0.15, 0.22, 0.16))
    a = _block("equation", (0.2, 0.5, 0.4, 0.56))
    b = _block("equation", (0.31, 0.5, 0.51, 0.56))
    assert assess_layout_pages([[small, outer, a, b]])[0].domain_points["fragmentation"] == 24


@pytest.mark.parametrize("offset,expected", [(0.16, 0), (0.15, 12), (0.12, 18), (0.11, 20), (0.09, 60)])
def test_equation_overlap_severity(offset, expected):
    """独立公式以小框覆盖率渐进扣分，重度碰撞沿用原来的六十分。"""
    a = _block("equation", (0, 0.3, 0.2, 0.34))
    b = _block("equation", (offset, 0.3, offset + 0.2, 0.34))
    assert assess_layout_pages([[a, b]])[0].domain_points["fragmentation"] == expected


def test_equation_hairline_tiny_inset_and_later_severe_pair():
    """边线轻触不扣分，单个微小裁片较轻，后续大碰撞不能被早期弱证据遮住。"""
    outer = _block("equation", (0.1, 0.1, 0.6, 0.2))
    tiny = _block("equation", (0.2, 0.15, 0.22, 0.16))
    hairline = _block("equation", (0.12, 0.199, 0.22, 0.2015))
    a = _block("equation", (0.2, 0.5, 0.4, 0.56))
    b = _block("equation", (0.21, 0.51, 0.41, 0.57))
    assert assess_layout_pages([[outer, hairline]])[0].confidence == 1
    assert assess_layout_pages([[outer, tiny]])[0].confidence == 0.78
    assert assess_layout_pages([[outer, tiny, a, b]])[0].confidence == 0.40


def test_overlapping_titles_need_content_independence_and_line_support():
    """大小标题的行墨迹须相撞；空内容、显式归属和仅外框相交均不扣分。"""
    box = (0.1, 0.1, 0.6, 0.22)
    a = _block("doc_title", box, "Heading", [(0.1, 0.10, 0.6, 0.13)])
    b = _block("paragraph_title", box, "Second", [(0.2, 0.10, 0.45, 0.13)])
    assert overlap_risk([a, b])[0] == 6
    assert overlap_risk([a, dict(b, content="")]) is None
    assert overlap_risk([a, dict(b, _native_annotation_parent_bbox=box)]) is None
    assert overlap_risk([a, dict(b, lines=[{"bbox": (0.2, 0.17, 0.45, 0.2)}])]) is None
    repeated = [dict(b, bbox=(x, 0.10, x + 0.04, 0.13), lines=[]) for x in (0.13, 0.22, 0.31, 0.40)]
    assert overlap_risk([a, *repeated])[0] == 12


def _bond_drawing(rows=3):
    """创建多行带独立标记的短斜线链，矢量使用 PDF 点坐标。"""
    size = (500, 700)
    blocks, paths = [], []
    for n in range(rows):
        y = 130 + n * 24
        for left, right in pairwise((100, 109, 118, 127, 136)):
            paths.append(PDFPathInfo((left, y, right, y + 7), 2, False, True, 0, len(paths)))
        for x, text in ((76, "R"), (141, "NH₂")):
            blocks.append(_block("text", (x / 500, y / 700, (x + 10) / 500, (y + 9) / 700), text))
    return blocks, size, paths


@pytest.mark.parametrize("owner", [None, "image", "chart", "table", "equation"])
def test_unowned_repeated_drawing_with_labels_has_gentle_penalty(owner):
    """只有缺少载体的多组图线与短标签同时出现时，碎裂域增加十二分。"""
    blocks, size, paths = _bond_drawing()
    if owner:
        blocks.append(_block(owner, (0.11, 0.16, 0.33, 0.31)))
    result = assess_layout_pages([blocks], vector_geometry=lambda i: (size, PDFPageVectorGeometry((), tuple(paths))))[0]
    assert result.confidence == (1 if owner else 0.88)


@pytest.mark.parametrize("case", ["single", "rules", "frames", "arrows", "distant", "few_labels"])
def test_unrelated_drawings_and_labels_remain_clean(case):
    """孤立锯齿、横线、矩形装饰、箭头以及相隔较远的标签不能确立归属缺失。"""
    from dataclasses import replace

    blocks, size, paths = _bond_drawing(1 if case == "single" else 3)
    if case == "rules":
        paths = [replace(p, bbox=(*p.bbox[:3], p.bbox[1] + 0.4)) for p in paths]
    if case == "frames":
        paths = [replace(p, rectangle_bboxes=(p.bbox,), segment_count=5) for p in paths]
    if case == "arrows":
        paths = [replace(p, fill_visible=True, segment_count=3) for p in paths]
    if case == "distant":
        blocks = [dict(b, bbox=(0.8, b["bbox"][1], 0.84, b["bbox"][3])) for b in blocks]
    if case == "few_labels":
        blocks = blocks[:3]
    assert assess_layout_pages([blocks], vector_geometry=lambda i: (size, PDFPageVectorGeometry((), paths)))[0].confidence == 1
