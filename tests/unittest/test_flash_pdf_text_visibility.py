"""验证 Flash 可见字符视图与原始文本 API 的兼容边界。"""

from io import BytesIO

import pytest
from pypdf import PdfReader, PdfWriter
from reportlab.pdfgen.canvas import Canvas

from docvortex.analyzers.pdf import prepare_table_page, recover_table_region
from docvortex.document.pdf import PDFDocument


def _visibility_pdf(rotation: int = 0, form_rotation: int = 0) -> bytes:
    """构造隐藏、透明、白字及嵌套 Form 完全和部分裁剪的文字。"""
    stream = BytesIO()
    painter = Canvas(stream, pagesize=(300, 220))
    painter.setFont("Helvetica", 10)
    painter.drawString(20, 195, "VISIBLE")
    for mode, text, y in [(3, "HIDDEN_LAYER", 170), (7, "CLIP_ONLY", 150)]:
        painter.saveState()
        run = painter.beginText(20, y)
        run.setFont("Helvetica", 10)
        run.setTextRenderMode(mode)
        run.textOut(text)
        painter.drawText(run)
        painter.restoreState()
    painter.saveState()
    painter.setFillAlpha(0)
    painter.drawString(20, 130, "TRANSPARENT")
    painter.restoreState()
    painter.setFillColorRGB(0, 0, 1)
    painter.rect(20, 95, 100, 20, fill=1, stroke=0)
    painter.setFillColorRGB(1, 1, 1)
    painter.setFont("Helvetica", 3)
    painter.drawString(25, 100, "WHITE_SMALL")
    painter.setFillColorRGB(0, 0, 0)
    painter.beginForm("inner", 0, 0, 150, 40)
    painter.setFont("Helvetica", 10)
    painter.drawString(0, 10, "INSIDE")
    painter.drawString(50, 10, "M")
    painter.drawString(90, 10, "OUTSIDE")
    painter.endForm()
    painter.beginForm("outer", 0, 0, 65, 40)
    painter.translate(12, 0)
    painter.doForm("inner")
    painter.endForm()
    painter.saveState()
    painter.translate(20, 30)
    painter.rotate(form_rotation)
    painter.doForm("outer")
    painter.restoreState()
    painter.save()
    reader = PdfReader(BytesIO(stream.getvalue()))
    writer = PdfWriter()
    page = reader.pages[0]
    page.rotate(rotation)
    writer.add_page(page)
    output = BytesIO()
    writer.write(output)
    return output.getvalue()


@pytest.mark.parametrize("rotation", [0, 90, 180, 270])
@pytest.mark.parametrize("form_rotation", [0, 90])
def test_flash_visibility_filters_only_unpainted_or_fully_clipped_characters(rotation: int, form_rotation: int) -> None:
    """四种页面方向下只排除无绘制和完全裁剪文字，原始 API 仍保留唯一隐藏文本层。"""
    with PDFDocument(_visibility_pdf(rotation, form_rotation)) as pdf:
        raw = pdf.get_page_chars_with_geometry(0)
        visible = pdf._extract_native_page(0).text_geometry
        page = pdf[0]
        expected = [c["char_idx"] for c in visible.chars]
        assert [c["char_idx"] for c in page.get_chars(visible_only=True)] == expected
        assert [c["char_idx"] for c in page.get_chars_with_geometry(visible_only=True).chars] == expected
    raw_text = "".join(char["char"] for char in raw.chars)
    visible_text = "".join(char["char"] for char in visible.chars)
    for text in ["HIDDEN_LAYER", "CLIP_ONLY", "TRANSPARENT", "OUTSIDE"]:
        assert text in raw_text
        assert text not in visible_text
    for text in ["VISIBLE", "WHITE_SMALL", "INSIDE", "M"]:
        assert text in visible_text
    originals = {char["char_idx"]: char for char in raw.chars}
    assert all(char["char"] == originals[char["char_idx"]]["char"] for char in visible.chars)
    assert all(char["origin"] == originals[char["char_idx"]]["origin"] for char in visible.chars)
    partially_visible = [char for char in visible.chars if char["char"] == "M"][-1]
    original = originals[partially_visible["char_idx"]]
    axis = 1 if (rotation + form_rotation) % 180 else 0
    assert (
        partially_visible["bbox"][axis + 2] - partially_visible["bbox"][axis]
        < original["bbox"][axis + 2] - original["bbox"][axis]
    )
    assert partially_visible["source_indices"] == original["source_indices"]


