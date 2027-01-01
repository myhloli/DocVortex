"""单长页 PDF 的入口、像素、几何保护和资源合同回归，不依赖用户机器上的样本路径。"""

from dataclasses import replace
from io import BytesIO

import pytest
from PIL import Image, ImageDraw
from pypdf import PdfReader, PdfWriter
from pypdf.generic import (
    ArrayObject,
    DecodedStreamObject,
    DictionaryObject,
    FloatObject,
    NameObject,
    NullObject,
    NumberObject,
)
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen.canvas import Canvas

from docvortex.document.image_pagination import (
    ImagePaginationOptions,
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
    with PDFDocument(source) as document, document.render_page(0, scale=result.render_scale).pil_image as rendered:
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
    assert result.pdf_bytes == source and result.plan is None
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
    assert result.pdf_bytes == source and result.status == "not_applicable" and result.reason == "not_long"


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
    assert result.reason == "document_layers_or_forms" and result.pdf_bytes == source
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
    assert disabled.pdf_bytes == source and disabled.reason == "disabled"
    blank = _native_pdf(blank=True)
    no_safe = prepare_long_page_pdf(blank, pagination=ImagePaginationOptions())
    assert no_safe.pdf_bytes == blank and no_safe.reason == "no_safe_partition"
    assert no_safe.plan.status == "no_safe_partition"
    first = prepare_long_page_pdf(source, pagination=ImagePaginationOptions())
    again = prepare_long_page_pdf(first.pdf_bytes, pagination=ImagePaginationOptions())
    assert again.pdf_bytes == first.pdf_bytes and again.reason == "not_long"


def test_pdf_document_uses_prepared_bytes_before_reading() -> None:
    """显式文档入口先分页再进行页数、渲染及下游读取；默认和禁用入口不改变原 PDF。"""
    source = _native_pdf()
    with PDFDocument(source) as original:
        assert original.bytes == source and original.page_count == 1
    options = ImagePaginationOptions(dpi=72)
    expected = prepare_long_page_pdf(source, pagination=options)
    with PDFDocument(source, pagination=options) as document:
        assert document.bytes == expected.pdf_bytes and document.page_count == expected.plan.page_count
        assert expected.strategy == "vector_split"
        assert document.page_size(0)[0] == 300
    with PDFDocument(source, pagination=replace(options, mode="none")) as disabled:
        assert disabled.bytes == source and disabled.page_count == 1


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
        content = b"".join(b"BT /F1 12 Tf 12 %d Td (Row %d) Tj ET\n" % (height - row, row) for row in range(30, height, 30))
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


@pytest.mark.parametrize(
    "defect,heights,prefix",
    [
        ("page_mode", (960,), b""),
        ("broken_form", (960,), b""),
        (None, (960,), b"\n"),
        ("tabs", (960, 240), b""),
        ("proc_set", (960, 960), b""),
    ],
)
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
    [
        "page_mode",
        "page_layout",
        "viewer_preferences",
        "xref",
        "empty_startxref",
        "missing_eof",
        "tabs",
        "proc_set",
        "broken_xobject",
        "info",
        "broken_form",
        "prefix",
    ],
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
        assert result.status == "not_applicable" and result.pdf_bytes == source and result.output_page_count == 1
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
    assert result.pdf_bytes == source and result.source_page_count == result.output_page_count == 1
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
    assert result.status == "not_applicable" and result.pdf_bytes == source and result.reason == "encrypted_pdf"
    assert preflight_long_page_pdf(source, pagination=ImagePaginationOptions()) == result


def test_malformed_vector_rectangle_respects_strategy():
    """矩形操作缺少参数时，自动策略回退渲染，严格矢量策略保留原件。"""
    source = _structure_pdf("rectangle", 960)
    options = ImagePaginationOptions(dpi=72)
    auto = prepare_long_page_pdf(source, pagination=options, native_strategy="auto")
    assert auto.status == "prepared" and auto.strategy == "render_page" and auto.output_page_count > 1
    vector = prepare_long_page_pdf(source, pagination=options, native_strategy="vector")
    assert vector.status == "not_applicable" and vector.reason == "vector_split_unsupported"
    assert vector.pdf_bytes == source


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


def _stream(data, **entries):
    """用短绘制流及显式资源字典构造可独立检查的 PDF 对象。"""
    obj = DecodedStreamObject()
    obj.set_data(data)
    obj.update({NameObject("/" + key): value for key, value in entries.items()})
    return obj
