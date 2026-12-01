"""验证原生表格仅在格内有足够对照时恢复字体，且只在语义行界换行。"""

from io import BytesIO

import pytest
from bs4 import BeautifulSoup
from reportlab.pdfgen.canvas import Canvas

from docvortex import parse
from docvortex.api import render
from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableCell, NativeTableGlyph
from docvortex.analyzers.native.pdf._table_recovery.text import build_cell_text_parts
from docvortex.analyzers.native.pdf.table_text_styles import (
    _cell_has_internal_style_contrast,
    _char_inline_font_styles,
    _render_styled_cell,
)
from docvortex.analyzers.pdf import prepare_table_page, recover_table_region
from docvortex.document.pdf import PDFDocument
from docvortex.options import LatexDelimitersConfig
from docvortex.render._internal.markdown.table import render_html_table


@pytest.mark.parametrize("name", ["Oblique", "Face-Slant", "Italic", "Face-Ital", "Face-ITAL", "ReguItal", "MedItal"])
def test_explicit_italic_font_name(name):
    """缺少 PDF 斜体标志时仍识别完整、独立或驼峰式的字体标记。"""
    assert _char_inline_font_styles({"font": {"name": name, "flags": 0}}) == (False, True)


@pytest.mark.parametrize("name", ["Digital", "Capital", "Vital", "Hospital"])
def test_regular_family_name_ending_in_ital(name):
    """普通字体名的小写词尾不能成为斜体证据。"""
    assert _char_inline_font_styles({"font": {"name": name, "flags": 0}}) == (False, False)


def _render_cell(rows, content, *, explicit=False, roles=None, width=200):
    """用多字符字形和真实组行/分隔逻辑构建一个单元格，并保留独立的纯文本期望。"""
    glyphs, chars = [], {}
    for row, words in enumerate(rows):
        line_width = sum(len(value) * 5 for value, _ in words) + 4 * (len(words) - 1)
        x = (width - line_width) / 2
        for value, font in words:
            idx = len(glyphs)
            box = (x, row * 20, x + len(value) * 5, row * 20 + 10)
            glyphs.append(NativeTableGlyph(idx, idx, value, box, row))
            chars[idx] = {"char": value, "font": {"name": font, "flags": 0}}
            x = box[2] + 4
    cell = NativeTableCell(0, 0, 1, 1, (0, 0, width, len(rows) * 20), content, tuple(chars))
    assert "".join(text for text, _ in build_cell_text_parts(glyphs, 10, cell_bbox=cell.bbox)) == content
    return _render_styled_cell(
        cell,
        glyphs,
        10,
        roles or {},
        chars_by_source=chars,
        preserve_font_styles=explicit or _cell_has_internal_style_contrast(glyphs, 10, chars),
    )


@pytest.mark.parametrize(
    ("rows", "plain", "expected"),
    [
        ([[("Heading", "Bold")]], "Heading", "Heading"),
        ([[("Total", "Bold"), ("100", "Bold")]], "Total 100", "Total 100"),
        ([[("n", "Italic"), ("= 10", "Roman")]], "n = 10", "n = 10"),
        ([[("p", "Italic"), ("< 0.05", "Roman")]], "p < 0.05", "p &lt; 0.05"),
        (
            [[("N", "Italic"), ("(", "Roman"), ("E", "Italic"), ("F), eV", "Roman")]],
            "N ( E F), eV",
            "N ( E F), eV",
        ),
        (
            [[("比亚迪", "Roman"), ("(002594", "Bold"), ("CH,", "Bold"), ("买入", "Roman"), ("): 6", "Bold"), ("月", "Roman")]],
            "比亚迪(002594 CH,买入): 6月",
            "比亚迪(002594 CH,买入): 6月",
        ),
        (
            [[("实测值", "Roman")], [("0x36", "Bold")]],
            "实测值0x36",
            "实测值<b>0x36</b>",
        ),
        ([[("Label", "Roman"), ("Value", "Bold")]], "Label Value", "Label <b>Value</b>"),
        ([[("First", "Italic"), ("Second", "Bold")]], "First Second", "<i>First</i> <b>Second</b>"),
        (
            [[("Title", "Bold")], [("first line", "Roman")], [("second line", "Roman")]],
            "Title first line second line",
            "<b>Title</b><br>first line second line",
        ),
        ([[("Title", "Bold")], [("X", "Roman")], [("body", "Roman")]], "Title X body", "<b>Title</b> X body"),
        (
            [[("First", "Italic"), ("Second", "Bold")], [("Third", "Bold")]],
            "First Second Third",
            "<i>First</i> <b>Second Third</b>",
        ),
        (
            [[("Skylake-SP", "Roman")], [("(Xeon Scalable)", "Roman")]],
            "Skylake-SP (Xeon Scalable)",
            "Skylake-SP (Xeon Scalable)",
        ),
        ([[("well-", "Italic")], [("known", "Bold")]], "well-known", "<i>well-</i><b>known</b>"),
        (
            [[("https://example.org/", "Italic")], [("path", "Bold")]],
            "https://example.org/path",
            "<i>https://example.org/</i><b>path</b>",
        ),
    ],
)
def test_cell_internal_contrast_and_line_breaks(rows, plain, expected):
    """逐字核对阈值、同异样式词间空格、混排行、普通折行及无空格续行。"""
    assert _render_cell(rows, plain) == expected