def _cell_clip_pdf(left_x: float = 74) -> bytes:
    """构造隐藏层、被实心矩形覆盖的文字，以及被左格裁剪但坐标落在右格的溢出字符。"""
    stream = BytesIO()
    painter = Canvas(stream, pagesize=(200, 240))
    run = painter.beginText(20, 220)
    run.setTextRenderMode(3)
    run.textOut("Hidden")
    painter.saveState()
    painter.drawText(run)
    painter.restoreState()
    painter.drawString(20, 180, "Covered")
    painter.saveState()
    painter.setFillColorRGB(1, 1, 1)
    painter.rect(15, 175, 70, 20, fill=1, stroke=0)
    painter.restoreState()

    painter.grid([20, 100, 180], [20, 80, 140])
    painter.setFont("Courier", 10)
    painter.saveState()
    clip = painter.beginPath()
    clip.rect(20, 80, 80, 60)
    painter.clipPath(clip, stroke=0, fillMode=0)
    painter.drawString(left_x, 105, "Left SPILL")
    painter.restoreState()
    painter.drawString(145, 105, "Right")
    painter.drawString(30, 45, "Value")
    painter.drawString(145, 45, "Total")
    painter.save()
    return stream.getvalue()


def test_visible_text_readers_share_snapshot_visibility() -> None:
    """字符、几何与文本快照使用相同的可见性规则，仅同一模式复用文本快照。"""
    with PDFDocument(_cell_clip_pdf()) as pdf:
        page = pdf[0]
        visible = page.get_text_snapshot(visible_only=True)
        ordinary = page.get_text_snapshot()
        snapshot = page.get_snapshot(visible_only=True)
        assert visible is not None and visible is snapshot._native_text
        assert ordinary is not None and ordinary is page.get_snapshot()._native_text
        assert visible is not ordinary
        for chars in (ordinary.materialize_geometry().chars, page.get_chars(), page.get_chars_with_geometry().chars):
            text = "".join(c["char"] for c in chars if c["char"].strip())
            assert text == "HiddenCoveredLeftSPILLRightValueTotal"
        for chars in (
            visible.materialize_geometry().chars,
            page.get_chars(visible_only=True),
            page.get_chars_with_geometry(visible_only=True).chars,
        ):
            assert "".join(c["char"] for c in chars if c["char"].strip()) == "LeftRightValueTotal"


def test_visible_readers_exclude_clipped_ink_even_when_layout_overlaps() -> None:
    """S 的排版框跨过裁剪边界，但墨迹完全在外，四个入口都应排除它。"""
    with PDFDocument(_cell_clip_pdf(left_x=69.9)) as pdf:
        page = pdf[0]
        spill = next(c for c in page.get_chars_with_geometry().chars if c["char"] == "S")
        assert spill["loose_bbox"][0] < 100 < spill["tight_bbox"][0]
        chars = page.get_chars(visible_only=True)
        assert all("loose_bbox" not in c and "tight_bbox" not in c for c in chars)
        snapshot = page.get_text_snapshot(visible_only=True)
        assert snapshot is not None
        expected = [(c["char_idx"], c["char"]) for c in page.get_chars_with_geometry(visible_only=True).chars]
        assert "".join(char for _, char in expected if char.strip()) == "LeftRightValueTotal"
        for visible in (chars, snapshot.materialize_geometry().chars, page.get_snapshot(visible_only=True).text_geometry.chars):
            assert [(c["char_idx"], c["char"]) for c in visible] == expected


def test_visible_snapshot_excludes_cell_overflow_from_adjacent_column() -> None:
    """验证可见快照在表格恢复前排除了越过单元格裁剪边界的文字。"""
    with PDFDocument(_cell_clip_pdf()) as pdf:
        page = pdf[0]
        bbox = (20, 100, 180, 220)
        ordinary = recover_table_region(prepare_table_page(page), bbox)
        visible = recover_table_region(prepare_table_page(page, snapshot=page.get_snapshot(visible_only=True)), bbox)
        assert ordinary is not None and "SPILL" in ordinary.html
        assert visible is not None and "<td>Left</td><td>Right</td>" in visible.html
        assert "SPILL" not in visible.html


def test_fully_hidden_layer_does_not_create_flash_text_blocks() -> None:
    """只有隐藏 OCR 文字的空白页不产生 Flash 正文，原始提取契约不变。"""
    from docvortex.analyzers.native import PdfModel

    stream = BytesIO()
    painter = Canvas(stream, pagesize=(200, 200))
    run = painter.beginText(20, 100)
    run.setTextRenderMode(3)
    run.textOut("Only invisible OCR text")
    painter.drawText(run)
    painter.save()
    with PDFDocument(stream.getvalue()) as pdf:
        assert "invisible" in "".join(char["char"] for char in pdf.get_page_chars(0))
        model = PdfModel().predict(pdf)
        assert not any(block["type"] in {"text", "paragraph_title", "equation", "table"} for block in model[0])
