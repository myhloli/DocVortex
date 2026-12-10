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
from pypdf.generic import (
    ArrayObject,
    BooleanObject,
    DecodedStreamObject,
    DictionaryObject,
    FloatObject,
    NameObject,
    NullObject,
    NumberObject,
)
from reportlab.pdfgen.canvas import Canvas
from reportlab.lib.utils import ImageReader
import pytest

from docvortex._compute_backend import get_native
from docvortex.document.image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    prepare_image_pdf,
    prepare_single_image_pdf,
    replay_image_pdf,
)
from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf_pagination import preflight_long_page_pdf, prepare_long_page_pdf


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
        elif change == "owner_encrypted":
            writer.encrypt("", owner_password="owner")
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
        elif change == "reversed_boxes":
            page.mediabox = ArrayObject([NumberObject(n) for n in (300, 1900, 0, 0)])
            page.cropbox = ArrayObject([NumberObject(n) for n in (10, 1897, 290, 5)])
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


def test_single_image_planner_error_propagates(monkeypatch):
    """单图已经提取后，分页器的内部异常应保留原始类型。"""
    from docvortex.document import _single_image_pdf

    def broken_planner(*args, **kwargs):
        """模拟分页器访问缺失的内部字段。"""
        raise KeyError("planner_bug")

    source = prepare_image_pdf(_long_image(), pagination=ImagePaginationOptions(mode="none"))
    monkeypatch.setattr(_single_image_pdf, "_prepare_image_pdf", broken_planner)
    with pytest.raises(KeyError, match="planner_bug"):
        prepare_long_page_pdf(source.pdf_bytes, pagination=ImagePaginationOptions())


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
        (_rewrite(_native_pdf(), "owner_encrypted"), "encrypted_pdf"),
        (_rewrite(_native_pdf(), "unit"), "unsupported_user_unit"),
        (_rewrite(_native_pdf(), "form"), "document_layers_or_forms"),
    ],
    ids=["multi-page", "short", "landscape", "encrypted", "owner-encrypted", "user-unit", "form"],
)
def test_unrelated_pdfs_remain_byte_identical(source, reason) -> None:
    """普通页、多页、加密及不支持结构原样返回，不能改变原生文档处理行为。"""
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.status == "not_applicable" and result.reason == reason
    assert result.pdf_bytes is source and result.plan is None
    assert preflight_long_page_pdf(source, pagination=ImagePaginationOptions()) == result


@pytest.mark.parametrize("location", ["resources", "xobjects", "object"])
def test_normal_page_with_null_image_resources_stays_unchanged(location):
    """普通页的资源、图像字典或其唯一条目为空时，留白单图探测应直接跳过。"""
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_blank_page(300, 450)
        if location == "resources":
            page[NameObject("/Resources")] = NullObject()
        else:
            obj = DictionaryObject({NameObject("/I"): NullObject()}) if location == "object" else NullObject()
            page["/Resources"][NameObject("/XObject")] = obj
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.pdf_bytes is source and result.status == "not_applicable" and result.reason == "not_long"


@pytest.mark.parametrize("key,entry", [("/Perms", "/UR3"), ("/AcroForm", "/XFA")])
@pytest.mark.parametrize("strategy", ["auto", "vector", "raster"])
def test_catalog_permissions_and_xfa_preserve_original(key, entry, strategy):
    """目录中有使用权签名或 XFA 表单时，所有策略都应直接返回整个原件。"""
    with PdfWriter() as writer, BytesIO() as out:
        writer.append(PdfReader(BytesIO(_mixed_pdf(_native_pdf()))))
        value = _stream(b"<xfa/>") if entry == "/XFA" else DictionaryObject({NameObject("/Type"): NameObject("/Sig")})
        writer.root_object[NameObject(key)] = DictionaryObject({NameObject(entry): writer._add_object(value)})
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(), native_strategy=strategy)
    assert result.reason == "document_layers_or_forms" and result.pdf_bytes is source
    assert preflight_long_page_pdf(source, pagination=ImagePaginationOptions(), native_strategy=strategy) == result


@pytest.mark.parametrize("location", ["dictionaries", "catalog", "graphics_state"])
def test_null_optional_dictionaries_allow_vector_split(location):
    """目录、资源字典及未用图形状态的空值均不应阻止矢量分页。"""
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        if location == "catalog":
            writer.root_object[NameObject("/OCProperties")] = NullObject()
            writer.add_blank_page(300, 450)
        elif location == "graphics_state":
            page["/Resources"][NameObject("/ExtGState")] = DictionaryObject({NameObject("/G0"): NullObject()})
        else:
            for key in ("/Pattern", "/ExtGState"):
                page["/Resources"][NameObject(key)] = NullObject()
            for key in ("/AcroForm", "/Perms"):
                writer.root_object[NameObject(key)] = NullObject()
        writer.write(out)
        source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72), native_strategy="vector")
    assert result.strategy == "vector_split" and result.output_page_count > 1
    assert "/OCProperties" not in PdfReader(BytesIO(result.pdf_bytes)).root_object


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


def _structure_pdf(defect, *heights, prefix=b""):
    """直接写入对象及其实际偏移，按需在目录、末页或文件尾引入单项结构缺陷。"""
    catalog = {
        "page_mode": b"/PageMode /UseNone /PageMode /UseOutlines",
        "page_layout": b"/PageLayout /SinglePage /PageLayout /SinglePage",
        "viewer_preferences": b"/ViewerPreferences << /HideToolbar true >> /ViewerPreferences << /FitWindow true >>",
        "broken_form": b"/AcroForm 9 0 R",
        "empty_form": b"/AcroForm << /Fields [] >>",
    }.get(defect, b"")
    kids = b" ".join(b"%d 0 R" % (5 + 2 * i) for i in range(len(heights)))
    descriptor = b""
    if defect in ("font_descriptor", "font_stream_length"):
        descriptor = b"/FontDescriptor %d 0 R" % (5 + 2 * len(heights))
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R " + catalog + b" >>",
        b"<< /Type /Pages /Kids [%s] /Count %d >>" % (kids, len(heights)),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica %s >>" % descriptor,
        b"<< /Title (first) /Title (second) >>" if defect == "info" else b"<< >>",
    ]
    for i, height in enumerate(heights):
        page_defect = defect if i == len(heights) - 1 else None
        tabs = b"/Tabs /R /Tabs /S" if page_defect == "tabs" else b""
        resources = {
            "proc_set": b"/ProcSet [/PDF] /ProcSet [/PDF /Text]",
            "broken_xobject": b"/XObject << /Unused 9 0 R >>",
        }.get(page_defect, b"")
        resource_dict = b"<< /Font << /F1 3 0 R >> %s >>" % resources
        resource_entry = b"%d 0 R" % (len(objects) + 3) if page_defect == "proc_set" else resource_dict
        content = b"".join(
            b"BT /F1 12 Tf 12 %d Td (Row %d) Tj ET\n" % (height - row, row) for row in range(30, height, 30)
        )
        if page_defect == "rectangle":
            content += b"1 2 3 re f\n"
        objects.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 180 %d] %s /Contents %d 0 R "
            b"/Resources %s >>" % (height, tabs, 6 + 2 * i, resource_entry)
        )
        objects.append(b"<< /Length %d >>\nstream\n" % len(content) + content + b"endstream")
        if page_defect == "proc_set":
            objects.append(resource_dict)
    if defect == "font_descriptor":
        objects.append(b"<< /Type /FontDescriptor /FontName /Helvetica /Ascent 700 /Ascent 710 >>")
    elif defect == "font_stream_length":
        objects.append(b"<< /Type /FontDescriptor /FontName /Helvetica /FontFile %d 0 R >>" % (len(objects) + 2))
        objects.append(b"<< /Length (4) >>\nstream\nfont\nendstream")
    out = bytearray(prefix + b"%PDF-1.4\n")
    offsets = []
    for number, obj in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, obj)
    startxref = len(out) + (defect == "xref")
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    out += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R /Info 4 0 R >>\nstartxref\n" % (len(objects) + 1)
    out += b"\n" if defect == "empty_startxref" else b"%d\n" % startxref
    if defect != "missing_eof":
        out += b"%%EOF\n"
    return bytes(out)


