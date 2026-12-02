"""单长页 PDF 的入口、像素、几何保护和资源合同回归，不依赖用户机器上的样本路径。"""

from collections import Counter
from contextlib import closing
from dataclasses import replace
import hashlib
from io import BytesIO
import math
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw
from pypdf import PdfReader, PdfWriter
from pypdf.generic import ArrayObject, DictionaryObject, FloatObject, NameObject, NumberObject
from reportlab.pdfgen.canvas import Canvas
from reportlab.lib.utils import ImageReader
import pytest

from docvortex._compute_backend import get_native
from docvortex.document.image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    prepare_image_pdf,
    replay_image_pdf,
)
from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf_pagination import prepare_long_page_pdf


def _native_pdf(*, pages: int = 1, height: int = 1900, blank: bool = False) -> bytes:
    """独立生成带文字、字号标题、留白插图和矢量内容的长页，提供保护区域反例。"""
    buffer = BytesIO()
    canvas = Canvas(buffer, pagesize=(300, height))
    for _ in range(pages):
        if not blank:
            for y in range(30, height - 30, 28):
                if 680 <= y <= 920 or 1150 <= y <= 1300:
                    continue
                canvas.setFont("Helvetica", 12)
                canvas.drawString(15, height - y, f"Original text row {y}: abc 123")
            canvas.setFont("Helvetica-Bold", 22)
            canvas.drawString(15, height - 750, "Section heading")
            canvas.setFont("Helvetica", 12)
            canvas.drawString(15, height - 795, "First body line belonging to heading")
            with Image.new("RGB", (220, 150), "white") as diagram:
                draw = ImageDraw.Draw(diagram)
                draw.rectangle((10, 5, 210, 20), fill="navy")
                draw.rectangle((10, 125, 210, 145), fill="navy")
                canvas.drawImage(ImageReader(diagram), 40, height - 1300, width=220, height=150)
        canvas.showPage()
    canvas.save()
    return buffer.getvalue()


def _long_image() -> bytes:
    """生成单张长图，后续既用于直接分页又封装成原生单图 PDF。"""
    with Image.new("RGB", (160, 1000), "white") as image, BytesIO() as buffer:
        draw = ImageDraw.Draw(image)
        for top in range(20, 980, 24):
            draw.text((12, top), f"Source row {top}", fill="black")
        image.save(buffer, format="PNG")
        return buffer.getvalue()


def _rewrite(data: bytes, change: str) -> bytes:
    """独立构造加密、旋转、裁剪、图层和表单 PDF，验证分支准入与可见坐标。"""
    with PdfWriter() as writer, BytesIO() as buffer:
        writer.append(PdfReader(BytesIO(data)))
        page = writer.pages[0]
        if change == "encrypted":
            writer.encrypt("secret")
        elif change == "rotate180":
            page.rotate(180)
        elif change in {"rotate90", "rotate270"}:
            # 旋转原内容和媒体框，让横置原始坐标在阅读器中仍为纵向长页。
            if change == "rotate90":
                page.add_transformation((0, 1, -1, 0, 1900, 0))
                page.rotate(90)
            else:
                page.add_transformation((0, -1, 1, 0, 0, 300))
                page.rotate(270)
            page.mediabox.upper_right = (1900, 300)
        elif change == "landscape":
            page.rotate(90)
        elif change == "crop":
            page.cropbox = ArrayObject([FloatObject(n) for n in (10, 5, 290, 1897)])
        elif change == "unit":
            page[NameObject("/UserUnit")] = NumberObject(2)
        elif change in {"form", "layers"}:
            writer._root_object[NameObject("/AcroForm" if change == "form" else "/OCProperties")] = DictionaryObject()
        writer.write(buffer)
        return buffer.getvalue()


def test_image_pdf_matches_direct_image_and_skips_rasterizer(monkeypatch) -> None:
    """长单图封装的 PDF 复用原图，生成字节和切点一致，不能触发原生重渲染。"""
    import docvortex.document.pdf_pagination as adapter

    def forbidden(*args, **kwargs):
        """若单图快路径意外调用渲染保护流程，立即使测试失败。"""
        pytest.fail("single image must not be rasterized again")

    monkeypatch.setattr(adapter, "_native_protection", forbidden)
    image = _long_image()
    source = prepare_image_pdf(image, pagination=ImagePaginationOptions(mode="none"))
    expected = prepare_image_pdf(image, pagination=ImagePaginationOptions())
    actual = prepare_long_page_pdf(source.pdf_bytes, pagination=ImagePaginationOptions())
    assert actual.status == "prepared" and actual.strategy == "extract_image"
    assert actual.plan.cuts == expected.plan.cuts and actual.pdf_bytes == expected.pdf_bytes
    assert actual.source_pdf_sha256 == hashlib.sha256(source.pdf_bytes).hexdigest()
    assert actual.render_scale is None and actual.protected_ranges == ()


