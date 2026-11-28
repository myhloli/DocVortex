"""核对分段公式、图顶分子、结构标点与叠印去重的源成员约束。"""

import pytest

from _tagged_pdf_fixtures import TaggedPdfBuilder
from docvortex.analyzers.native import PdfModel
from docvortex.analyzers.native.pdf.formulas import _piecewise_condition_members
from docvortex.analyzers.native.pdf.layout_risk import _block_text
from docvortex.analyzers.native.pdf.models import _AxisLine, _LineItem
from docvortex.document.pdf import PDFDocument


def _line(index, text, bbox, height=10):
    """给出源索引和实际行高，便于独立改变位置和字号。"""
    return _LineItem(text, bbox, 0, index, em_height=height, effective_height=height, ink_bbox=bbox)


@pytest.mark.parametrize("word", ["otherwise", "else", "if", "for", "where"])
def test_piecewise_word_requires_delimiter_column_and_matching_branch_baseline(word):
    """条件词只在高括号内与分支逗号同基线时建立归属。"""
    brace = _line(1, "{", (10, 20, 15, 60))
    brace.chars = [dict(char="{", tight_bbox=brace.bbox)]
    branch = _line(2, "n,", (16, 39, 25, 49))
    branch.chars = [dict(char="n", origin=(16, 47)), dict(char=",", origin=(23, 47))]
    first = _line(3, "if x < 0", (33, 23, 80, 33))
    condition = _line(4, word, (33, 39, 66, 49))
    condition.chars = [dict(char=word[0], origin=(33, 47))]
    items = [brace, branch, first, condition]
    assert _piecewise_condition_members(items) == {4: (1, 2, "n,")}
    branch.chars[-1]["origin"] = (23, 50)
    assert _piecewise_condition_members(items) is None
    branch.chars[-1]["origin"] = (23, 47)
    brace.chars[0]["tight_bbox"] = (10, 30, 15, 43)
    assert _piecewise_condition_members(items) is None


@pytest.mark.parametrize(("dy", "attached"), [(0, True), (6, False)])
def test_tagged_trailing_period_preserves_independent_paragraph(dy, attached):
    """同基线的无标记句号接到前一 P，另一基线的句号及后一 P 各自独立。"""
    pdf = TaggedPdfBuilder()
    first = pdf.node("P", [pdf.text("ABC")])
    pdf.commands[0].extend(f"BT /F1 12 Tf 45 {350 + dy} Td (.) Tj ET\n".encode())
    second = pdf.node("P", [pdf.text("Second paragraph", y=321)])
    with PDFDocument(pdf.finish([first, second])) as doc:
        blocks = PdfModel().predict(doc)[0]
    tagged = [_block_text(b).strip() for b in blocks if b.get("_pdf_structure")]
    assert tagged == ["ABC." if attached else "ABC", "Second paragraph"]
    assert sum(_block_text(b).count(".") for b in blocks) == 1


def test_only_split_han_tail_reclaims_verified_repaint_layers():
    """叠印首笔须有同一源行的汉字尾词和相同的后继字证据；标点尾与移位字保留。"""
    from docvortex.analyzers.native.pdf.native_text import _deduplicate_overprinted_neighbors

    run = _line(0, "田 田", (10, 10, 20, 20))
    tail = _line(1, "字", (80, 10, 90, 20))
    run.split_from_row = True
    run.visual_row_id = tail.visual_row_id = 5
    repeated = [
        dict(char="田", char_idx=index, source_indices=(index,), font={"size": -13}, tight_bbox=(x, 10, x + 10, 20))
        for index, x in ((3, 10), (7, 10.2), (11, 10.3))
    ]
    run.chars = repeated[1:]
    next_char = dict(char="原", char_idx=4, source_indices=(4, 8, 12), font={"size": -13})
    chars = [repeated[0], next_char, *repeated[1:]]
    assert _deduplicate_overprinted_neighbors(chars, [run, tail])[0]["source_indices"] == (3, 7, 11)
    tail.text = "。"
    assert _deduplicate_overprinted_neighbors(chars, [run, tail]) is chars
    tail.text = "字"
    repeated[-1]["tight_bbox"] = (20, 10, 30, 20)
    assert _deduplicate_overprinted_neighbors(chars, [run, tail]) is chars


@pytest.mark.parametrize(("tail", "x", "y", "merged"), [
    ("continues here.", 58, 330, True),
    ("[33] new item", 58, 330, False),
    ("2. new item", 58, 330, False),
    ("next column", 180, 330, False),
    ("lower row", 58, 325, False),
    ("independent number", 76, 330, False),
    ("Cu was formed", 56, 330, False),
])
def test_tagged_sibling_continuation(tail, x, y, merged):
    """多行 P 只接同基线、同栏内紧邻的一个同行尾段。"""
    pdf = TaggedPdfBuilder()
    first = pdf.node("P", [pdf.text("A much longer first physical line"), pdf.text("ending", y=330)])
    second = pdf.node("P", [pdf.text(tail, x=x, y=y)])
    with PDFDocument(pdf.finish([first, second])) as doc:
        blocks = PdfModel().predict(doc, collect_layout_diagnostics=True)[0]
    text = [_block_text(b) for b in blocks if b.get("_pdf_structure")]
    assert len(text) == (1 if merged else 2)
    if merged:
        assert text[0].endswith("ending continues here.")


