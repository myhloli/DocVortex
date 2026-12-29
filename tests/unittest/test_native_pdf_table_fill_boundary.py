"""验证表头与首条记录之间仅由相邻底色矩形表达的分界。"""

from io import BytesIO

from lxml import html
import pytest
from reportlab.pdfgen.canvas import Canvas

from docvortex.analyzers.pdf import prepare_table_page, recover_table_region
from docvortex.document.pdf import PDFDocument


def _rows(*, width: float = 60, shift: float = 18, size: int = 9, case: str = "full") -> list[html.HtmlElement]:
    """画两层表头和三条记录，第三列是跨记录的共享值，表头下没有横线。"""
    stream = BytesIO()
    canvas = Canvas(stream, pagesize=(400, 240))
    canvas.setFont("Helvetica", size)
    xs = [shift + i * width for i in range(5)]
    for col, x in enumerate(xs[:-1]):
        canvas.setFillColorRGB(0.2, 0.5, 0.8)
        if case != "no_header_fill" or col != 1:
            canvas.rect(x, 130, width, 30 if col < 2 else 60, stroke=0, fill=1)
        if case == "partial" and col == 1:
            continue
        canvas.setFillColorRGB(0.9, 0.9, 0.9)
        bottom = 40 if col == 2 and case != "uniform" else 100
        canvas.rect(x, bottom, width, 130 - bottom, stroke=0, fill=1)
    canvas.setFillColorRGB(0, 0, 0)
    canvas.setLineWidth(0.4)
    for x in xs:
        canvas.line(x, 40, x, 160 if x == xs[1] else 190)
    for y in (40, 190):
        canvas.line(xs[0], y, xs[-1], y)
    canvas.line(xs[0], 160, xs[2], 160)
    for y in (70, 100):
        canvas.line(xs[0], y, xs[2], y)
        canvas.line(xs[3], y, xs[4], y)
    canvas.drawString(xs[0] + 4, 171, "Product")
    canvas.drawString(xs[0] + 4, 141, "ID")
    canvas.drawString(xs[1] + 4, 141, "Price")
    canvas.drawString(xs[2] + 4, 155, "Series")
    canvas.drawString(xs[3] + 4, 155, "Stock")
    canvas.drawString(xs[2] + 4, 82, "Blue")
    for row in range(3):
        for col, value in ((0, f"A-{row:03d}"), (1, str(10 + row)), (3, str(7 - row))):
            y = 128 if case == "crossing" and row == col == 0 else 112 - row * 30
            canvas.drawString(xs[col] + 4, y, value)
    canvas.save()
    with PDFDocument(stream.getvalue()) as doc:
        result = recover_table_region(prepare_table_page(doc[0]), (xs[0], 50, xs[-1], 200))
        assert result is not None
        return html.fromstring(result.html).xpath(".//tr")


@pytest.mark.parametrize(("width", "shift", "size"), [(60, 18, 9), (80, 18, 9), (60, 48, 9), (60, 18, 12)])
def test_shared_fill_boundary_keeps_first_record_out_of_header(width: float, shift: float, size: int) -> None:
    """分组表头和合并列保留各自跨度，第一条数据独立落格且只出现一次。"""
    rows = _rows(width=width, shift=shift, size=size)
    assert [[cell.text_content() for cell in row] for row in rows] == [
        ["Product", "Series", "Stock"],
        ["ID", "Price"],
        ["A-000", "10", "Blue", "7"],
        ["A-001", "11", "6"],
        ["A-002", "12", "5"],
    ]
    assert rows[0][0].get("colspan") == "2"
    assert rows[0][1].get("rowspan") == "2"
    assert rows[2][2].get("rowspan") == "3"


@pytest.mark.parametrize("case", ["partial", "no_header_fill", "uniform", "crossing"])
def test_inconclusive_fill_keeps_original_grid(case: str) -> None:
    """底色不完整、仅等高行内装饰或分界穿字时，保留原来的线框。"""
    rows = _rows(case=case)
    assert len(rows) == 4
    assert rows[0][1].get("rowspan") == "4"