def test_preflight_long_pdf_stops_before_splitting(monkeypatch):
    """长页通过文档预检后应直接返回，不能调用分页器或创建输出文档。"""
    from docvortex.document import pdf_pagination as adapter

    monkeypatch.setattr(adapter, "_prepare_long_page", lambda *a, **kw: pytest.fail("unexpected page split"))
    monkeypatch.setattr(adapter, "PdfWriter", lambda: pytest.fail("unexpected PDF writer"))
    assert preflight_long_page_pdf(_structure_pdf(None, 960), pagination=ImagePaginationOptions()) is None


@pytest.mark.parametrize("height", [240, 960], ids=["not_long", "candidate"])
def test_preflight_closes_reader(monkeypatch, height):
    """普通页和候选长页返回后，读取器缓存和输入流均应立即释放。"""
    from docvortex.document import pdf_pagination as adapter

    readers = []

    def track_reader(stream, **kwargs):
        """保留实际读取器，以便在预检返回后检查其状态。"""
        reader = PdfReader(stream, **kwargs)
        readers.append(reader)
        return reader

    monkeypatch.setattr(adapter, "PdfReader", track_reader)
    result = preflight_long_page_pdf(_structure_pdf(None, height), pagination=ImagePaginationOptions())
    if height == 240:
        assert result.reason == "not_long"
    else:
        assert result is None
    reader, = readers
    assert reader.resolved_objects == {}
    assert reader.stream.closed


@pytest.mark.parametrize("defect,heights,prefix", [
    ("page_mode", (960,), b""),
    ("broken_form", (960,), b""),
    (None, (960,), b"\n"),
    ("tabs", (960, 240), b""),
    ("proc_set", (960, 960), b""),
])
def test_preflight_rejects_unreadable_document_or_page_tree(defect, heights, prefix):
    """目录、文件头或后一页的结构异常都应在预检阶段保留整个原件。"""
    source = _structure_pdf(defect, *heights, prefix=prefix)
    options = ImagePaginationOptions()
    result = preflight_long_page_pdf(source, pagination=options)
    assert result == prepare_long_page_pdf(source, pagination=options)
    assert result.status == "not_applicable" and result.reason == "unreadable_pdf_structure"


@pytest.mark.parametrize("height", [240, 960], ids=["regular", "long"])
@pytest.mark.parametrize(
    "defect",
    ["page_mode", "page_layout", "viewer_preferences", "xref", "empty_startxref", "missing_eof", "tabs",
     "proc_set", "broken_xobject", "info", "broken_form", "prefix"],
)
def test_pdfium_readable_structure(defect, height):
    """可读原件遇到严格解析错误时整体保留；可选元数据损坏仍允许无损分页。"""
    source = _structure_pdf(defect, height, prefix=b"\n" if defect == "prefix" else b"")
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    expected = "not_long" if height == 240 else None
    assert result.reason == (expected if defect == "info" else "unreadable_pdf_structure")
    assert result.source_page_count == 1 and result.source_page_size_pt == (180, height)
    if result.reason is None:
        assert result.status == "prepared" and result.strategy == "vector_split" and result.output_page_count > 1
    else:
        assert result.status == "not_applicable" and result.pdf_bytes is source and result.output_page_count == 1
        assert result.page_mappings == ()
    with PDFDocument(result.pdf_bytes) as document:
        assert document.page_count == result.output_page_count
        text = "".join(c["char"] for i in range(document.page_count) for c in document.get_page_chars(i))
        assert "".join(text.split()) == "".join(f"Row{row}" for row in range(30, height, 30))


@pytest.mark.parametrize("height", [240, 960], ids=["regular", "long"])
@pytest.mark.parametrize("prefix", [b"\xff", b" " * 1020, b" " * 1024], ids=["binary", "1020", "1024"])
def test_prefixed_pdf_preserves_readable_text(prefix, height):
    """PDFium 可读的前缀文件保留原件，并核对边界偏移及原生文字。"""
    source = _structure_pdf(None, height, prefix=prefix)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.reason == "unreadable_pdf_structure" and result.status == "not_applicable"
    assert result.pdf_bytes is source and result.source_page_count == result.output_page_count == 1
    with PDFDocument(result.pdf_bytes) as document:
        text = "".join(c["char"] for c in document.get_page_chars(0))
        assert "".join(text.split()) == "".join(f"Row{row}" for row in range(30, height, 30))


def test_header_outside_pdfium_window_is_rejected():
    """文件头起点超过 1024 字节时直接报告输入类型错误。"""
    with pytest.raises(ValueError, match="^Expected PDF bytes$"):
        prepare_long_page_pdf(_structure_pdf(None, 960, prefix=b" " * 1025), pagination=ImagePaginationOptions())


@pytest.mark.parametrize("prefix,change", [(b"\xff", "encrypted"), (b" ", "owner_encrypted")])
def test_prefixed_password_protected_pdf_reports_encryption(prefix, change):
    """有前缀的加密文件优先返回 PDFium 的密码检查结果。"""
    source = prefix + _rewrite(_native_pdf(), change)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.status == "not_applicable" and result.pdf_bytes is source and result.reason == "encrypted_pdf"
    assert preflight_long_page_pdf(source, pagination=ImagePaginationOptions()) == result


def test_malformed_vector_rectangle_respects_strategy():
    """矩形操作缺少参数时，自动策略回退渲染，严格矢量策略保留原件。"""
    source = _structure_pdf("rectangle", 960)
    options = ImagePaginationOptions(dpi=72)
    auto = prepare_long_page_pdf(source, pagination=options, native_strategy="auto")
    assert auto.status == "prepared" and auto.strategy == "render_page" and auto.output_page_count > 1
    vector = prepare_long_page_pdf(source, pagination=options, native_strategy="vector")
    assert vector.status == "not_applicable" and vector.reason == "vector_split_unsupported"
    assert vector.pdf_bytes is source


@pytest.mark.parametrize("defect", ["font_descriptor", "font_stream_length"])
def test_unreadable_font_descriptor_preserves_selectable_text(defect):
    """克隆字体时遇到重复键或非整数流长度，均应保留原件的可选文字。"""
    source = _structure_pdf(defect, 960)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72), native_strategy="auto")
    assert result.status == "not_applicable" and result.reason == "unreadable_pdf_structure"
    assert result.pdf_bytes is source
    with PDFDocument(result.pdf_bytes) as document:
        assert "Row 30" in "".join(c["char"] for c in document.get_page_chars(0))


@pytest.mark.parametrize("strategy", ["raster", "vector"])
def test_native_planning_error_propagates(monkeypatch, strategy):
    """原生几何分析的程序错误须直接抛出，便于定位出错阶段。"""
    from docvortex.document import pdf_pagination as adapter

    def broken_geometry(*args, **kwargs):
        """模拟字符几何数据缺少内部必需字段。"""
        raise KeyError("char_idx")

    monkeypatch.setattr(adapter, "_native_protection", broken_geometry)
    with pytest.raises(KeyError, match="char_idx"):
        prepare_long_page_pdf(_structure_pdf(None, 960), pagination=ImagePaginationOptions(dpi=72), native_strategy=strategy)