@pytest.mark.parametrize("change", [None, "crop", "rotate180"])
def test_native_pdf_explicit_raster_preserves_pixels_and_replay(change) -> None:
    """所有派生页拼回原始渲染，无隐藏文字复制；旋转、裁剪也使用同一视觉坐标系。"""
    source = _native_pdf()
    if change:
        source = _rewrite(source, change)
    options = ImagePaginationOptions(dpi=96)
    result = prepare_long_page_pdf(source, pagination=options, render_max_width=320, native_strategy="raster")
    assert result.status == "prepared" and result.strategy == "render_page"
    assert result.plan.page_count > 1 and result.protected_ranges
    assert result.render_scale == pytest.approx(320 / result.source_page_size_pt[0])
    assert not any(a < cut < b for cut in result.plan.cuts[1:-1] for a, b in result.protected_ranges)
    assert replay_image_pdf(result.source_image_bytes, plan=result.plan).pdf_bytes == result.pdf_bytes
    reader = PdfReader(BytesIO(result.pdf_bytes))
    pixels = b"".join(page["/Resources"]["/XObject"]["/Image0"].get_data() for page in reader.pages)
    with PDFDocument(source) as document, document._open_page(0) as page:
        with closing(page.render(scale=result.render_scale, draw_annots=True)) as bitmap, bitmap.to_pil() as rendered:
            with rendered.convert("RGB") as rgb:
                assert pixels == rgb.tobytes()
    with PDFDocument(result.pdf_bytes) as document:
        assert all(document.page_char_count(i) == 0 for i in range(document.page_count))
    if change is None:
        # 插图有大块内部空白，保护必须覆盖整个对象；标题后的留白也不能成为切点。
        scale = result.render_scale
        assert not any(1150 * scale < cut < 1300 * scale for cut in result.plan.cuts[1:-1])
        assert any(a < 770 * scale < b for a, b in result.protected_ranges)


@pytest.mark.parametrize(
    "source,reason",
    [
        (_native_pdf(pages=2, height=400), "not_long"),
        (_native_pdf(height=400), "not_long"),
        (_rewrite(_native_pdf(), "landscape"), "not_long"),
        (_rewrite(_native_pdf(), "encrypted"), "encrypted_pdf"),
        (_rewrite(_native_pdf(), "unit"), "unsupported_user_unit"),
        (_rewrite(_native_pdf(), "form"), "document_layers_or_forms"),
        (_rewrite(_native_pdf(), "layers"), "document_layers_or_forms"),
    ],
    ids=["multi-page", "short", "landscape", "encrypted", "user-unit", "form", "layers"],
)
def test_unrelated_pdfs_remain_byte_identical(source, reason) -> None:
    """普通页、多页、加密及不支持结构原样返回，不能改变原生文档处理行为。"""
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.status == "not_applicable" and result.reason == reason
    assert result.pdf_bytes is source and result.plan is None


def test_disabled_no_safe_partition_and_repeated_preprocessing() -> None:
    """关闭分页和无安全切点时保留原件，已生成的多页 PDF 再次进入时不重复分页。"""
    source = _native_pdf()
    disabled = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(mode="none"))
    assert disabled.pdf_bytes is source and disabled.reason == "disabled"
    blank = _native_pdf(blank=True)
    no_safe = prepare_long_page_pdf(blank, pagination=ImagePaginationOptions())
    assert no_safe.pdf_bytes is blank and no_safe.reason == "no_safe_partition"
    assert no_safe.plan.status == "no_safe_partition"
    first = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    again = prepare_long_page_pdf(first.pdf_bytes, pagination=ImagePaginationOptions())
    assert again.pdf_bytes is first.pdf_bytes and again.reason == "not_long"


def test_pdf_document_uses_prepared_bytes_before_reading() -> None:
    """显式文档入口先分页再进行页数、渲染及下游读取；默认和禁用入口不改变原 PDF。"""
    source = _native_pdf()
    with PDFDocument(source) as original:
        assert original.bytes is source and original.page_count == 1 and original.pagination_result is None
    options = ImagePaginationOptions(dpi=72)
    expected = prepare_long_page_pdf(source, pagination=options)
    with PDFDocument(source, pagination=options) as document:
        assert document.bytes == expected.pdf_bytes and document.page_count == expected.plan.page_count
        assert document.pagination_result.strategy == "vector_split"
        assert document.page_size(0)[0] == 300
    with PDFDocument(source, pagination=replace(options, mode="none")) as disabled:
        assert disabled.bytes is source and disabled.page_count == 1


def test_budgets_are_enforced_before_rendering(monkeypatch) -> None:
    """不足的像素预算必须在位图分配前失败，不能降清晰度或吞成不适用。"""
    import pypdfium2

    def forbidden(*args, **kwargs):
        """任何预算检查后的意外渲染都会触发失败。"""
        pytest.fail("rasterizer called before budget rejection")

    monkeypatch.setattr(pypdfium2.PdfPage, "render", forbidden)
    with pytest.raises(ImagePaginationLimitError, match="max_source_pixels"):
        prepare_long_page_pdf(_native_pdf(), pagination=ImagePaginationOptions(max_source_pixels=100))


