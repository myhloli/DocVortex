"""验证无竖线表中跨基线居中的记录、窄列缝与完整字符归属。"""

from io import BytesIO

import pytest
from bs4 import BeautifulSoup
from reportlab.pdfgen.canvas import Canvas

from docvortex import parse
from docvortex.analyzers.native.pdf._table_recovery import NativeTableInput, recover_native_pdf_table
from docvortex.analyzers.native.pdf._table_recovery import sparse_multiline
from docvortex.analyzers.native.pdf._table_recovery.ruled_bands import build_ruled_interleaved_band_candidate
from docvortex.analyzers.native.pdf._table_recovery.text import build_native_table_text
from docvortex.analyzers.pdf import prepare_table_page
from docvortex.document.pdf import PDFDocument
from test_native_pdf_table_repeated_body_bands import _open_repeated_table

_LABELS = ("Station", "Meter", "Range", "Channel", "Status")
_CAPTION = "Table 1. Field measurements"
_BODY = [(f"Type {letter}\n(Site {n})", "0x1A", "0x11,0x12", "0xAB,0xAC", "0x05") for n, letter in enumerate("ABCDE", 1)]
_BODY[2] = (_BODY[2][0], "0x1A\n0x3B", "0x11,0x12\n0x21,0x22", "0xAB,0xAC\n0xBA,0xBB", "0x05")
_EXPECTED = [_LABELS, *(tuple(value.replace("\n", " ") for value in row) for row in _BODY)]


def _printed_table(font="Times-Roman", size=8, left=60, *, interleaved=True):
    """打印五条实体记录，单行居中格与双行格相错半条基线。"""
    stream = BytesIO()
    pdf = Canvas(stream, pagesize=(560, 560))
    pdf.setFont(font, size)
    top = 360
    centers = []
    right = left
    for ix, col in enumerate(zip(_LABELS, *_BODY, strict=True)):
        width = max(pdf.stringWidth(line, font, size) for cell in col for line in cell.splitlines())
        centers.append(right + width / 2)
        right += width + (1.8 if ix in (0, 3) else 0.78) * size
    right -= 0.78 * size
    pdf.drawString(left, top + 3 * size, _CAPTION)
    for x, value in zip(centers, _LABELS, strict=True):
        pdf.drawCentredString(x, top + 0.35 * size, value)
    band_height = 3.2 * size
    for r in range(6):
        pdf.line(left, top - r * band_height, right, top - r * band_height)
    for r, row in enumerate(_BODY):
        center = top - (r + 0.5) * band_height - 0.30 * size
        for x, value in zip(centers, row, strict=True):
            lines = value.splitlines() if interleaved else value.splitlines()[:1]
            for i, line in enumerate(lines):
                pdf.drawCentredString(x, center + ((len(lines) - 1) / 2 - i) * 1.48 * size, line)
    pdf.showPage()
    pdf.save()
    data = stream.getvalue()
    with PDFDocument(data) as document:
        page = prepare_table_page(document[0])
    box = (left - 0.5, 560 - top - 1.5 * size, right + 0.5, 560 - top + 5 * band_height + 0.5)
    return data, NativeTableInput(box, page.page_size, 0, tuple(page.geometry.chars), page.drawing_lines, page.rectangles)


@pytest.mark.parametrize("font,size,left", [("Times-Roman", 8, 60), ("Helvetica", 11, 95)])
def test_interleaved_records_have_unique_glyph_ownership(font, size, left):
    """在不同尺度和偏移下完整恢复每个格，列内对齐的普通词间距保留。"""
    _, table = _printed_table(font, size, left)
    text = build_native_table_text(table)
    record = {}
    candidate = build_ruled_interleaved_band_candidate(table, text, record)
    assert candidate and (candidate.rows, candidate.cols) == (6, 5)
    assert record["ambiguous_glyph_ratio"] == 0
    assert candidate.text_capture == candidate.order_consistency == 1
    ids = [i for cell in candidate.cells for i in cell.source_char_indices]
    assert len(ids) == len(set(ids)) == len(text.glyphs)
    result = recover_native_pdf_table(table)
    assert result and [c.content for c in result.cells] == [v for row in _EXPECTED for v in row]


def test_public_flash_interleaved_table_and_caption():
    """公开解析可将列名从题注移回表格，并保留每个双行格的独立内容。"""
    data, _ = _printed_table()
    page = parse(data, file_suffix="pdf", parse_mode="txt").to_dict()["pages"][0]
    (table,) = [b for b in page["blocks"] if b["type"] == "table"]
    (body,) = [b["content"] for b in table["content"] if b["type"] == "table_body"]
    (caption,) = [b["content"] for b in table["content"] if b["type"] == "table_caption"]
    rows = BeautifulSoup(body, "html.parser").select("tr")
    assert [tuple(td.get_text() for td in row.select("td")) for row in rows] == _EXPECTED
    assert "".join(span["content"] for span in caption) == _CAPTION


