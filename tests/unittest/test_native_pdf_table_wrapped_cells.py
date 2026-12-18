"""回归 MinerU #5879 的跨列误合行、单字续行及金额末位下标。"""

from dataclasses import replace
from io import BytesIO

import pytest
from reportlab.pdfgen.canvas import Canvas

from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableGlyph, NativeTableInput
from docvortex.analyzers.native.pdf._table_recovery.text import build_cell_text, cell_text_rows
from docvortex.analyzers.native.pdf.table_materialization import recover_table_result
from docvortex.analyzers.pdf import prepare_table_page, recover_table_region
from docvortex.document.pdf import PDFDocument
from test_native_pdf_table import _char_items, _grid_rules


@pytest.mark.parametrize(
    ("upper", "lower", "indent"),
    [
        ("可转让大", "额存单", 0),
        ("按组合计提坏账", "准备", 0),
        ("2.本期增加", "金额", 10),
        ("（2）在建工程转", "入", 0),
        ("销售商品、提供劳务收到的现", "金", 10),
        ("本期增加发生项", "额", 6),
    ],
)
def test_centered_amount_does_not_interleave_wrapped_labels(upper: str, lower: str, indent: int) -> None:
    """邻列数字桥接两行，按反向源顺序绘制，核对格内阅读顺序及每个字的来源。"""
    chars = _char_items(
        [
            (lower, (4, 16, 4 + 5 * len(lower), 25)),
            (upper, (4 + indent, 4, min(49, 4 + indent + 5 * len(upper)), 13)),
            ("41,467,123.29", (53, 8.5, 97, 20.5)),
            ("合计", (5, 40, 15, 49)),
            ("41,467,123.29", (53, 38, 97, 50)),
        ]
    )
    for char in chars:
        x, _, _, bottom = char["bbox"]
        char["origin"] = (x, bottom - 2)
    table = NativeTableInput((0, 0, 100, 60), (100, 60), 0, chars, _grid_rules())
    html, result = recover_table_result(table, {}, {})
    assert (result.source, result.rows, result.cols) == ("vector_grid", 2, 2)
    label = result.cells[0]
    assert len({g.visual_row for g in result.text.glyphs if g.source_index in label.source_char_indices}) == 1
    assert label.content == upper + lower
    assert label.source_char_indices == (*range(len(lower), len(lower + upper)), *range(len(lower)))
    assert f"<td>{upper}{lower}</td><td>41,467,123.29</td>" in html


def test_indented_single_char_wrap_requires_both_cell_edges() -> None:
    """固定字形位置，缺少格框或任一端远离格边时均保留原行。"""
    glyphs = [
        NativeTableGlyph(0, 0, "额", (20, 16, 25, 25), 0, origin=(20, 23)),
        NativeTableGlyph(1, 1, "成", (25, 4, 30, 13), 0, origin=(25, 11)),
        NativeTableGlyph(2, 2, "交", (30, 4, 35, 13), 0, origin=(30, 11)),
    ]
    assert cell_text_rows(glyphs, 9)[0] == [glyphs]
    assert cell_text_rows(glyphs, 9, cell_bbox=(0, 0, 40, 30))[0] == [glyphs]
    assert cell_text_rows(glyphs, 9, cell_bbox=(16, 0, 60, 30))[0] == [glyphs]
    assert cell_text_rows(glyphs, 9, cell_bbox=(16, 0, 40, 30))[0] == [glyphs[1:], glyphs[:1]]


@pytest.mark.parametrize("top", [30, 50], ids=["superscript", "subscript"])
def test_same_size_right_script_stays_in_one_row(top: int) -> None:
    """正文右侧的单字上下标即使与正文等高，也不能拆成独立行。"""
    glyphs = [
        NativeTableGlyph(0, 0, "项", (10, 40, 20, 50), 0, origin=(10, 49)),
        NativeTableGlyph(1, 1, "目", (20, 40, 30, 50), 0, origin=(20, 49)),
        NativeTableGlyph(2, 2, "1", (30, top, 36, top + 10), 0, origin=(30, top + 9)),
    ]
    assert cell_text_rows(glyphs, 10)[0] == [glyphs]