@pytest.mark.parametrize("payload", [b"not PDF", b"%PDF-1.4\ntruncated"])
def test_malformed_pdf_is_an_error(payload) -> None:
    """损坏文件抛出可识别的错误，不冒充普通不适用输入。"""
    with pytest.raises(ValueError, match="PDF"):
        prepare_long_page_pdf(payload, pagination=ImagePaginationOptions())


def test_native_ranges_are_hard_constraints_and_validated() -> None:
    """构造原始算法会切开的区间，确认全局规划重选切点且跨界参数被拒绝。"""
    with Image.open(BytesIO(_long_image())) as image:
        args = (image.tobytes(), image.width, image.height, 2**0.5, 8_000_000, 20_000, 2_000_000, 1_000)
    native = get_native()
    ordinary = native.image_partition_plan(*args)
    cut = ordinary[0][1]
    protected = native.image_partition_plan(*args, protected_ranges=[(cut - 20, cut + 20)])
    assert len(protected[0]) > 2 and all(not cut - 20 < y < cut + 20 for y in protected[0])
    assert native.image_partition_plan(*args, protected_ranges=[]) == ordinary
    assert native.image_partition_plan(*args, protected_ranges=[(0, 1000)])[0] == [0, 1000]
    with pytest.raises(ValueError, match="protection"):
        native.image_partition_plan(*args, protected_ranges=[(10, 1001)])
    with pytest.raises(MemoryError, match="protection"):
        native.image_partition_plan(*args, protected_ranges=[(10, 20)] * 100_001)


def test_long_native_render_uses_bounded_stripes_and_preserves_tail(monkeypatch) -> None:
    """超过三万像素时仍用短位图渲染，并独立核对远端文字及条带接缝，防止字体漏画。"""
    import pypdfium2
    from docvortex.document.pdf_pagination import _render_page_image

    source = _native_pdf(height=26000)
    original_render = pypdfium2.PdfPage.render
    dimensions = []

    def tracked(page, *args, **kwargs):
        """记录每次原生位图分配尺寸，不能退回巨幅位图再裁剪。"""
        bitmap = original_render(page, *args, **kwargs)
        dimensions.append((bitmap.width, bitmap.height))
        return bitmap

    monkeypatch.setattr(pypdfium2.PdfPage, "render", tracked)
    scale = 4 / 3
    with PDFDocument(source) as doc, doc._open_page(0) as page:
        height = math.ceil(page.get_height() * scale)
        payload = _render_page_image(page, scale, 400, height)
        assert len(dimensions) > 1 and max(h for _, h in dimensions) <= 4100
        with Image.open(BytesIO(payload)) as result:
            for top, bottom in [(4050, 4140), (32720, 32840), (height - 400, height)]:
                crop = (0, math.nextafter((height - bottom) / scale, 0), 0, math.nextafter(top / scale, 0))
                with closing(original_render(page, scale=scale, crop=crop, draw_annots=True)) as bitmap:
                    with bitmap.to_pil() as expected, expected.convert("RGB") as rgb:
                        with result.crop((0, top, 400, bottom)) as actual:
                            assert actual.tobytes() == rgb.tobytes()


def test_real_browser_pdf_rasterized_then_wrapped_as_one_image_pdf() -> None:
    """真实原生长页先变成单长图及单图 PDF，再适配时应走提图路径且与直接长图完全等价。"""
    from docvortex.document.pdf_pagination import _render_page_image

    source = (Path(__file__).parent / "fixtures/long_page_pdf/qq-browser-physics91.pdf").read_bytes()
    options = ImagePaginationOptions(dpi=96)
    scale = options.dpi / 72
    with PDFDocument(source) as document, document._open_page(0) as page:
        width, height = math.ceil(page.get_width() * scale), math.ceil(page.get_height() * scale)
        image = _render_page_image(page, scale, width, height)
    wrapped = prepare_image_pdf(image, pagination=replace(options, mode="none"))
    reader = PdfReader(BytesIO(wrapped.pdf_bytes))
    assert len(reader.pages) == 1 and not reader.pages[0].extract_text()
    objects = reader.pages[0]["/Resources"]["/XObject"]
    assert len(objects) == 1
    obj = next(iter(objects.values())).get_object()
    assert obj["/Subtype"] == "/Image" and (obj["/Width"], obj["/Height"]) == (width, height)
    expected = prepare_image_pdf(image, pagination=options)
    result = prepare_long_page_pdf(wrapped.pdf_bytes, pagination=options)
    assert result.status == "prepared" and result.strategy == "extract_image"
    assert result.render_scale is None and result.protected_ranges == ()
    assert result.pdf_bytes == expected.pdf_bytes and result.plan.cuts == expected.plan.cuts
    digest = hashlib.sha256()
    for page in PdfReader(BytesIO(result.pdf_bytes)).pages:
        digest.update(page["/Resources"]["/XObject"]["/Image0"].get_data())
    assert digest.hexdigest() == wrapped.plan.normalized_sha256 == result.plan.normalized_sha256
    # 纯图片路径不能借用原生保护框；用独立源区间验证两行标题和首行正文不再分离。
    assert not any(1286 * scale < cut < 1616 * scale for cut in result.plan.cuts[1:-1])