@pytest.mark.parametrize("defect,strategy", [("tabs", "auto"), ("broken_xobject", "auto"), ("broken_xobject", "raster")])
def test_mixed_pdf_with_unreadable_structure_keeps_all_pages(defect, strategy):
    """后一普通页的缺陷可能直到栅格切片装配时才暴露，仍须舍弃所有候选页及映射。"""
    source = _structure_pdf(defect, 960, 240)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72), native_strategy=strategy)
    assert result.status == "not_applicable" and result.reason == "unreadable_pdf_structure"
    assert result.pdf_bytes is source and result.source_page_count == result.output_page_count == 2
    assert result.page_mappings == ()


def test_valid_empty_form_preserves_original():
    """目录中的合法空表单也应阻止重写长页。"""
    source = _structure_pdf("empty_form", 960)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.reason == "document_layers_or_forms" and result.pdf_bytes is source


@pytest.mark.parametrize("payload", [b"text", b"%PDF-1.4\ntruncated", b"junk %PDF-1.4 not a pdf"])
@pytest.mark.parametrize("entrypoint", [preflight_long_page_pdf, prepare_long_page_pdf])
def test_malformed_pdf_is_an_error(payload, entrypoint) -> None:
    """损坏文件抛出可识别的错误，不冒充普通不适用输入。"""
    with pytest.raises(ValueError, match="PDF"):
        entrypoint(payload, pagination=ImagePaginationOptions())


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


@pytest.mark.parametrize("change", [None, "crop", "reversed_boxes", "rotate180", "rotate90", "rotate270"])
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
                    expected = np.asarray(image)[int(top) : int(bottom)]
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
        0: "passthrough",
        1: "extract_image",
        2: "vector_split",
        3: "passthrough",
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
                actual[a - top : b - top] = _render_window(
                    split,
                    m.output_page_index,
                    width,
                    b - a,
                    scale,
                    sy,
                    start * sy - a,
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
        assert sum(split.page_char_count(i) for i in range(split.page_count)) == original.page_char_count(0) - 2 * (
            split.page_count - 1
        )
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
            lines.append(text + b" '" if i % 2 else b"1 0.2 " + text + b' "')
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
                with (
                    split._open_page(m.output_page_index) as page,
                    closing(page.render(scale=1)) as bmp,
                    bmp.to_pil() as actual,
                ):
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
    result = prepare_long_page_pdf(
        source, pagination=ImagePaginationOptions(dpi=144), render_max_width=280, native_strategy=strategy
    )
    assert result.status == "prepared"
    assert result.page_mappings[0].source_y_range_pt[0] == 0
    assert result.page_mappings[-1].source_y_range_pt[1] == 1800
    if strategy == "raster":
        with PDFDocument(source) as doc, doc._open_page(0) as page:
            with closing(page.render(scale=result.render_scale)) as bmp, bmp.to_pil() as expected:
                with Image.open(BytesIO(result.source_image_bytes)) as actual, expected.convert("RGB") as rgb:
                    assert actual.size == rgb.size and actual.tobytes() == rgb.tobytes()


@pytest.mark.parametrize("prefix", [b"", b"\xff"], ids=["standard", "prefixed"])
def test_pdf_byte_budget_only_applies_to_enabled_long_pages(monkeypatch, prefix):
    """缩小输入预算，验证普通大文件直通、关闭分页不打开文件、长页才报预算错误。"""
    from docvortex.document import pdf_pagination as adapter

    monkeypatch.setattr(adapter, "_MAX_PDF_BYTES", 1)
    monkeypatch.setattr(adapter, "PdfReader", lambda *_a, **_kw: pytest.fail("unexpected pypdf parse"))
    options = ImagePaginationOptions()
    normal, long = _structure_pdf(None, 240, prefix=prefix), _structure_pdf(None, 960, prefix=prefix)
    result = prepare_long_page_pdf(normal, pagination=options)
    assert result.pdf_bytes is normal and result.reason == "not_long" and result.source_page_count == 1
    with pytest.raises(ImagePaginationLimitError, match="byte budget"):
        prepare_long_page_pdf(long, pagination=options)
    with pytest.raises(ImagePaginationLimitError, match="byte budget"):
        preflight_long_page_pdf(long, pagination=options)
    monkeypatch.setattr(PDFDocument, "__init__", lambda *_a, **_kw: pytest.fail("unexpected PDFium open"))
    disabled = replace(options, mode="none")
    result = prepare_long_page_pdf(long, pagination=disabled)
    assert result.status == "not_applicable" and result.reason == "disabled"
    assert preflight_long_page_pdf(long, pagination=disabled) == result


@pytest.mark.parametrize(
    ("limit", "value", "reason"),
    [
        ("_MAX_STREAM", 16, "content_byte_budget"),
        ("_MAX_STREAM_COUNT", 0, "content_stream_count"),
    ],
)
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


@pytest.mark.parametrize("strategy", ["auto", "vector", "raster"])
def test_operation_budget_only_limits_vector_splitting(monkeypatch, strategy):
    """操作数只限制矢量解析；强制栅格即使遇到单图结构也不调用 Python 指令解析器。"""
    from pypdf.generic import ContentStream
    from docvortex.document import _vector_pdf

    source = _native_pdf()
    monkeypatch.setattr(_vector_pdf, "_MAX_OPS", 2)
    if strategy == "raster":
        source = prepare_image_pdf(_long_image(), pagination=ImagePaginationOptions(mode="none")).pdf_bytes
        monkeypatch.setattr(ContentStream, "_parse_content_stream", lambda *args: pytest.fail("unexpected tokenization"))
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=144), native_strategy=strategy)
    if strategy == "vector":
        assert result.status == "not_applicable" and result.reason == "vector_split_unsupported"
        assert result.pdf_bytes is source
    else:
        assert result.status == "prepared" and result.strategy == "render_page"
    assert result.vector_fallback_reason == (None if strategy == "raster" else "content_operation_budget")


def test_form_preflight_finishes_before_operation_fallback(monkeypatch):
    """空闲 Form 只检查字节；首次遇到文字时应在操作预算内结束跨片扫描。"""
    from docvortex.document import _vector_pdf
    from pypdf.generic import DecodedStreamObject

    with PdfWriter() as writer:
        page = writer.add_blank_page(300, 1900)
        content, form = DecodedStreamObject(), DecodedStreamObject()
        content.set_data(b"q Q")
        form.set_data(b"BT ET " + b"q Q " * 100)
        form[NameObject("/Subtype")] = NameObject("/Form")
        page[NameObject("/Contents")] = writer._add_object(content)
        page["/Resources"][NameObject("/XObject")] = DictionaryObject({NameObject("/F"): writer._add_object(form)})
        monkeypatch.setattr(_vector_pdf, "_MAX_OPS", 3)
        assert len(_vector_pdf.check_resources(page, writer)) == 2
        budget = _vector_pdf._Budget(0, 0, 0, 1)
        assert _vector_pdf._form_has_text(form, writer, budget, {})
        assert budget.remaining_ops == 0
        monkeypatch.setattr(_vector_pdf, "_MAX_OPS", 1)
        monkeypatch.setattr(_vector_pdf, "_MAX_STREAM", 128)
        with pytest.raises(ImagePaginationLimitError, match="content_byte_budget"):
            _vector_pdf.check_resources(page, writer)


@pytest.mark.parametrize(
    "border,bs,allowed",
    [
        ([0, 0, 0], None, True),
        ([2, 3, 0, 1], None, True),
        (None, 0, True),
        ([0, 0, 0], 0, True),
        (None, None, False),
        ([0, 0, 1], None, False),
        ([0, 0, 1], 0, False),
        ([0, 0, 0], 1, False),
    ],
)
def test_link_annotation_indirect_borders(border, bs, allowed):
    """解引用链接的边框和样式字典，只放行能证明线宽为零的组合。"""
    from docvortex.document import _vector_pdf

    with PdfWriter() as writer:
        page = writer.add_blank_page(300, 1900)
        annot = DictionaryObject({NameObject("/Subtype"): NameObject("/Link")})
        if border is not None:
            annot[NameObject("/Border")] = writer._add_object(ArrayObject(map(NumberObject, border)))
        if bs is not None:
            annot[NameObject("/BS")] = writer._add_object(DictionaryObject({NameObject("/W"): NumberObject(bs)}))
        page[NameObject("/Annots")] = ArrayObject([writer._add_object(annot)])
        if allowed:
            assert _vector_pdf.check_resources(page, writer) == []
        else:
            with pytest.raises(_vector_pdf.VectorUnsupported, match="annotation_appearance"):
                _vector_pdf.check_resources(page, writer)