def test_wrapped_decimal_is_not_a_subscript() -> None:
    """用财报中相同的相对基线距离模拟末位右对齐折行，核对带样式的最终 HTML。"""
    chars = _char_items(
        [
            ("一、上", (4, 2, 28, 11)),
            ("年期末", (4, 12, 28, 21)),
            ("余额", (4, 22, 20, 29)),
            ("95,419.0", (60, 5, 96, 17)),
            ("0", (91.5, 15.3, 96, 27.3)),
            ("合计", (5, 40, 15, 49)),
            ("95,419.00", (55, 38, 96, 50)),
        ]
    )
    tight, origins = {}, {}
    for char in chars:
        x, y, right, bottom = char["bbox"]
        idx = char["char_idx"]
        origins[idx] = char["origin"] = (x, bottom - 3.4)
        tight[idx] = char["tight_bbox"] = (x + 0.3, y + 2.4, right - 0.3, bottom - 3.3)
    table = NativeTableInput((0, 0, 100, 60), (100, 60), 0, chars, _grid_rules())
    html, result = recover_table_result(table, tight, origins)
    assert result.cells[1].content == "95,419.00"
    assert "<td>一、上年期末余额</td><td>95,419.00</td>" in html


def test_unproven_line_break_keeps_the_original_group() -> None:
    """真实上标和缺失基线均不能仅凭字框分成两行。"""
    base = NativeTableGlyph(0, 0, "A", (10, 40, 20, 50), 0, origin=(10, 49))
    exponent = NativeTableGlyph(1, 1, "2", (20, 34, 26, 40), 0, origin=(20, 40))
    assert build_cell_text([base, exponent], 10) == "A2"
    # 接近正文高度的上下标仍挂在正文右侧，并未回到已有字列。
    assert build_cell_text([base, replace(exponent, bbox=(20, 33, 27, 40))], 10) == "A2"
    assert build_cell_text([base, replace(exponent, bbox=(20, 48, 27, 55), origin=(20, 57))], 10) == "A2"
    unknown = replace(exponent, origin=None, bbox=(10, 52, 20, 62))
    assert cell_text_rows([base, unknown], 10)[0] == [[base, unknown]]


@pytest.mark.parametrize(
    ("base", "base_size", "size", "exponent_y", "amount_y"),
    [
        ("10", 10, 7, 134, 129),
        ("10", 10, 8, 134, 129),
        ("2", 10, 9, 134, 129),
        ("2", 10, 10, 134, 129),
        ("2", 10, 9, 137, 131),
        ("2", 10, 10, 137, 131),
        ("2", 7, 7, 134, 129),
        ("2", 7.5, 7.5, 134, 129),
        ("2", 8, 8, 134, 129),
    ],
)
def test_side_by_side_exponent_stays_attached(base: str, base_size: float, size: float, exponent_y: int, amount_y: int) -> None:
    """相邻列居中文字会把底数与双位指数连成一组，格内仍应保留行内上标。"""
    stream = BytesIO()
    canvas = Canvas(stream, pagesize=(200, 200))
    canvas.grid([20, 100, 180], [40, 100, 160])
    canvas.setFont("Helvetica", base_size)
    canvas.drawString(35, 125, base)
    exponent_x = 35 + canvas.stringWidth(base)
    canvas.setFont("Helvetica", size)
    canvas.drawString(exponent_x, exponent_y, "12")
    canvas.setFont("Helvetica", 10)
    canvas.drawString(120, amount_y, "Amount")
    canvas.drawString(35, 65, "Value")
    canvas.drawString(120, 65, "Total")
    canvas.save()
    with PDFDocument(stream.getvalue()) as doc:
        result = recover_table_region(prepare_table_page(doc[0]), (20, 40, 180, 160))
    assert result is not None and f"<td>{base}<sup>12</sup></td>" in result.html
    assert f"<td>12{base}</td>" not in result.html