@pytest.mark.parametrize("width", [True, 0, -1, 63, 1440.5])
def test_invalid_render_width_is_rejected(width) -> None:
    """拒绝模糊或过小的渲染宽度，不在图像分配阶段才报告错误。"""
    with pytest.raises(ValueError, match="render_max_width"):
        prepare_long_page_pdf(_native_pdf(), pagination=ImagePaginationOptions(), render_max_width=width)


def _visible_text(document):
    """统计各页非空白字符，并独立拒绝落在页外的幽灵字符。"""
    chars = Counter()
    for i in range(document.page_count):
        _, height = document.page_size(i)
        for char in document.get_page_chars(i):
            if char["char"].strip():
                box = char["bbox"]
                assert -2 <= (box[1] + box[3]) / 2 <= height + 2
                chars[char["char"]] += 1
    return chars


@pytest.mark.parametrize("change", [None, "crop", "rotate180", "rotate90", "rotate270"])
def test_native_pdf_preserves_vector_text_and_rendering(change):
    """按原页独立渲染核对每片像素、字符、页框与保护区，覆盖各正交旋转。"""
    source = _native_pdf()
    if change:
        source = _rewrite(source, change)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split", result.vector_fallback_reason
    assert result.output_page_count == result.plan.page_count > 1
    assert result.source_image_bytes is None
    assert not any(a < cut < b for cut in result.plan.cuts for a, b in result.protected_ranges)
    if change is None:
        assert any(a < 770 < b for a, b in result.protected_ranges)
        assert not any(1150 < cut < 1300 for cut in result.plan.cuts)
    with PDFDocument(source) as original, PDFDocument(result.pdf_bytes) as split:
        assert split.classify() == "txt" and _visible_text(original) == _visible_text(split)
        with original._open_page(0) as page, closing(page.render(scale=1)) as bmp, bmp.to_pil() as image:
            for m in result.page_mappings:
                top, bottom = m.source_y_range_pt
                with split._open_page(m.output_page_index) as part, closing(part.render(scale=1)) as b, b.to_pil() as actual:
                    expected = np.asarray(image)[int(top):int(bottom)]
                    assert np.abs(np.asarray(actual).astype(int) - expected).max() <= 2


def _nested_text_pdf():
    """构造包含两层 Form 的长页，在内层绘制可提取文字。"""
    buffer = BytesIO()
    canvas = Canvas(buffer, pagesize=(300, 1900))
    canvas.beginForm("inner", 0, 0, 300, 60)
    canvas.drawString(10, 20, "nested text")
    canvas.endForm()
    canvas.beginForm("outer", 0, 0, 300, 60)
    canvas.doForm("inner")
    canvas.endForm()
    for y in range(20, 1850, 30):
        canvas.saveState()
        canvas.translate(0, y)
        canvas.doForm("outer")
        canvas.restoreState()
    canvas.save()
    return buffer.getvalue()


def test_native_pdf_raster_fallback_and_explicit_raster():
    """含嵌套文字的 Form 自动回退，严格模式保持原件，强制栅格可精确重放。"""
    source = _nested_text_pdf()
    options = ImagePaginationOptions(dpi=72)
    auto = prepare_long_page_pdf(source, pagination=options)
    forced = prepare_long_page_pdf(source, pagination=options, native_strategy="raster")
    strict = prepare_long_page_pdf(source, pagination=options, native_strategy="vector")
    assert strict.reason == "vector_split_unsupported" and strict.pdf_bytes is source
    assert auto.vector_fallback_reason == strict.vector_fallback_reason == "text_in_form"
    assert forced.vector_fallback_reason is None and forced.pdf_bytes == auto.pdf_bytes
    assert auto.strategy == "render_page" and auto.output_page_count > 1
    assert replay_image_pdf(auto.source_image_bytes, plan=auto.plan).pdf_bytes == auto.pdf_bytes


def _mixed_pdf(*long_pages):
    """在待测页两侧各放一页含不同文字的 A4 原件，便于检查页序及直通内容。"""
    data = BytesIO()
    canvas = Canvas(data, pagesize=(595, 842))
    for s in ("First A4 page", "Last A4 page"):
        canvas.drawString(30, 780, s)
        canvas.showPage()
    canvas.save()
    normal = PdfReader(data)
    with PdfWriter() as writer, BytesIO() as out:
        writer.add_page(normal.pages[0])
        for pdf in long_pages:
            writer.add_page(PdfReader(BytesIO(pdf)).pages[0])
        writer.add_page(normal.pages[1])
        writer.write(out)
        return out.getvalue()