@pytest.mark.parametrize("encoding", ["auto", "lossless", "jpeg"])
def test_oversized_raster_plans_small_and_renders_output_slices(encoding):
    """逐页核对高分辨率切片的像素、物理页框、编码及元数据，分析图宽度单独受限。"""
    source = _native_pdf()
    options = ImagePaginationOptions(dpi=400, max_source_pixels=4_000_000, max_page_height_px=1600, encoding=encoding)
    result = prepare_long_page_pdf(source, pagination=options, render_max_width=1536, native_strategy="raster")
    assert result.status == "prepared" and result.strategy == "render_page"
    assert result.source_image_bytes is None and result.plan.source_sha256 == result.source_pdf_sha256
    assert result.plan.algorithm_version == "pdf-raster-pagination-v1"
    assert result.plan.width_px == 768 and result.plan.options.max_page_height_px == 800
    assert result.render_scale == 768 / 300
    reader = PdfReader(BytesIO(result.pdf_bytes))
    assert reader.metadata.title == PdfReader(BytesIO(source)).metadata.title
    scale = 1536 / 300
    with PDFDocument(source) as doc, doc._open_page(0) as original:
        for mapping, page in zip(result.page_mappings, reader.pages, strict=True):
            top, bottom = mapping.source_y_range_pt
            xobj = page["/Resources"]["/XObject"]["/Image0"]
            assert (float(page.mediabox.width), float(page.mediabox.height)) == pytest.approx((300, bottom - top))
            height = round((bottom - top) * scale)
            assert (xobj["/Width"], xobj["/Height"]) == (1536, height)
            assert xobj["/Filter"] == ("/DCTDecode" if encoding == "jpeg" else "/FlateDecode")
            assert xobj["/Width"] * xobj["/Height"] <= options.max_source_pixels
            if encoding == "lossless":
                crop = (0, math.nextafter(1900 - bottom, 0), 0, math.nextafter(top, 0))
                with closing(original.render(scale=scale, crop=crop)) as bitmap, bitmap.to_pil() as expected:
                    assert np.abs(np.array(page.images[0].image).astype(int) - np.array(expected)).max() <= 2


def test_chunked_raster_scales_small_height_cap():
    """整页超出输出预算时，64 像素的上限在半分辨率网格上应为 32 像素。"""
    out = BytesIO()
    canvas = Canvas(out, pagesize=(768, 1800))
    for y in range(5, 1800, 12):
        canvas.rect(30, y, 30, 2, stroke=0, fill=1)
    canvas.save()
    options = ImagePaginationOptions(dpi=144, max_source_pixels=2_000_000, max_page_height_px=64)
    result = prepare_long_page_pdf(out.getvalue(), pagination=options, render_max_width=1536, native_strategy="raster")
    assert result.strategy == "render_page" and result.source_image_bytes is None
    assert result.plan.width_px == 768 and result.plan.options.max_page_height_px == 32
    assert type(result.plan).from_dict(result.plan.to_dict()) == result.plan
    assert result.plan.page_count > 1
    for page in PdfReader(BytesIO(result.pdf_bytes)).pages:
        image = page["/Resources"]["/XObject"]["/Image0"]
        assert image["/Width"] == 1536 and image["/Height"] <= 64


@pytest.mark.parametrize("cap", [3400, None])
def test_chunked_raster_caps_slices_by_output_pixels(cap):
    """默认或无页高上限时，每张高分辨率输出切片仍应符合像素预算。"""
    out = BytesIO()
    canvas = Canvas(out, pagesize=(300, 1000))
    for y in range(20, 1000, 24):
        canvas.drawString(15, y, f"Text row {y}")
    canvas.save()
    options = ImagePaginationOptions(dpi=360, max_source_pixels=1_980_000, max_page_height_px=cap)
    result = prepare_long_page_pdf(out.getvalue(), pagination=options, render_max_width=1500, native_strategy="raster")
    assert result.strategy == "render_page" and result.output_page_count > 1
    for page in PdfReader(BytesIO(result.pdf_bytes)).pages:
        image = page["/Resources"]["/XObject"]["/Image0"]
        assert image["/Width"] == 1500 and image["/Width"] * image["/Height"] <= options.max_source_pixels


def test_tall_raster_slice_at_fractional_page_edge():
    """在超长原页尾部跨过条带接缝，逐像素对照独立裁剪，覆盖小数页框和精确尾行。"""
    from docvortex.document.pdf_pagination import _render_rgb_slice

    buffer = BytesIO()
    canvas = Canvas(buffer, pagesize=(96.25, 13000.25))
    for y in range(0, 1500, 7):
        canvas.rect(1.25, y, 90, 2.5, fill=1)
    canvas.save()
    with PDFDocument(buffer.getvalue()) as doc, doc._open_page(0) as page:
        pixels = _render_rgb_slice(page, 4, 385, 11599.25, 13000.25, 13000.25, max_slice_pixels=3_000_000)
        assert pixels.shape == (5604, 385, 3)
        with closing(page.render(scale=4, crop=(0, 0, 0, 11599.25))) as bitmap, bitmap.to_pil() as reference:
            assert np.array_equal(pixels, np.asarray(reference))


def test_oversized_raster_skips_single_page_output_and_bounds_indivisible_slice(monkeypatch):
    """无切点时保留原件，单个不可分切片超预算时必须在分配位图前拒绝。"""
    from docvortex.document import pdf_pagination as adapter

    source = _native_pdf(blank=True)
    options = ImagePaginationOptions(dpi=400, max_source_pixels=4_000_000)
    with monkeypatch.context() as patch:
        patch.setattr(adapter, "_render_rgb_slice", lambda *a, **kw: pytest.fail("unexpected output slice"))
        result = prepare_long_page_pdf(source, pagination=options, native_strategy="raster")
    assert result.reason == "no_safe_partition" and result.pdf_bytes is source
    assert result.source_image_bytes is None and result.plan.page_count == 1
    with pytest.raises(ImagePaginationLimitError, match="max_source_pixels"):
        adapter._render_rgb_slice(None, 2, 1000, 0, 501, 2000, max_slice_pixels=1_000_000)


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
        with pytest.raises(
            ImagePaginationLimitError, match="ascii85_byte_budget" if kind == "ascii85" else "content_byte_budget"
        ):
            prepare_long_page_pdf(data, pagination=ImagePaginationOptions())


def _stream(data, **entries):
    """用短绘制流及显式资源字典构造可独立检查的 PDF 对象。"""
    obj = DecodedStreamObject()
    obj.set_data(data)
    obj.update({NameObject("/" + key): value for key, value in entries.items()})
    return obj


def _rect(*values):
    """将测试中的页框、矩阵和颜色分量转为 PDF 数值数组。"""
    return ArrayObject(map(FloatObject, values))