def test_disconnected_records_cannot_become_one_band_row():
    """同一横带有多个独立基线时不得把它们压成一条记录。"""
    table = _open_repeated_table()
    assert build_ruled_interleaved_band_candidate(table, build_native_table_text(table)) is None


@pytest.mark.parametrize("interleaved,gate", [(False, "unmodeled_column_corridor"), (True, "intra_band_overlap_split")])
def test_sparse_multiline_rejects_invalid_tracks_or_splits(interleaved, gate):
    """已有构造器不能给遗漏列缝或横切居中行的网格满分。"""
    _, table = _printed_table(interleaved=interleaved)
    record = {}
    assert sparse_multiline._build_candidate(table, build_native_table_text(table), record) is None
    assert record["first_rejection_gate"] == gate


def test_aligned_word_spaces_are_not_column_corridors():
    """三个不同记录均有对齐词间空格，仅真实列间净空产生切点。"""
    from docvortex.analyzers.native.pdf._table_recovery.ruled_bands import find_persistent_glyph_corridors
    from test_native_pdf_table import _char_items

    entries = []
    for r, letter in enumerate("ABC"):
        y = 5 + 15 * r
        entries.extend(
            [
                ("Type", (2, y, 18, y + 9)),
                (letter, (20.4, y, 24.4, y + 9)),
                ("Item", (34, y, 50, y + 9)),
                ("10", (60, y, 68, y + 9)),
            ]
        )
    table = NativeTableInput((0, 0, 75, 50), (75, 50), 0, _char_items(entries))
    text = build_native_table_text(table)
    gaps, cuts = find_persistent_glyph_corridors(text, 75, [[r] for r in text.rows])
    assert gaps == ((24.4, 34), (50, 60))
    assert cuts == (29.2, 55)


def test_top_ruled_header_and_interleaved_body():
    """首条横线位于表框顶端且首带是单行表头时仍保留六个独立行。"""
    from dataclasses import replace
    from docvortex.analyzers.native.pdf._table_recovery import NativeTableRule

    _, table = _printed_table()
    left, top, right, _ = table.table_bbox
    rail = NativeTableRule((left, top, right, top + 0.2), 0.2, "horizontal")
    table = replace(table, drawing_lines=(rail, *table.drawing_lines))
    candidate = build_ruled_interleaved_band_candidate(table, build_native_table_text(table))
    assert candidate and (candidate.rows, candidate.cols) == (6, 5)
    assert [c.content for c in candidate.cells] == [v for row in _EXPECTED for v in row]


def test_centered_bridge_across_partially_merged_column_tracks():
    """上下换行列与独立居中列虽有旁列共用，也不能拆开相交的行。"""
    from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableTextRow

    rows = [NativeTableTextRow(i, (0, y, 60, y + 10), (), ()) for i, y in enumerate((0, 7, 14))]
    occupancy = {0: {0, 1}, 1: {1, 2}, 2: {0, 1}}
    assert sparse_multiline._splits_interleaved_rows(rows, [(0,), (1, 2)], occupancy, 10)


@pytest.mark.parametrize("bottom_delta", [-0.7, 3.5])
def test_layout_box_jitter_clipping_or_padding_bottom_rule_still_recovers(bottom_delta):
    """版面检测框略微裁掉底线或留出少量底边白边时，仍稳定恢复 6x5 原生网格。"""
    from dataclasses import replace

    _, table = _printed_table()
    x0, y0, x1, y1 = table.table_bbox
    jittered = replace(table, table_bbox=(x0, y0, x1, y1 + bottom_delta))
    result = recover_native_pdf_table(jittered)
    assert result is not None
    assert (result.rows, result.cols) == (6, 5)
    assert [c.content for c in result.cells] == [v for row in _EXPECTED for v in row]


def test_clipped_bottom_rule_rejects_extra_prose_line_below_table():
    """底线被裁掉且模型框多吞入表外正文行时，不得把正文压进末行。"""
    from dataclasses import replace
    from test_native_pdf_table import _char_items

    _, table = _printed_table()
    x0, y0, x1, y1 = table.table_bbox
    prose_y = y1 + 4.0
    extra_chars = _char_items([("We repeated this experiment on another platform.", (x0 + 1, prose_y, x1 - 1, prose_y + 7.5))])
    max_idx = max(int(c.get("char_idx", i)) for i, c in enumerate(table.chars))
    shifted_chars = tuple(dict(c, char_idx=max_idx + 1 + i) for i, c in enumerate(extra_chars))
    without_bottom = tuple(r for r in table.drawing_lines if r.bbox[3] < y1 - 1.5)
    corrupted = replace(
        table,
        table_bbox=(x0, y0, x1, prose_y + 8.5),
        chars=table.chars + shifted_chars,
        drawing_lines=without_bottom,
    )
    assert build_ruled_interleaved_band_candidate(corrupted, build_native_table_text(corrupted)) is None