def test_multipage_pdf_splits_only_long_pages_and_preserves_normal_pages():
    """普通原页保持原流，长页按视觉坐标连续覆盖，二次调用保持字节身份。"""
    source = _mixed_pdf(_native_pdf())
    options = ImagePaginationOptions(dpi=72)
    result = prepare_long_page_pdf(source, pagination=options)
    assert result.strategy == "vector_split" and result.source_page_count == 3
    assert result.output_page_count == len(result.page_mappings) > 3 and result.plan is None
    orig, split = (PdfReader(BytesIO(pdf)) for pdf in (source, result.pdf_bytes))
    mappings = result.page_mappings
    for i in (0, -1):
        assert orig.pages[i].extract_text() == split.pages[i].extract_text()
        assert orig.pages[i].mediabox == split.pages[i].mediabox
        assert orig.pages[i].get_contents().get_data() == split.pages[i].get_contents().get_data()
        assert mappings[i].strategy == "passthrough" and mappings[i].source_page_index == (0 if i == 0 else 2)
        assert mappings[i].source_y_range_pt == (0, 842)
    bottom = 0
    for i, m in enumerate(mappings[1:-1]):
        assert (m.output_page_index, m.source_page_index, m.slice_index, m.strategy) == (i + 1, 1, i, "vector_split")
        assert m.source_y_range_pt[0] == bottom
        bottom = m.source_y_range_pt[1]
        assert split.pages[i + 1].mediabox.height == bottom - m.source_y_range_pt[0]
    assert bottom == 1900
    with PDFDocument(source) as original, PDFDocument(result.pdf_bytes) as derived:
        assert _visible_text(original) == _visible_text(derived)
    again = prepare_long_page_pdf(result.pdf_bytes, pagination=options)
    assert again.reason == "not_long" and again.pdf_bytes is result.pdf_bytes


def test_multipage_normal_pdf_remains_byte_identical():
    """全普通多页输入不重写容器，仍返回源页数和输出页数。"""
    source = _mixed_pdf()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.pdf_bytes is source and result.reason == "not_long"
    assert result.source_page_count == result.output_page_count == 2


def test_multipage_reports_mixed_strategies():
    """一份源文档可同时含单图和原生长页，所有派生页都保留真实来源策略。"""
    scan = prepare_image_pdf(_long_image(), pagination=ImagePaginationOptions(mode="none"))
    source = _mixed_pdf(scan.pdf_bytes, _native_pdf())
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.strategy == "mixed"
    assert {m.source_page_index: m.strategy for m in result.page_mappings} == {
        0: "passthrough", 1: "extract_image", 2: "vector_split", 3: "passthrough",
    }


def test_native_protection_ignores_text_enclosing_background_box_and_separates_columns():
    """完整卡片可在行间分页；左栏标题只与左栏首行一起保护。"""
    from docvortex.document.pdf_pagination import _heading_boxes

    buffer = BytesIO()
    canvas = Canvas(buffer, pagesize=(400, 2800))
    canvas.setFillColorRGB(0.96, 0.96, 0.96)
    canvas.rect(10, 100, 380, 2500, stroke=0, fill=1)
    canvas.setFillColorRGB(0, 0, 0)
    canvas.setFont("Helvetica-Bold", 20)
    canvas.drawString(20, 2540, "Heading")
    canvas.setFont("Helvetica", 11)
    canvas.drawString(260, 2515, "Other column")
    for i in range(30):
        canvas.drawString(20, 2495 - i * 73, f"Left column {i}")
    canvas.save()
    source = buffer.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split" and any(400 < cut < 2500 for cut in result.plan.cuts)
    with PDFDocument(source) as doc:
        headings = _heading_boxes(doc.get_page_chars(0))
        assert len(headings) == 1 and headings[0][2] < 220 and headings[0][3] >= 305


def _render_window(doc, index, width, height, scale_x, scale_y, offset):
    """在固定设备像素网格上独立渲染局部窗口，消除短页高度向上取整带来的采样相位差。"""
    import pypdfium2 as pdfium
    import pypdfium2.raw as raw

    with doc._open_page(index) as page, closing(pdfium.PdfBitmap.new_native(width, height, raw.FPDFBitmap_BGR)) as bmp:
        bmp.fill_rect((255, 255, 255, 255), 0, 0, width, height)
        matrix = raw.FS_MATRIX(scale_x, 0, 0, scale_y, 0, offset)
        clip = raw.FS_RECTF(0, 0, width, height)
        raw.FPDF_RenderPageBitmapWithMatrix(bmp, page, matrix, clip, raw.FPDF_ANNOT)
        with bmp.to_pil() as image:
            return np.array(image)


def _formula12_images(source, result):
    """在原文 96 DPI 的第（12）式及接缝窗口重建各页，返回独立参考和派生渲染。"""
    top, bottom = 43300, 44600
    scale = 4 / 3
    with PDFDocument(source) as original, PDFDocument(result.pdf_bytes) as split, original._open_page(0) as page:
        src_height = math.ceil(page.get_height() * scale)
        width = math.ceil(page.get_width() * scale)
        sy = src_height / page.get_height()
        crop = (0, math.nextafter((src_height - bottom) / scale, 0), 0, math.nextafter(top / scale, 0))
        with closing(page.render(scale=scale, crop=crop, draw_annots=True)) as bmp, bmp.to_pil() as reference:
            expected = np.array(reference)
        actual = np.full_like(expected, 255)
        for m in result.page_mappings:
            start, end = m.source_y_range_pt
            a = max(top, round(start * sy))
            b = min(bottom, round(end * sy))
            if b > a:
                actual[a - top:b - top] = _render_window(
                    split, m.output_page_index, width, b - a, scale, sy, start * sy - a,
                )
    return expected, actual


