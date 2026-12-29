"""验证真实 PDF 描边拼接、空位和原有跨行跨列。"""

from io import BytesIO

from lxml import html
import pytest
from reportlab.pdfgen.canvas import Canvas

from docvortex.analyzers.pdf import prepare_table_page, recover_table_region
from docvortex.document.pdf import PDFDocument


def _rows(
    *, edges: set[int], width: float = 60, shift: float = 18, size: int = 9, intrude: bool = False
) -> list[html.HtmlElement]:
    """画两列线框，右栏含三个无竖线的数值列。edges 指定哪些横线分段绘制。"""
    stream = BytesIO()
    canvas = Canvas(stream, pagesize=(400, 240))
    canvas.setFont("Helvetica", size)
    canvas.setLineWidth(0.35)
    left, first, mid, last, right = (shift + i * width for i in range(5))
    for x in (left, right):
        canvas.line(x, 60, x, 180)
    canvas.line(first, 150, first, 180)
    canvas.line(first, 60, first, 120)
    for row, y in enumerate([180, 150, 120, 90, 60]):
        start = first if row == 3 else left
        points = [start, first, mid, last, right] if row in edges else [start, right]
        for a, b in zip(points, points[1:]):
            if b > a:
                canvas.line(a, y, b, y)
    canvas.drawString(left + 4, 163, "Group")
    canvas.drawString(left + 4, 132, "Shared section")
    canvas.drawString(left + 4, 86, "A")
    for x, label in zip((first, mid, last), ("Low", "Ref", "High")):
        canvas.drawString(x + 6, 163, label)
    canvas.drawString(mid + 6, 101, "13")
    canvas.drawString(last + 6, 101, "19")
    canvas.drawString(last - 3 if intrude else last + 6, 71, "21")
    canvas.save()
    with PDFDocument(stream.getvalue()) as doc:
        result = recover_table_region(prepare_table_page(doc[0]), (left, 60, right, 180))
        assert result is not None
        return html.fromstring(result.html).xpath(".//tr")


@pytest.mark.parametrize(("width", "shift", "size"), [(60, 18, 9), (75, 18, 9), (60, 48, 9), (60, 18, 12)])
def test_repeated_seams_keep_spans_and_empty_values(width: float, shift: float, size: int) -> None:
    """列宽、位置与字号独立变化时都应按物理列位还原，保留分组行与纵向合并格。"""
    rows = _rows(edges={1, 3, 4}, width=width, shift=shift, size=size)
    assert [[c.text_content() for c in row] for row in rows] == [
        ["Group", "Low", "Ref", "High"],
        ["Shared section"],
        ["A", "", "13", "19"],
        ["", "", "21"],
    ]
    assert rows[1][0].get("colspan") == "4"
    assert rows[2][0].get("rowspan") == "2"


def test_continuous_bottom_preserves_shared_value() -> None:
    """末行底边连续时保留整格，不能因为同列其他行有接缝就把值移进最右列。"""
    rows = _rows(edges={1, 3})
    assert [cell.text_content() for cell in rows[2]] == ["A", "", "13", "19"]
    assert len(rows[3]) == 1
    assert rows[3][0].text_content() == "21"
    assert rows[3][0].get("colspan") == "3"


@pytest.mark.parametrize(("edges", "intrude"), [(set(), False), ({1}, False), ({1, 4}, False), ({1, 3, 4}, True)])
def test_unconfirmed_seams_keep_original_grid(edges: set[int], intrude: bool) -> None:
    """仅有空隙、仅一次接缝、只有表头同时填多列或接缝切入数字时均保留原格。"""
    rows = _rows(edges=edges, intrude=intrude)
    assert [len(row) for row in rows] == [2, 1, 2, 1]
    assert rows[1][0].get("colspan") == "2"