def test_synthetic_space_in_explicit_style_and_script_runs():
    """同样式词间空格留在标签内；上下标交界的留白位于标签外，并安全转义原文。"""
    bold = [[("Hello", "Bold"), ("world", "Bold")]]
    assert _render_cell(bold, "Hello world", explicit=True) == "<b>Hello world</b>"
    assert _render_cell(bold, "Hello world", explicit=True, roles={0: "sup", 1: "sup"}) == "<sup><b>Hello world</b></sup>"
    rows = [[("A<&", "Italic"), ("12", "Italic")], [("B>", "Bold"), ("34", "Bold")]]
    assert _render_cell(rows, "A<& 12 B> 34", roles={1: "sup", 3: "sub"}) == (
        "<i>A&lt;&amp;</i> <sup><i>12</i></sup><br><b>B&gt;</b> <sub><b>34</b></sub>"
    )


def test_narrow_identifier_style_change_does_not_insert_separator():
    """窄列中大写型号在格边换行，续行虽换字重，仍不得把完整代号拆开。"""
    rows = [[("ABCDEF", "Italic")], [("42", "Bold")]]
    assert _render_cell(rows, "ABCDEF42", width=30) == "<i>ABCDEF</i><b>42</b>"


def _styled_pdf():
    """打印无框粗体表头和五个记录带，第三条记录的第二列含两行强调值。"""
    stream = BytesIO()
    pdf = Canvas(stream, pagesize=(560, 560))
    labels = ("Station", "Meter", "Range", "Channel", "Status")
    centers = (85, 134, 177, 233, 280)
    caption = "Table 1. Field measurements"
    pdf.setFont("Times-Roman", 8)
    pdf.drawString(65, 384, caption)
    pdf.setFont("Times-Bold", 8)
    for x, label in zip(centers, labels, strict=True):
        pdf.drawCentredString(x, 363, label)
    for i in range(6):
        pdf.line(62, 360 - i * 26, 295, 360 - i * 26)
    for i, letter in enumerate("ABCDE"):
        y = 360 - (i + 0.5) * 26 - 2.4
        columns = [(f"Type {letter}", f"(Site {i + 1})"), ("0x1A",), ("0x11,0x12",), ("0xAB,0xAC",), ("0x05",)]
        if i == 2:
            columns[1] = ("0x1A", "0x3B")
        for col, (x, lines) in enumerate(zip(centers, columns, strict=True)):
            for j, line in enumerate(lines):
                font = ("Times-Italic", "Times-Bold")[j] if col == 1 and i == 2 else "Times-Roman"
                pdf.setFont(font, 8)
                pdf.drawCentredString(x, y + ((len(lines) - 1) / 2 - j) * 12, line)
    pdf.save()
    return stream.getvalue(), (61.5, 188, 295.5, 330.5), caption, labels


def test_flash_and_region_recovery_preserve_identical_semantic_table():
    """经真实 PDFium 几何验证 Flash 和区域恢复逐字节一致，并检查题注及公开 Markdown。"""
    data, bbox, caption, labels = _styled_pdf()
    parsed = parse(data, file_suffix="pdf", parse_mode="txt")
    blocks = parsed.to_dict()["pages"][0]["blocks"]
    (table,) = (b for b in blocks if b["type"] == "table")
    (body,) = (b["content"] for b in table["content"] if b["type"] == "table_body")
    (spans,) = (b["content"] for b in table["content"] if b["type"] == "table_caption")
    assert "".join(s["content"] for s in spans) == caption
    with PDFDocument(data) as doc:
        recovered = recover_table_region(prepare_table_page(doc[0]), bbox)
    assert recovered and recovered.html == body
    rows = BeautifulSoup(body, "html.parser").select("tr")
    assert len(rows) == 6 and all(len(row.select("td")) == 5 for row in rows)
    assert [td.get_text() for td in rows[0].select("td")] == list(labels)
    assert "<td>Type A (Site 1)</td>" in body
    assert "<td><i>0x1A</i><br><b>0x3B</b></td>" in body
    assert [body.count(tag) for tag in ("<b>", "<i>", "<br>")] == [1, 1, 1]
    markdown = render_html_table(recovered.html, asset_base_url="", delimiters=LatexDelimitersConfig())
    assert "*0x1A*<br>**0x3B**" in markdown
    assert markdown in render(parsed.middle_json, "markdown", assets=parsed.assets).content.decode()