def test_real_browser_pdf_vector_split_preserves_text_and_far_end_formulas():
    """核验真实浏览器 CID 文字守恒、保护区、紧凑体积与后半段公式的局部渲染。"""
    source = (Path(__file__).parent / "fixtures/long_page_pdf/qq-browser-physics91.pdf").read_bytes()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.strategy == "vector_split", result.vector_fallback_reason
    assert result.output_page_count == result.plan.page_count > 1
    assert len(result.pdf_bytes) < 2.5 * len(source)
    for a, b in [(1286, 1616), (23161, 23649)]:
        assert all(not a < m.source_y_range_pt[0] < b for m in result.page_mappings)
    with PDFDocument(source) as original, PDFDocument(result.pdf_bytes) as split:
        assert split.classify() == "txt" and _visible_text(original) == _visible_text(split)
        # PDFium 自动插入的 CR/LF 在每个新页末尾省略，原文字符与这些分隔符分别核对。
        assert sum(split.page_char_count(i) for i in range(split.page_count)) == original.page_char_count(0) - 2 * (split.page_count - 1)
    expected, actual = _formula12_images(source, result)
    diff = np.abs(expected.astype(int) - actual)
    assert np.count_nonzero(expected < 100) > 5000
    assert diff.max() <= 2


def test_vector_text_state_across_blocks_and_multiline_show_operations():
    """同一 BT 跨多个切点时，省略的单双引号仍正确行进，跨 ET 的字号和间距仍有效。"""
    from pypdf.generic import DecodedStreamObject

    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        lines = [b"BT /F1 12 Tf 28 TL ET", b"BT 1 0 0 1 15 1870 Tm (first line) Tj"]
        for i in range(60):
            text = f"(unique row {i:02d})".encode()
            lines.append(text + b" '" if i % 2 else b'1 0.2 ' + text + b' "')
        lines.append(b"ET BT 1 0 0 1 22 100 Tm [(final) -125 ( line)] TJ ET")
        stream = DecodedStreamObject()
        stream.set_data(b"\n".join(lines))
        page[NameObject("/Contents")] = writer._add_object(stream.flate_encode())
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split", result.vector_fallback_reason
    with PDFDocument(source) as orig, PDFDocument(result.pdf_bytes) as split:
        assert _visible_text(orig) == _visible_text(split)
    reader = PdfReader(BytesIO(result.pdf_bytes))
    assert len({p.raw_get("/Resources").idnum for p in reader.pages}) == 1


def test_vector_verification_failure_uses_raster_fallback(monkeypatch):
    """故意传入缺少源文字的候选切片，确认真实自检可触发有诊断的回退。"""
    from docvortex.document import _vector_pdf

    source = _native_pdf()
    good_build = _vector_pdf.build_slices

    def missing_text(page, reader, cuts, budget):
        """保持候选的页框与页数，清空一片的绘制流以模拟文字丢失。"""
        candidate = good_build(page, reader, cuts, budget)
        with PdfWriter() as writer, BytesIO() as buffer:
            writer.append(PdfReader(BytesIO(candidate)))
            del writer.pages[1]["/Contents"]
            writer.write(buffer)
            return buffer.getvalue()

    monkeypatch.setattr(_vector_pdf, "build_slices", missing_text)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "render_page" and result.vector_fallback_reason == "character_mismatch"


def test_multipage_strict_mode_and_unsplittable_pages_return_original():
    """多个候选均无切点或严格模式在后页遇到 Form 时，不能提交半份派生文档。"""
    options = ImagePaginationOptions(dpi=72)
    blank = _mixed_pdf(_native_pdf(blank=True))
    result = prepare_long_page_pdf(blank, pagination=options)
    assert result.reason == "no_safe_partition" and result.pdf_bytes is blank
    assert result.output_page_count == result.source_page_count == 3
    mixed = _mixed_pdf(_native_pdf(), _nested_text_pdf())
    strict = prepare_long_page_pdf(mixed, pagination=options, native_strategy="vector")
    assert strict.reason == "vector_split_unsupported" and strict.pdf_bytes is mixed
    assert strict.vector_fallback_reason == "page 2: text_in_form"
    with pytest.raises(ImagePaginationLimitError, match="max_pages"):
        prepare_long_page_pdf(_mixed_pdf(_native_pdf()), pagination=replace(options, max_pages=5))