@pytest.mark.parametrize(
    "mode,states,nested,unmeasured",
    [
        ("/N", False, False, False),
        ("/R", True, False, False),
        ("/D", True, True, False),
        ("/N", False, True, True),
    ],
)
def test_annotation_appearance_uses_page_stream_budget(monkeypatch, mode, states, nested, unmeasured):
    """缩小页预算，验证批注外观、状态字典及嵌套资源均在首次渲染前完成计量。"""
    import pypdfium2
    from docvortex.document import _vector_pdf

    with PdfWriter() as writer, BytesIO() as out:
        if unmeasured:
            writer.add_blank_page(300, 450)
        page = writer.add_blank_page(300, 1900)
        page[NameObject("/Contents")] = writer._add_object(_stream(b"q Q"))
        form = _stream(b"q Q\n" * 4, Subtype=NameObject("/Form"), BBox=_rect(0, 0, 10, 10))
        if unmeasured:
            form[NameObject("/DecodeParms")] = DictionaryObject({NameObject("/Predictor"): NumberObject(1)})
        ref = writer._add_object(form)
        if nested:
            resources = DictionaryObject({NameObject("/XObject"): DictionaryObject({NameObject("/F"): ref})})
            ref = writer._add_object(_stream(b"/F Do", Subtype=NameObject("/Form"), BBox=form["/BBox"], Resources=resources))
        appearance = DictionaryObject({NameObject(mode): DictionaryObject({NameObject("/On"): ref}) if states else ref})
        stamp = DictionaryObject({NameObject("/Subtype"): NameObject("/Stamp"), NameObject("/AP"): appearance})
        page[NameObject("/Annots")] = ArrayObject([writer._add_object(stamp)])
        writer.write(out)
        source = out.getvalue()
    monkeypatch.setattr(_vector_pdf, "_MAX_STREAM", 64 if unmeasured else 19)
    monkeypatch.setattr(pypdfium2.PdfPage, "render", lambda *a, **kw: pytest.fail("unexpected render"))
    if unmeasured:
        result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
        assert result.pdf_bytes is source and result.reason == "content_preflight_unsupported"
    else:
        with pytest.raises(ImagePaginationLimitError, match="content_byte_budget"):
            prepare_long_page_pdf(source, pagination=ImagePaginationOptions())


@pytest.mark.parametrize("location", ["page", "appearance", "graphics_state"])
def test_type3_font_charges_glyph_and_local_resources(monkeypatch, location):
    """页资源、批注外观或图形状态中的 Type 3 字形和局部 Form 均须计量。"""
    from docvortex.document import _vector_pdf

    with PdfWriter() as writer:
        page = writer.add_blank_page(300, 1900)
        page[NameObject("/Contents")] = writer._add_object(_stream(b"q Q"))
        streams = [page["/Contents"]]
        resources = page["/Resources"]
        if location == "appearance":
            resources = DictionaryObject()
            appearance = _stream(b"BT /F 12 Tf (x) Tj ET", Resources=resources)
            streams.append(appearance)
            ap = DictionaryObject({NameObject("/N"): writer._add_object(appearance)})
            stamp = DictionaryObject({NameObject("/Subtype"): NameObject("/Stamp"), NameObject("/AP"): ap})
            page[NameObject("/Annots")] = ArrayObject([writer._add_object(stamp)])
        form = writer._add_object(_stream(b"q Q", Subtype=NameObject("/Form")))
        glyph = writer._add_object(_stream(b"/Shape Do"))
        font = DictionaryObject(
            {
                NameObject("/Subtype"): NameObject("/Type3"),
                NameObject("/CharProcs"): DictionaryObject({NameObject("/x"): glyph}),
                NameObject("/Resources"): DictionaryObject(
                    {NameObject("/XObject"): DictionaryObject({NameObject("/Shape"): form})}
                ),
            }
        )
        font_ref = writer._add_object(font)
        if location == "graphics_state":
            state = DictionaryObject({NameObject("/Font"): ArrayObject([font_ref, NumberObject(12)])})
            resources[NameObject("/ExtGState")] = DictionaryObject({NameObject("/G0"): state})
        else:
            resources[NameObject("/Font")] = DictionaryObject({NameObject("/F"): font_ref})
        budget, _ = _vector_pdf.check_stream_budgets(page)
        streams.extend((form.get_object(), glyph.get_object()))
        byte_count = sum(len(stream._data) + 1 for stream in streams)
        assert budget.remaining_streams == _vector_pdf._MAX_STREAM_COUNT - (len(streams) - 1)
        assert budget.remaining_glyph_streams == _vector_pdf._MAX_GLYPH_STREAMS - 1
        assert budget.remaining_bytes == _vector_pdf._MAX_STREAM - byte_count
        with monkeypatch.context() as patch:
            patch.setattr(_vector_pdf, "_MAX_STREAM_COUNT", len(streams) - 2)
            with pytest.raises(ImagePaginationLimitError, match="content_stream_count"):
                _vector_pdf.check_stream_budgets(page)
        with monkeypatch.context() as patch:
            patch.setattr(_vector_pdf, "_MAX_GLYPH_STREAMS", 0)
            with pytest.raises(ImagePaginationLimitError, match="content_stream_count"):
                _vector_pdf.check_stream_budgets(page)
        monkeypatch.setattr(_vector_pdf, "_MAX_STREAM", byte_count - 1)
        with pytest.raises(ImagePaginationLimitError, match="content_byte_budget"):
            _vector_pdf.check_stream_budgets(page)


def _stitched_pdf(kind):
    """构造四个不同文字的页面，覆盖包装矩阵、资源同名及内联首尾页。"""
    with PdfWriter() as writer, BytesIO() as out:
        p = writer.add_blank_page(200, 1200)
        resources = p["/Resources"]
        font = DictionaryObject(
            {
                NameObject("/Type"): NameObject("/Font"),
                NameObject("/Subtype"): NameObject("/Type1"),
                NameObject("/BaseFont"): NameObject("/Helvetica"),
            }
        )
        resources[NameObject("/Font")] = DictionaryObject({NameObject("/F"): writer._add_object(font)})
        local = DictionaryObject({NameObject("/Font"): resources["/Font"]})
        objects = DictionaryObject()
        draws = bytearray()
        for i in range(4):
            y = 900 - 300 * i
            content = f"BT /F 15 Tf 20 250 Td (Page {i + 1}) Tj ET\n0.1 0.4 0.2 rg 20 150 140 30 re f".encode()
            if (kind == "leading" and i == 0) or (kind == "trailing" and i == 3):
                draws.extend(f"q 1 0 0 1 0 {y} cm ".encode() + content + b" Q\n")
            else:
                name = NameObject(f"/P{i}")
                objects[name] = writer._add_object(
                    _stream(content, Subtype=NameObject("/Form"), BBox=_rect(0, 0, 200, 300), Resources=local)
                )
                x = -7 if kind == "wrapped" else 0
                draws.extend(f"q 1 0 0 1 {x} {y} cm {name} Do Q\n".encode())
        if kind == "wrapped":
            parent = _stream(
                b"q -7 0 200 1200 re h W* n\n" + draws + b"Q",
                Subtype=NameObject("/Form"),
                BBox=_rect(-7, 0, 193, 1200),
                Matrix=_rect(1, 0, 0, 1, 7, 0),
                Resources=DictionaryObject({NameObject("/XObject"): objects}),
            )
            resources[NameObject("/XObject")] = DictionaryObject(
                {NameObject("/Stack"): writer._add_object(parent), NameObject("/_DVF0"): objects.raw_get("/P0")}
            )
            draws = b"/Stack Do"
        else:
            resources[NameObject("/XObject")] = objects
        p[NameObject("/Contents")] = writer._add_object(_stream(bytes(draws)))
        writer.write(out)
        return out.getvalue()