def test_tagged_three_siblings_on_one_baseline_keep_their_boundaries():
    """第三个 P 紧跟同一行时不能只把前两个标签合并。"""
    pdf = TaggedPdfBuilder()
    first = pdf.node("P", [pdf.text("The entire line extends much further"), pdf.text("ending", y=330)])
    middle = pdf.node("P", [pdf.text("goes", x=58, y=330)])
    last = pdf.node("P", [pdf.text("on.", x=87, y=330)])
    with PDFDocument(pdf.finish([first, middle, last])) as doc:
        blocks = PdfModel().predict(doc)[0]
    assert len([b for b in blocks if b.get("_pdf_structure")]) == 3


def test_detached_equation_requires_stacked_fraction_and_separate_graphic():
    """有分子分母和等号的独立公式避开图核，图内公式与普通轴标题保持原归属。"""
    from docvortex.analyzers.native.pdf.graphics import _detached_fraction_members

    rule = _AxisLine((50, 38, 70, 38.5), 0.5, "horizontal")
    top = _line(1, "a", (56, 27, 64, 35))
    bottom = _line(2, "x", (54, 42, 66, 50))
    lhs = _line(3, "g(t) =", (19, 33, 45, 43))
    condition = _line(4, "for t > 0", (79, 33, 119, 43))
    caption = _line(5, "Figure 3. The marginal density", (150, 70, 245, 80))
    core = (10, 66, 140, 150)
    lines = [top, bottom, lhs, condition, caption]
    assert _detached_fraction_members(lines, [rule], core, 10) == {1, 2, 3, 4}
    assert not _detached_fraction_members(lines, [], core, 10)
    assert not _detached_fraction_members(lines[1:], [rule], core, 10)
    assert not _detached_fraction_members(lines, [rule], (10, 45, 140, 150), 10)

    from docvortex.analyzers.native.pdf.graphics import _build_graphic_like_blocks
    from docvortex.analyzers.native.pdf.models import _PageSource

    for line in lines:
        line.chars = [{"char": line.text[0], "char_idx": line.source_index}]
    from docvortex.analyzers.native.pdf.pipeline import _build_detached_equations

    groups = []
    source = _PageSource((250, 200), lines, [], [rule], collect_layout_diagnostics=True)
    images, claimed = _build_graphic_like_blocks(source, [], set(), [core], detached_groups=groups)
    equations, equation_claims = _build_detached_equations(groups, source)
    assert len(images) == len(equations) == 1
    assert images[0]["bbox"] == core
    assert images[0]["bbox"][2] < caption.bbox[0]
    assert equations[0]["bbox"] == (19, 27, 119, 50)
    assert equations[0]["type"] == "equation" and top.text in equations[0]["content"].split()
    assert not claimed
    assert equation_claims == {1, 2, 3, 4}


def test_tagged_continuation_preserves_link_styles_and_all_source_glyphs():
    """跨节点拼接后保留下标、链接及全部字形索引，并扩展最后一个物理行框。"""
    from pypdf.generic import ArrayObject, NameObject, NumberObject, TextStringObject

    from _tagged_pdf_fixtures import pdf_dictionary
    from docvortex.analyzers.native.pdf.layout_diagnostics import block_glyphs, glyph_ranges
    from docvortex.analyzers.native.pdf.tagged import prepare_tagged_analysis

    pdf = TaggedPdfBuilder()
    prefix = pdf.text("The first line contains the full column width")
    base = pdf.text("CO", y=330)
    script = pdf.text("2", x=38, y=328)
    pdf.commands[0] = pdf.commands[0].replace(b"/F1 12 Tf 38 328", b"/F1 8 Tf 38 328")
    first = pdf.node("P", [prefix, base, script])
    annotation = pdf.writer._add_object(pdf_dictionary(
        Type=NameObject("/Annot"), Subtype=NameObject("/Link"),
        Rect=ArrayObject([NumberObject(v) for v in (46, 327, 99, 342)]),
        A=pdf_dictionary(S=NameObject("/URI"), URI=TextStringObject("https://example.org/")),
    ))
    pdf.pages[0][NameObject("/Annots")] = ArrayObject([annotation])
    ref = pdf_dictionary(Type=NameObject("/OBJR"), Obj=annotation, Pg=pdf.pages[0].indirect_reference)
    link = pdf.node("Link", [pdf.node("Em", [pdf.text("is linked", x=46, y=330)]), ref])
    second = pdf.node("P", [link])
    with PDFDocument(pdf.finish([first, second])) as doc:
        tagged = prepare_tagged_analysis(doc, collect_layout_diagnostics=True)
        block, = tagged.blocks[0]
        assert block_glyphs(block) == glyph_ranges(c for obj in tagged.pages[0].objects for c in obj.chars)
    assert block["content"][-3:] == [
        {"type": "text", "content": "2", "styles": ["subscript"]},
        {"type": "text", "content": " "},
        {"type": "hyperlink", "url": "https://example.org/", "content": [{"type": "text", "content": "is linked", "styles": ["italic"]}]},
    ]
    first_line, last_line = block["_tagged_line_boxes"]
    assert 0.28 < last_line[2] < first_line[2]