def test_nontext_form_matrix_and_clip_preserve_native_drawing():
    """共享图形 Form 的局部矩阵与裁剪路径按原页渲染，页外 Do 不进入该切片。"""
    stream = BytesIO()
    canvas = Canvas(stream, pagesize=(300, 1900))
    canvas.beginForm("icon", 0, 0, 100, 100)
    canvas.endForm()
    for y in range(25, 1870, 30):
        canvas.drawString(12, y, f"Body {y}")
    canvas.saveState()
    path = canvas.beginPath()
    path.rect(160, 750, 80, 65)
    canvas.clipPath(path, stroke=0)
    canvas.translate(195, 745)
    canvas.rotate(15)
    canvas.doForm("icon")
    canvas.restoreState()
    canvas.save()
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(stream).pages[0])
        from pypdf.generic import DecodedStreamObject

        # ReportLab 默认为每个 Form 写入 BT 字体前导；本反例只含矩形绘制操作。
        objects = page["/Resources"]["/XObject"]
        name = next(iter(objects))
        icon = DecodedStreamObject()
        for key in ("/Type", "/Subtype", "/BBox", "/Resources"):
            icon[NameObject(key)] = objects[name][key]
        icon.set_data(b"0.2 0.4 0.7 rg 4 5 88 90 re f")
        objects[name] = writer._add_object(icon)
        icon[NameObject("/Matrix")] = ArrayObject([FloatObject(v) for v in (1, 0, 0, 1, -20, 0)])
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split", result.vector_fallback_reason
    pages = PdfReader(BytesIO(result.pdf_bytes)).pages
    assert sum(op == b"Do" for p in pages for _, op in p.get_contents().operations) == 1
    with PDFDocument(source) as orig, PDFDocument(result.pdf_bytes) as split:
        with orig._open_page(0) as p, closing(p.render(scale=1)) as bmp, bmp.to_pil() as whole:
            for m in result.page_mappings:
                a, b = map(int, m.source_y_range_pt)
                with split._open_page(m.output_page_index) as page, closing(page.render(scale=1)) as bmp, bmp.to_pil() as actual:
                    assert np.abs(np.asarray(whole)[a:b].astype(int) - np.asarray(actual)).max() <= 2


def test_partial_character_at_crop_edge_keeps_visible_fragment():
    """裁剪框仅露出首行下缘时，栅格回退仍保留原页可见的半截字符。"""
    with PdfWriter() as writer, BytesIO() as buffer:
        page = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        page.cropbox.upper_right = (300, 1872)
        writer.write(buffer)
        source = buffer.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "render_page" and result.vector_fallback_reason == "partially_cropped_character"
    with PDFDocument(source) as doc, doc._open_page(0) as page, closing(page.render(scale=1)) as bmp:
        with bmp.to_pil() as reference, Image.open(BytesIO(result.source_image_bytes)) as raster:
            assert np.array_equal(np.asarray(reference), np.asarray(raster))


@pytest.mark.parametrize("strategy", ["auto", "raster"])
def test_fractional_crop_uses_pdfium_pixel_grid(strategy):
    """小数裁剪框使用 PDFium 自身的像素网格，视觉映射仍覆盖完整原页。"""
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        page.cropbox = ArrayObject([FloatObject(v) for v in (0.3, 0, 290, 1800)])
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=144), render_max_width=280,
                                   native_strategy=strategy)
    assert result.status == "prepared"
    assert result.page_mappings[0].source_y_range_pt[0] == 0
    assert result.page_mappings[-1].source_y_range_pt[1] == 1800
    if strategy == "raster":
        with PDFDocument(source) as doc, doc._open_page(0) as page:
            with closing(page.render(scale=result.render_scale)) as bmp, bmp.to_pil() as expected:
                with Image.open(BytesIO(result.source_image_bytes)) as actual, expected.convert("RGB") as rgb:
                    assert actual.size == rgb.size and actual.tobytes() == rgb.tobytes()


def test_pdf_byte_budget_only_applies_to_enabled_long_pages(monkeypatch):
    """缩小输入预算，验证普通大文件直通、关闭分页不打开文件、长页才报预算错误。"""
    from docvortex.document import pdf_pagination as adapter

    monkeypatch.setattr(adapter, "_MAX_PDF_BYTES", 1)
    monkeypatch.setattr(adapter, "PdfReader", lambda *_a, **_kw: pytest.fail("unexpected pypdf parse"))
    options = ImagePaginationOptions()
    normal, long = _native_pdf(height=400), _native_pdf()
    result = prepare_long_page_pdf(normal, pagination=options)
    assert result.pdf_bytes is normal and result.reason == "not_long" and result.source_page_count == 1
    with pytest.raises(ImagePaginationLimitError, match="byte budget"):
        prepare_long_page_pdf(long, pagination=options)
    monkeypatch.setattr(PDFDocument, "__init__", lambda *_a, **_kw: pytest.fail("unexpected PDFium open"))
    assert prepare_long_page_pdf(long, pagination=replace(options, mode="none")).reason == "disabled"