@pytest.mark.parametrize("kind", ["flat", "wrapped", "leading", "trailing", "mixed"])
def test_stitched_forms_keep_page_ownership_and_pixels(kind, monkeypatch):
    """原始接缝无需分析位图；核对各页文字、图形像素和混合装配后的子 Form 引用。"""
    from docvortex.document import pdf_pagination as adapter

    source = _stitched_pdf("wrapped" if kind == "mixed" else kind)
    if kind == "mixed":
        source = _mixed_pdf(source)
    monkeypatch.setattr(adapter, "_plan_rendered_page", lambda *a: pytest.fail("unexpected pixel planning"))
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72), native_strategy="vector")
    assert result.strategy == "vector_split" and result.output_page_count == (6 if kind == "mixed" else 4)
    if result.plan:
        assert result.plan.cuts == (0, 300, 600, 900, 1200)
        assert result.plan.diagnostics[0].code == "stitched_form_pages"
        assert type(result.plan).from_dict(result.plan.to_dict()) == result.plan
    pages = PdfReader(BytesIO(result.pdf_bytes)).pages
    offset = int(kind == "mixed")
    with PDFDocument(source) as orig, PDFDocument(result.pdf_bytes) as derived:
        assert _visible_text(orig) == _visible_text(derived)
        for i in range(4):
            index = offset + i
            assert pages[index].extract_text().strip() == f"Page {i + 1}"
            assert result.page_mappings[index].source_y_range_pt == (300 * i, 300 * (i + 1))
            expected = _render_window(orig, offset, 200, 300, 1, 1, -300 * i)
            np.testing.assert_array_equal(_render_window(derived, index, 200, 300, 1, 1, 0), expected)


def test_stitched_forms_fit_per_slice_pixel_budget(monkeypatch):
    """整页超过位图预算时，四张原始页应在缩小的记录网格上保留精确的点坐标。"""
    from docvortex.document import pdf_pagination as adapter

    source = _stitched_pdf("flat")
    options = ImagePaginationOptions(dpi=72, max_source_pixels=100_000)
    monkeypatch.setattr(adapter, "_render_geometry", lambda *a, **kw: pytest.fail("unexpected bitmap planning"))
    result = prepare_long_page_pdf(source, pagination=options, native_strategy="vector")
    assert result.strategy == "vector_split" and result.output_page_count == 4
    assert result.plan.diagnostics[0].code == "stitched_form_pages"
    assert result.plan.width_px >= 64 and result.plan.width_px * result.plan.height_px <= options.max_source_pixels
    assert [m.source_y_range_pt for m in result.page_mappings] == [(0, 300), (300, 600), (600, 900), (900, 1200)]


def test_stitched_slice_over_pixel_budget_requires_bitmap_planning():
    """原始页在输出 DPI 超过像素预算时仍须走受限的位图规划。"""
    with pytest.raises(ImagePaginationLimitError, match="max_source_pixels"):
        prepare_long_page_pdf(_stitched_pdf("flat"), pagination=ImagePaginationOptions(dpi=72, max_source_pixels=59_999))


@pytest.mark.parametrize("dpi,cap", [(72, 100), (288, 1199)])
def test_stitched_forms_respect_output_height_cap(dpi, cap):
    """原始接缝在规划或输出分辨率超高时改用像素规划，不可安全细分的切片须有诊断。"""
    result = prepare_long_page_pdf(_stitched_pdf("flat"), pagination=ImagePaginationOptions(dpi=dpi, max_page_height_px=cap))
    assert result.status == "prepared"
    diagnostics = result.plan.diagnostics
    assert any(d.code == "analysis_summary" for d in diagnostics)
    assert all(d.code != "stitched_form_pages" for d in diagnostics)
    tall = {d.source_y_range for d in diagnostics if d.code == "tall_region"}
    for mapping, span in zip(result.page_mappings, zip(result.plan.cuts, result.plan.cuts[1:]), strict=True):
        a, b = mapping.source_y_range_pt
        assert (b - a) * dpi / 72 <= cap or span in tall


def test_multipage_wrapped_layer_keeps_catalog_reference():
    """同一图层同时用于直通页和包装 Form；装配后只能保留目录里的那一个图层对象。"""
    with PdfWriter() as writer, BytesIO() as out:
        writer.append(PdfReader(BytesIO(_mixed_pdf(_stitched_pdf("wrapped")))))
        ocg = writer._add_object(DictionaryObject({NameObject("/Type"): NameObject("/OCG")}))
        writer.root_object[NameObject("/OCProperties")] = DictionaryObject(
            {NameObject("/D"): DictionaryObject(), NameObject("/OCGs"): ArrayObject([ocg])}
        )
        writer.pages[0]["/Resources"][NameObject("/Properties")] = DictionaryObject({NameObject("/Layer"): ocg})
        wrapper = writer.pages[1]["/Resources"]["/XObject"]["/Stack"]
        wrapper["/Resources"]["/XObject"]["/P0"][NameObject("/OC")] = ocg
        writer.write(out)
        source = out.getvalue()
    options = ImagePaginationOptions(dpi=72)
    strict = prepare_long_page_pdf(source, pagination=options, native_strategy="vector")
    assert strict.pdf_bytes is source and strict.reason == "vector_split_unsupported"
    result = prepare_long_page_pdf(source, pagination=options)
    assert result.strategy == "render_page" and result.output_page_count > 3
    assert result.vector_fallback_reason == strict.vector_fallback_reason == "page 1: oc_wrapped_form"
    reader = PdfReader(BytesIO(result.pdf_bytes))
    (catalog_group,) = reader.root_object["/OCProperties"]["/OCGs"]
    assert reader.pages[0]["/Resources"]["/Properties"].raw_get("/Layer") == catalog_group
    for page in reader.pages[1:-1]:
        assert all(ref.get_object()["/Subtype"] == "/Image" for ref in page["/Resources"]["/XObject"].values())


def test_small_text_badge_is_owned_by_one_slice():
    """标题角标位于单片时原样调用一次，其中每个字符和正文一起保留。"""
    out = BytesIO()
    c = Canvas(out, pagesize=(200, 1200))
    c.beginForm("badge", 0, 0, 50, 20)
    c.drawString(2, 4, "BADGE")
    c.endForm()
    for y in range(35, 1180, 35):
        c.drawString(15, y, f"row {y}")
    c.doForm("badge")
    c.save()
    source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split"
    assert sum("BADGE" in p.extract_text() for p in PdfReader(BytesIO(result.pdf_bytes)).pages) == 1
    with PDFDocument(source) as orig, PDFDocument(result.pdf_bytes) as derived:
        assert _visible_text(orig) == _visible_text(derived)


def _pattern_pdf(kind, *, rotate=False):
    """用偏移页框和非整周期着色构造真实平铺、嵌套平铺或轴向渐变。"""
    pattern_name = NameObject("/P")
    with PdfWriter() as writer, BytesIO() as out:
        p = writer.add_page(PdfReader(BytesIO(_native_pdf())).pages[0])
        p.cropbox = _rect(7, 9, 293, 1890)
        if rotate:
            p.rotate(180)
        if kind == "shading":
            function = DictionaryObject(
                {
                    NameObject("/FunctionType"): NumberObject(2),
                    NameObject("/Domain"): _rect(0, 1),
                    NameObject("/C0"): _rect(0.5, 0.1, 0),
                    NameObject("/C1"): _rect(0, 0.7, 1),
                    NameObject("/N"): NumberObject(1),
                }
            )
            shading = DictionaryObject(
                {
                    NameObject("/ShadingType"): NumberObject(2),
                    NameObject("/ColorSpace"): NameObject("/DeviceRGB"),
                    NameObject("/Coords"): _rect(0, 0, 100, 1900),
                    NameObject("/Function"): function,
                    NameObject("/Extend"): ArrayObject([BooleanObject(True), BooleanObject(True)]),
                }
            )
            pattern = DictionaryObject({NameObject("/PatternType"): NumberObject(2), NameObject("/Shading"): shading})
        else:
            pattern = _stream(
                b"0.2 0.4 0.9 rg 0 0 7 7 re f",
                PatternType=NumberObject(1),
                PaintType=NumberObject(1),
                TilingType=NumberObject(1),
                BBox=_rect(0, 0, 13, 13),
                XStep=NumberObject(13),
                YStep=NumberObject(13),
                Resources=DictionaryObject(),
            )
            if kind in ("nested", "text", "cycle"):
                child = _stream(pattern.get_data())
                child.update(pattern)
                child[NameObject("/Resources")] = DictionaryObject()
                if kind == "text":
                    child.set_data(b"BT ET")
                pat_resources = DictionaryObject({NameObject("/Inner"): writer._add_object(child)})
                pattern["/Resources"][NameObject("/Pattern")] = pat_resources
                pattern.set_data(b"/Pattern cs /Inner scn 0 0 13 13 re f")
                if kind == "cycle":
                    child[NameObject("/Resources")] = pattern["/Resources"]
        p["/Resources"][NameObject("/Pattern")] = DictionaryObject({pattern_name: writer._add_object(pattern)})
        patches = b"".join(f"8 {y} 110 40 re f\n".encode() for y in range(15, 1850, 103))
        content = b"q /Pattern cs /P scn " + patches + b"Q\n" + p.get_contents().get_data()
        p[NameObject("/Contents")] = writer._add_object(_stream(content))
        writer.write(out)
        return out.getvalue()


@pytest.mark.parametrize("kind", ["shading", "tiling", "nested"])
def test_pattern_slices_keep_user_space_and_pixels(kind):
    """直接对照每个非零原点切片的原稿像素及文字，核对图案相位与可见页框。"""
    source = _pattern_pdf(kind)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert result.strategy == "vector_split", result.vector_fallback_reason
    with PDFDocument(source) as orig, PDFDocument(result.pdf_bytes) as derived:
        assert _visible_text(orig) == _visible_text(derived)
        for p, m in zip(PdfReader(BytesIO(result.pdf_bytes)).pages, result.page_mappings, strict=True):
            a, b = map(int, m.source_y_range_pt)
            assert p.mediabox == p.cropbox == [7, 1890 - b, 293, 1890 - a]
            ref = _render_window(orig, 0, 286, b - a, 1, 1, -a)
            actual = _render_window(derived, m.output_page_index, 286, b - a, 1, 1, 0)
            assert np.abs(actual.astype(int) - ref).max() <= 2


@pytest.mark.parametrize(
    "kind,rotate,reason",
    [("tiling", True, "rotated_pattern"), ("text", False, "text_in_pattern"), ("cycle", False, "cyclic_pattern")],
)
def test_unsafe_patterns_retain_original_in_vector_mode(kind, rotate, reason):
    """旋转、文字图案及环路分别触发保守退出，且严格模式保持原始字节。"""
    source = _pattern_pdf(kind, rotate=rotate)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72), native_strategy="vector")
    assert result.pdf_bytes is source and result.vector_fallback_reason == reason


@pytest.mark.parametrize(
    "change,reason",
    [
        ("layers", "document_layers"),
        ("all_on", None),
        ("view_off", "document_layers"),
        ("print_off", "document_layers"),
    ],
)
def test_catalog_optional_content_follows_strategy(change, reason):
    """仅默认全开的图层可做矢量切片，其余目录结构由 PDFium 渲染默认外观。"""
    source = _native_pdf()
    if change == "layers":
        source = _rewrite(source, change)
    else:
        with PdfWriter() as writer, BytesIO() as out:
            writer.append(PdfReader(BytesIO(source)))
            usage = DictionaryObject()
            if change != "all_on":
                key = "View" if change == "view_off" else "Print"
                usage[NameObject("/" + key)] = DictionaryObject({NameObject("/" + key + "State"): NameObject("/OFF")})
            ocg = DictionaryObject({NameObject("/Type"): NameObject("/OCG"), NameObject("/Usage"): usage})
            writer.root_object[NameObject("/OCProperties")] = DictionaryObject(
                {NameObject("/D"): DictionaryObject(), NameObject("/OCGs"): ArrayObject([writer._add_object(ocg)])}
            )
            writer.write(out)
            source = out.getvalue()
    opts = ImagePaginationOptions(dpi=72)
    auto = prepare_long_page_pdf(source, pagination=opts)
    strict = prepare_long_page_pdf(source, pagination=opts, native_strategy="vector")
    if reason:
        assert auto.strategy == "render_page" and auto.output_page_count > 1
        assert strict.pdf_bytes is source and strict.reason == "vector_split_unsupported"
        assert auto.vector_fallback_reason == strict.vector_fallback_reason == reason
    else:
        assert auto.strategy == strict.strategy == "vector_split"


def test_small_page_height_keeps_local_diagram_intact():
    """即使目标页高比局部插图矮，切点也不能进入原图内部的留白。"""
    result = prepare_long_page_pdf(_native_pdf(), pagination=ImagePaginationOptions(dpi=72, max_page_height_px=100))
    assert result.strategy == "vector_split" and result.output_page_count > 1
    assert all(not 1150 < mapping.source_y_range_pt[1] < 1300 for mapping in result.page_mappings)


@pytest.mark.parametrize("tiled", [False, True])
def test_image_protection_retains_only_normal_figures(tiled):
    """整页拼贴扫描和超高插图交给像素规划，叠在扫描上的普通插图继续保护。"""
    from docvortex.document.pdf_pagination import _native_protection

    out = BytesIO()
    canvas = Canvas(out, pagesize=(300, 1800))
    with Image.new("RGB", (40, 40), "red") as im:
        src = ImageReader(im)
        if tiled:
            for y in range(0, 1800, 450):
                canvas.drawImage(src, 0, y, width=300, height=449)
        else:
            canvas.drawImage(src, 30, 100, width=240, height=1600)
        canvas.drawImage(src, 40, 300, width=70, height=75)
    canvas.save()
    with PDFDocument(out.getvalue()) as doc:
        assert _native_protection(doc, 0, 1, 300, 1800, 600) == ((1424, 1501),)


def test_full_scan_keeps_overlaid_wide_image_protected():
    """铺满原页的扫描底图与覆盖在正文上的宽插图不能当成相邻扫描条。"""
    from docvortex.document.pdf_pagination import _native_protection

    out = BytesIO()
    canvas = Canvas(out, pagesize=(300, 1800))
    with Image.new("RGB", (10, 10), "red") as image:
        src = ImageReader(image)
        canvas.drawImage(src, 0, 0, width=300, height=1800)
        canvas.drawImage(src, 5, 1260, width=290, height=300)
    canvas.save()
    with PDFDocument(out.getvalue()) as doc:
        assert _native_protection(doc, 0, 1, 300, 1800, 600) == ((239, 541),)


def test_artboard_edge_hairlines_leave_local_paths_protected():
    """两侧画板拼缝可贯穿整页，内侧细线和短边线仍保留一像素护边。"""
    from docvortex.document.pdf_pagination import _native_protection

    out = BytesIO()
    canvas = Canvas(out, pagesize=(525, 4080))
    for bottom in range(0, 4080, 680):
        for x in (0, 524.7):
            canvas.rect(x, bottom, 0.3, 680, stroke=0, fill=1)
    canvas.rect(20, 500, 0.3, 680, stroke=0, fill=1)
    canvas.rect(0, 100, 0.3, 100, stroke=0, fill=1)
    canvas.save()
    with PDFDocument(out.getvalue()) as doc:
        assert _native_protection(doc, 0, 1, 525, 4080, 1000) == ((2899, 3581), (3879, 3981))