@pytest.mark.parametrize(("limit", "value", "reason"), [
    ("_MAX_STREAM", 16, "content_byte_budget"),
    ("_MAX_OPS", 2, "content_operation_budget"),
    ("_MAX_STREAM_COUNT", 0, "content_stream_count"),
])
@pytest.mark.parametrize("strategy", ["auto", "vector", "raster"])
def test_content_budget_checked_before_native_analysis(monkeypatch, limit, value, reason, strategy):
    """用小预算核对显式和自动路径，遇到不支持的页面组也必须先拒绝超额流。"""
    import pypdfium2
    from docvortex.document import _vector_pdf

    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        page[NameObject("/Group")] = DictionaryObject({NameObject("/S"): NameObject("/Transparency")})
        writer.write(out)
        data = out.getvalue()
    monkeypatch.setattr(_vector_pdf, limit, value)
    monkeypatch.setattr(pypdfium2.PdfPage, "render", lambda *_a, **_kw: pytest.fail("unexpected render"))
    with pytest.raises(ImagePaginationLimitError, match=reason):
        prepare_long_page_pdf(data, pagination=ImagePaginationOptions(), native_strategy=strategy)


def test_slice_byte_budget_propagates_after_planning(monkeypatch):
    """候选切片过大须返回预算错误，不能再次栅格化。"""
    from docvortex.document import _vector_pdf

    monkeypatch.setattr(_vector_pdf, "_MAX_SLICE_BYTES", 32)
    with pytest.raises(ImagePaginationLimitError, match="slice_content_byte_budget"):
        prepare_long_page_pdf(_native_pdf(), pagination=ImagePaginationOptions())


@pytest.mark.parametrize("multi", [False, True])
def test_output_copies_string_metadata_and_passthrough_physical_points(multi):
    """原件安全描述字段保留，直通页的映射使用用户单位换算后的物理点数。"""
    info = {f"/{key}": f"原件 {key}" for key in ("Title", "Author", "Subject", "Keywords", "Creator")}
    with PdfWriter() as writer, BytesIO() as out:
        writer.append(PdfReader(BytesIO(_mixed_pdf(_native_pdf()) if multi else _native_pdf())))
        if multi:
            writer.pages[0][NameObject("/UserUnit")] = writer._add_object(NumberObject(2))
        writer.add_metadata(info)
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.status == "prepared" and result.strategy == "vector_split"
    metadata = PdfReader(BytesIO(result.pdf_bytes)).metadata
    assert all(metadata[k] == v for k, v in info.items())
    if multi:
        assert result.page_mappings[0].source_y_range_pt == (0, 1684)


def test_vector_slices_share_fonts_and_images_across_source_pages():
    """跨原页核对字体和插图的目标对象编号，同一源流在整个输出文件只克隆一次。"""
    source = _native_pdf(pages=2)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split"
    assert {m.source_page_index for m in result.page_mappings if m.strategy == "vector_split"} == {0, 1}
    pages = PdfReader(BytesIO(result.pdf_bytes)).pages
    for kind in ("/Font", "/XObject"):
        ids = [tuple(sorted((key, ref.idnum) for key, ref in page["/Resources"][kind].items())) for page in pages]
        assert ids[0] and len(set(ids)) == 1


@pytest.mark.parametrize("kind", ["decoded", "ascii85", "opaque"])
def test_stream_preflight_never_renders_unmeasured_content(monkeypatch, kind):
    """使用正常内容和缩小的预算，分别检查解压量、ASCII85 中间量及无法计量的流。"""
    import base64
    import zlib
    import pypdfium2
    from pypdf.generic import EncodedStreamObject
    from docvortex.document import _vector_pdf

    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        stream = EncodedStreamObject()
        raw = b"% comment\n" * 32 + b"q Q"
        if kind == "decoded":
            stream._data = zlib.compress(raw)
            stream[NameObject("/Filter")] = NameObject("/FlateDecode")
        elif kind == "ascii85":
            # PDF 允许空字符作为空白，零压缩级别保留该序列的 ASCII85 简写。
            stream._data = base64.a85encode(zlib.compress(b"q " + bytes(32) + b" Q", level=0)) + b"~>"
            assert b"z" in stream._data
            stream[NameObject("/Filter")] = ArrayObject([NameObject("/ASCII85Decode"), NameObject("/FlateDecode")])
        else:
            stream._data = raw.hex().encode() + b">"
            stream[NameObject("/Filter")] = NameObject("/ASCIIHexDecode")
        page[NameObject("/Contents")] = writer._add_object(stream)
        writer.write(out)
        data = out.getvalue()
    monkeypatch.setattr(_vector_pdf, "_MAX_STREAM", len(stream._data))
    monkeypatch.setattr(pypdfium2.PdfPage, "render", lambda *_a, **_kw: pytest.fail("unexpected render"))
    if kind == "opaque":
        result = prepare_long_page_pdf(data, pagination=ImagePaginationOptions())
        assert result.reason == "content_preflight_unsupported" and result.pdf_bytes is data
    else:
        with pytest.raises(ImagePaginationLimitError, match="ascii85_byte_budget" if kind == "ascii85" else "content_byte_budget"):
            prepare_long_page_pdf(data, pagination=ImagePaginationOptions())