def test_dense_bordered_text_preserves_every_line_in_vector_slices():
    """桌面网页缩到分析宽度后行隙只剩几像素，两条连续竖框之间的每行文字仍可完整分片。"""
    import reportlab
    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfbase.ttfonts import TTFont

    width, height = 1898, 6800
    out = BytesIO()
    canvas = Canvas(out, pagesize=(width, height))
    canvas.setFillColorRGB(1, 0, 0)
    for x in (535, 1230):
        canvas.rect(x, 0, 1.5, height, stroke=0, fill=1)
    canvas.setFillColorRGB(0, 0, 0)
    # 内嵌字体固定字形和行隙，避免系统替代 Helvetica 改变这份样本的可切区间。
    pdfmetrics.registerFont(TTFont("PaginationVera", str(Path(reportlab.__file__).parent / "fonts/Vera.ttf")))
    canvas.setFont("PaginationVera", 24)
    lines = []
    for row, top in enumerate(range(34, height, 34)):
        line = f"Row {row:03d} Native text gjpqy"
        canvas.drawString(570, height - top, line)
        lines.append((top, line))
    canvas.save()
    source = out.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    assert result.strategy == "vector_split" and result.output_page_count > 1
    assert all(not (a < cut < b) for cut in result.plan.cuts[1:-1] for a, b in result.protected_ranges)
    with PDFDocument(source) as original:
        first_line = [c["bbox"] for c in original.get_page_chars(0) if c["char"].strip() and c["origin"][1] < 50]
        assert result.protected_ranges[0] == (
            math.floor(min(box[1] for box in first_line) * result.render_scale),
            math.ceil(max(box[3] for box in first_line) * result.render_scale),
        )
    with PDFDocument(result.pdf_bytes) as split:
        for mapping in result.page_mappings:
            a, b = mapping.source_y_range_pt
            expected = "".join(line for top, line in lines if a < top < b)
            actual = "".join(char["char"] for char in split.get_page_chars(mapping.output_page_index))
            assert actual.replace("\r", "").replace("\n", "") == expected


@pytest.mark.parametrize("article", [True, False], ids=["text-article", "gradient-poster"])
def test_interline_fallback_in_tall_bordered_image(article):
    """带框长图仅在正文行隙切分，切片保留原生页眉并共享图像，渐变海报保持整页。"""
    width, height = 400, 1680
    image_top = 40
    buffer = BytesIO()
    canvas = Canvas(buffer, pagesize=(width, height))
    canvas.drawString(110, height - 24, "Native header")
    with Image.new("RGB", (150, height - image_top)) as image:
        draw = ImageDraw.Draw(image)
        for y in range(image.height):
            shade = 253 + y % 3 if article else 80 + y % 128
            draw.line((0, y, image.width - 1, y), fill=(shade,) * 3)
        if article:
            for y in range(0, image.height, 20):
                draw.text((5, y), "Article text gjpqy", fill="black", anchor="lt", font_size=17)
        pixels = np.asarray(image)
        canvas.drawImage(ImageReader(image), 110, 0)
    canvas.setFillColorRGB(1, 0, 0)
    for x in (108, 262):
        canvas.rect(x, 0, 1, height, stroke=0, fill=1)
    canvas.save()
    source = buffer.getvalue()
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    if not article:
        assert result.reason == "no_safe_partition" and result.output_page_count == 1
        assert result.pdf_bytes == source
        return
    assert result.strategy == "vector_split" and result.output_page_count > 1
    for cut in result.plan.cuts[1:-1]:
        y = cut - image_top
        assert 0 < y < len(pixels) and pixels[y - 1 : y + 1].min() >= 253
    pages = PdfReader(BytesIO(result.pdf_bytes)).pages
    assert [page.extract_text().strip() for page in pages] == ["Native header"] + [""] * (len(pages) - 1)
    image_ids = set()
    for page in pages:
        (ref,) = page["/Resources"]["/XObject"].values()
        assert ref.get_object()["/Subtype"] == "/Image"
        image_ids.add(ref.idnum)
    assert len(image_ids) == 1


@pytest.mark.parametrize("icc", [False, True])
def test_letterboxed_jpeg_uses_drawn_interval_and_strict_standalone(icc):
    """A4 页内留边图像按原始 JPEG 分页，映射精确到绘制框，独立入口保持整页合同。"""
    from PIL import ImageCms

    profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes() if icc else None
    with Image.new("RGB", (450, 2700), "white") as img, BytesIO() as buf:
        draw = ImageDraw.Draw(img)
        for y in range(20, 2670, 35):
            draw.text((20, y), f"row {y}", fill="black")
        img.save(buf, format="JPEG", icc_profile=profile)
        jpeg = buf.getvalue()
    options = ImagePaginationOptions(dpi=72)
    single = prepare_image_pdf(jpeg, pagination=replace(options, mode="none")).pdf_bytes
    with PdfWriter() as writer, BytesIO() as out:
        p = writer.add_page(PdfReader(BytesIO(single)).pages[0])
        if icc:
            del p["/Resources"]["/XObject"]["/Image0"]["/Intent"]
        p.mediabox = _rect(10, 20, 605, 862)
        p[NameObject("/Contents")] = writer._add_object(_stream(b"q 100 0 0 600 135 110 cm /Image0 Do Q"))
        writer.write(out)
        source = out.getvalue()
    assert prepare_single_image_pdf(source, pagination=options).reason == "repeated_or_partial_image"
    assert preflight_long_page_pdf(source, pagination=options) is None
    assert preflight_long_page_pdf(source, pagination=options, native_strategy="raster").reason == "not_long"
    part = prepare_long_page_pdf(source, pagination=options)
    assert part.strategy == "extract_image" and part.output_page_count > 1 and part.source_image_bytes == jpeg
    assert part.pdf_bytes == replay_image_pdf(jpeg, plan=part.plan).pdf_bytes
    if icc:
        assert all(
            p["/Resources"]["/XObject"]["/Image0"]["/Intent"] == "/RelativeColorimetric"
            for p in PdfReader(BytesIO(part.pdf_bytes)).pages
        )
    else:
        assert part.pdf_bytes == prepare_image_pdf(jpeg, pagination=options).pdf_bytes
    for m, (a, b) in zip(part.page_mappings, zip(part.plan.cuts, part.plan.cuts[1:]), strict=True):
        assert m.source_y_range_pt == pytest.approx((152 + a * 600 / 2700, 152 + b * 600 / 2700))


def test_rejected_stitched_cuts_retry_pixel_planned_vector(monkeypatch):
    """结构切点自检失败时再次执行像素规划，成功的矢量结果保留文字。"""
    from docvortex.document import _vector_pdf

    source = _native_pdf()
    original_check = _vector_pdf.verify_slices
    attempts = []

    def verify(document, index, payload, cuts, width, **kwargs):
        """仅否决首个结构候选，第二次执行真实逐字自检。"""
        attempts.append(cuts)
        if len(attempts) == 1:
            raise _vector_pdf.VectorUnsupported("character_mismatch")
        original_check(document, index, payload, cuts, width, **kwargs)

    monkeypatch.setattr(_vector_pdf, "detect_stitched_form_cuts", lambda *a: (0, 950, 1900))
    monkeypatch.setattr(_vector_pdf, "verify_slices", verify)
    result = prepare_long_page_pdf(source, pagination=ImagePaginationOptions(dpi=72), native_strategy="vector")
    assert result.strategy == "vector_split" and len(attempts) == 2
    assert attempts[0] != attempts[1] and result.vector_fallback_reason is None


def test_mixed_acroform_preserves_entire_document():
    """直通页和长页均含控件时，文档级预检须完整保留原件。"""
    out = BytesIO()
    canvas = Canvas(out, pagesize=(300, 400))
    canvas.acroForm.textfield(name="normal", value="Kept", x=40, y=100, width=140, height=45)
    canvas.showPage()
    canvas.setPageSize((300, 1900))
    for y in range(30, 1900, 40):
        canvas.drawString(20, y, f"row {y}")
    canvas.acroForm.textfield(name="long", value="Rendered", x=100, y=125, width=140, height=45)
    canvas.save()
    data = out.getvalue()
    result = prepare_long_page_pdf(data, pagination=ImagePaginationOptions(dpi=72))
    assert result.reason == "document_layers_or_forms" and result.pdf_bytes is data
