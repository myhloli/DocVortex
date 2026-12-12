"""小版面 PDF 自适应栅格化、原图分辨率及进程配置回归。"""

import math
from io import BytesIO
from types import SimpleNamespace

import pypdfium2 as pdfium
import pytest
from PIL import Image
from pypdf import PdfReader, PdfWriter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen.canvas import Canvas

from docvortex.document.pdf import PDFDocument, PDFRenderSession, images, raster
from docvortex.document.pdf.pdfium import pdfium_guard


@pytest.fixture(autouse=True)
def _default_render_environment(monkeypatch):
    """隔离开发机配置，让几何和位图用例以文档约定的缺省 DPI 运行。"""
    for name in ("RENDER_DPI", "AUTO_UPSCALE", "MAX_UPSCALE_DPI"):
        monkeypatch.delenv(f"DOCVORTEX_PDF_{name}", raising=False)


def _make_pdf(size, draw=None):
    """在内存中绘制一页 PDF，默认含可见矢量文字。"""
    output = BytesIO()
    canvas = Canvas(output, pagesize=size)
    if draw is None:
        canvas.drawString(10, 20, "vector")
    else:
        draw(canvas)
    canvas.showPage()
    canvas.save()
    return output.getvalue()


@pytest.mark.parametrize(
    ("size", "dpi", "expected"),
    [
        ((595.276, 841.890), 200, 200),
        ((612, 792), 200, 200),
        ((960, 540), 200, 200),
        ((150, 900), 200, 200),
        ((140, 200), 200, 576),
        ((65, 41), 200, 1600 * 72 / 65),
        ((297.64, 419.53), 200, 320),
        ((140, 200), 150, 320),
        ((382.621, 558.536), 400, 400),
        ((382.621, 558.536), 200, 200 * 841.890 / 558.536),
        ((558.536, 382.621), 150, 150 * 841.890 / 558.536),
        ((419.528, 595.276), 200, 200 * 841.890 / 595.276),
        ((498.898, 708.661), 200, 200 * 841.890 / 708.661),
    ],
)
def test_geometric_scale(size, dpi, expected):
    """覆盖参考版面、横向旋转、极端比例以及显式高低 DPI。"""
    scale = raster.compute_render_scale(size, dpi)
    assert scale * 72 == pytest.approx(expected)
    assert raster.estimate_page_image_bytes(size, dpi) == math.prod(math.ceil(v * scale) for v in size) * 4


@pytest.mark.parametrize(
    ("value", "expected"),
    [
        (" OFF ", False),
        ("nO", False),
        ("0", False),
        ("false", False),
        ("1", True),
        ("yes", True),
        ("On", True),
        ("TRUE", True),
        ("bad", True),
    ],
)
def test_render_environment(monkeypatch, value, expected):
    """非法数字回退，布尔值忽略空白和大小写，显式参数优先。"""
    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_DPI", "-5")
    monkeypatch.setenv("DOCVORTEX_PDF_MAX_UPSCALE_DPI", "invalid")
    monkeypatch.setenv("DOCVORTEX_PDF_AUTO_UPSCALE", value)
    assert raster.get_default_pdf_render_dpi() == 200
    assert raster.get_pdf_max_upscale_dpi() == 320
    assert raster.get_pdf_auto_upscale() is expected
    assert raster.compute_render_scale((140, 200), 96, auto_upscale=False) == 96 / 72


@pytest.mark.parametrize("cap", [None, -1, math.nan, math.inf, 0, 100, 240, 600])
def test_bitmap_cap(cap):
    """图像原生 DPI 仅限制新增增益，异常元数据按几何规则处理。"""
    expected = {0: 200, 100: 200, 240: 240}.get(cap, 576)
    assert raster.compute_render_scale((140, 200), bitmap_only_max_dpi=cap) == expected / 72


@pytest.mark.parametrize(
    ("size", "options"),
    [
        ((595.276, 841.890), {}),
        ((595.0, 841.0), {}),
        ((595.220, 841.890), {}),
        ((612, 792), {}),
        ((150, 900), {}),
        ((140, 200), {"auto_upscale": False}),
        ((140, 200), {"dpi": 400}),
        ((0, 200), {}),
    ],
)
def test_skip_object_walk(monkeypatch, size, options):
    """几何放大无法生效时，PDFium 对象探测不可被调用。"""
    monkeypatch.setattr(raster, "_resolve_page_scale", lambda *args: pytest.fail("unexpected object walk"))
    assert raster.resolve_page_render_scale(SimpleNamespace(get_size=lambda: size), **options) == raster.compute_render_scale(
        size, **options
    )


def test_rendered_sizes_and_ceil_guard():
    """真实 PDFium 取整后 JGJ 达到参考长边，历史溢出页精确停在 3500 像素。"""
    for size, expected in [((382.621, 558.536), (1603, 2339)), ((120, 1263), (333, 3500))]:
        (result,) = images.load_images_from_pdf_core(_make_pdf(size))
        with result["img_pil"] as rendered:
            assert rendered.size == expected
        with PDFDocument(_make_pdf(size)) as document:
            item = document.render_page(0, scale=3)
            with item.pil_image as explicit:
                assert explicit.size == tuple(math.ceil(v * item.scale) for v in document.page_size(0))
                assert max(explicit.size) <= 3500
                if size[1] < 1000:
                    assert item.scale == 3


@pytest.mark.parametrize("edge", [1599, 1600, 1601])
def test_floor_uses_rounded_long_edge(edge):
    """以实际向上取整的长边判断是否补足，保留恰好达标的浮点缩放比例。"""
    height = (edge - 0.25) * 72 / 320
    (result,) = images.load_images_from_pdf_core(_make_pdf((200, height)))
    with result["img_pil"] as rendered:
        assert rendered.height == max(edge, 1600)
        assert result["scale"] == pytest.approx(1600 / height if edge < 1600 else 320 / 72)


@pytest.mark.parametrize(
    ("mode", "expected"),
    [
        ("full", (1010, 1600)),
        ("hidden", (1010, 1600)),
        ("transparent_overlay", (1010, 1600)),
        ("outside_overlay", (1010, 1600)),
        ("form", (1010, 1600)),
        ("limited", (820, 1300)),
        ("low", (114, 181)),
        ("icon", (183, 289)),
        ("clipped", (183, 289)),
        ("masked", (183, 289)),
        ("skew", (183, 289)),
        ("two", (183, 289)),
        ("blank", (183, 289)),
        ("transparent_text", (183, 289)),
        ("outside", (183, 289)),
        ("many_paths", (1010, 1600)),
        ("incomplete", (183, 289)),
    ],
)
def test_tiny_page_content_limits(mode, expected):
    """仅为整页扫描或明确的矢量内容补足像素，低清图、局部图及不确定情形保持原比例。"""

    def draw(canvas):
        """用相同页面尺寸隔离绘制内容、位图两个方向的精度与对象预算。"""
        if mode == "blank":
            return
        if mode == "outside":
            canvas.drawString(100, 200, "outside")
            return
        if mode == "transparent_text":
            canvas.setFillAlpha(0)
            canvas.drawString(1, 30, "invisible")
            return
        if mode == "masked":
            with Image.new("RGBA", (820, 1300), (20, 20, 20, 0)) as bitmap:
                canvas.drawImage(ImageReader(bitmap), 0, 0, 41, 65, mask="auto")
            return
        if mode == "many_paths":
            for i in range(562):
                canvas.circle(i % 30 + 4, i // 30 + 2, 0.4, stroke=0, fill=1)
            return
        if mode == "form":
            canvas.beginForm("image", 0, 0, 82, 130)
        elif mode == "clipped":
            clip = canvas.beginPath()
            clip.rect(0, 0, 10, 10)
            canvas.clipPath(clip, stroke=0)
        elif mode == "skew":
            canvas.skew(5, 0)
        w, h = {"icon": (5, 5), "form": (82, 130)}.get(mode, (41, 65))
        pixels = {"limited": (820, 2200), "low": (80, 125), "icon": (300, 300)}.get(mode, (1424, 2272))
        with Image.new("L", pixels, 120) as bitmap:
            canvas.drawImage(ImageReader(bitmap), 0, 0, w, h)
            if mode == "two":
                canvas.drawImage(ImageReader(bitmap), 0, 0, 5, 5)
        if mode == "transparent_overlay":
            canvas.setFillAlpha(0)
            canvas.drawString(1, 30, "OCR")
        if mode == "outside_overlay":
            canvas.drawString(100, 200, "outside")
        if mode in {"hidden", "incomplete"}:
            for _ in range(1 if mode == "hidden" else 256):
                text = canvas.beginText(1, 25)
                text.setTextRenderMode(3)
                text.textLine("OCR")
                canvas.drawText(text)
        if mode == "form":
            canvas.endForm()
            canvas.scale(0.5, 0.5)
            canvas.doForm("image")

    (item,) = images.load_images_from_pdf_core(_make_pdf((41, 65), draw))
    with item["img_pil"] as rendered:
        assert rendered.size == expected
        assert raster.estimate_page_image_bytes((41, 65)) >= math.prod(rendered.size) * 4


def test_shading_order_preserves_visible_text() -> None:
    """渐变与文字不相交，绘制顺序不能影响取样比例和最终像素。"""
    from reportlab.lib.colors import orange, red

    def sample(gradient_first: bool) -> bytes:
        """交换同两笔对象的顺序并取得真实默认页图。"""
        output = BytesIO()
        canvas = Canvas(output, pagesize=(41, 65))
        if not gradient_first:
            canvas.drawString(0, 23, "test")
        canvas.linearGradient(0, 53, 0, 60, [red, orange], extend=False)
        if gradient_first:
            canvas.drawString(0, 23, "test")
        canvas.save()
        (item,) = images.load_images_from_pdf_core(output.getvalue())
        with item["img_pil"] as rendered:
            assert rendered.size == (1010, 1600)
            return rendered.tobytes()

    assert sample(True) == sample(False)


@pytest.mark.parametrize("kind", ["scan", "hidden", "transparent", "covered", "background"])
@pytest.mark.parametrize("factor", [0.5, 0.16])
def test_full_page_bitmap_limits_extra_gain(kind: str, factor: float) -> None:
    """文字在整页图前后均按图像精度限制额外增益，同时保留原有基础比例。"""
    from test_pdf_classify_image_text import image_text_pdf

    with pdfium_guard():
        source = image_text_pdf(kind)
    writer = PdfWriter()
    writer.add_page(PdfReader(BytesIO(source)).pages[0]).scale_by(factor)
    data = BytesIO()
    writer.write(data)
    (item,) = images.load_images_from_pdf_core(data.getvalue())
    with item["img_pil"] as rendered:
        # 200 pt 混排页原本有 889 px，不能因新规则缩小。64 pt 页可补到源图的 800 px。
        expected = (889, 667) if factor == 0.5 and kind in {"transparent", "covered", "background"} else (800, 600)
        assert rendered.size == expected


@pytest.mark.parametrize("rotation", [0, 90, 270])
def test_offset_crop_and_rotation(rotation: int) -> None:
    """按可见页而非原始媒体框判断铺满，对旋转后的页图检查长短边与像素位置。"""

    def draw(canvas: Canvas) -> None:
        """在偏移的页面区域绘制一张上下颜色不同的图像。"""
        with Image.new("L", (1200, 2000), 255) as bitmap:
            bitmap.paste(0, (0, 0, 1200, 1000))
            canvas.drawImage(ImageReader(bitmap), 10, 12, 41, 65)

    writer = PdfWriter()
    page = writer.add_page(PdfReader(BytesIO(_make_pdf((80, 100), draw))).pages[0])
    page.cropbox.lower_left = (10, 12)
    page.cropbox.upper_right = (51, 77)
    page.rotate(rotation)
    stream = BytesIO()
    writer.write(stream)
    data = stream.getvalue()
    (item,) = images.load_images_from_pdf_core(data)
    with PDFDocument(data) as doc, item["img_pil"] as rendered:
        assert rendered.size == ((1600, 1010) if rotation else (1010, 1600))
        assert item["scale"] == pytest.approx(1600 / 65)
        with doc.render_page(0, scale=1600 / 65).pil_image as reference:
            assert rendered.tobytes() == reference.tobytes()


@pytest.mark.parametrize(
    ("mode", "pixels", "expected"),
    [
        ("image", 96, 200),
        ("image", 240, 240),
        ("image", 450, 320),
        ("ocr", 96, 200),
        ("rect", 96, 200),
        ("clip", 96, 200),
        ("visible", 96, 576),
        ("two_paths", 96, 320),
        ("complex", 96, 576),
        ("nested", 120, 240),
        ("two_images", 96, 270),
    ],
)
def test_bitmap_gate_real_objects(mode, pixels, expected):
    """扫描页容许隐藏 OCR 和单个简单底框；验证复杂路径、矢量字和嵌套 Form 的矩阵顺序。"""

    def draw(canvas):
        """构造不同绘制对象与非交换的旋转和非等比缩放。"""
        if mode in {"rect", "two_paths"}:
            canvas.rect(1, 1, 73, 73, stroke=0, fill=1)
        if mode == "two_paths":
            canvas.rect(2, 2, 70, 70, fill=1)
        if mode == "complex":
            canvas.circle(40, 40, 20, fill=1)
        if mode == "clip":
            path = canvas.beginPath()
            path.rect(0, 0, 72, 72)
            canvas.clipPath(path, stroke=0, fill=0)
        if mode == "nested":
            canvas.beginForm("inner")
        with Image.new("RGB", (pixels, pixels), "white") as bitmap:
            canvas.drawImage(ImageReader(bitmap), 0, 0, 72, 144 if mode == "nested" else 72)
        if mode == "two_images":
            with Image.new("RGB", (270, 270), "black") as other:
                canvas.drawImage(ImageReader(other), 0, 0, 72, 72)
        if mode == "nested":
            canvas.endForm()
            canvas.beginForm("outer")
            canvas.rotate(90)
            canvas.doForm("inner")
            canvas.endForm()
            canvas.scale(2, 0.5)
            canvas.doForm("outer")
        if mode in {"ocr", "visible"}:
            text = canvas.beginText(5, 15)
            text.setTextRenderMode(3 if mode == "ocr" else 0)
            text.textLine("OCR layer")
            canvas.drawText(text)

    with pdfium_guard(), pdfium.PdfDocument(_make_pdf((140, 200), draw)) as doc:
        page = doc[0]
        try:
            assert raster.resolve_page_render_scale(page) * 72 == pytest.approx(expected)
            assert raster._resolve_page_scale(page, 200, 320 / 72, 8.0, max_objects=0) == 320 / 72
            if mode == "nested":
                assert raster._resolve_page_scale(page, 200, 320 / 72, 8.0, max_depth=1) == 320 / 72
        finally:
            page.close()


def test_unavailable_bitmap_metadata(monkeypatch):
    """原生调用异常或页句柄缺失时，继续使用几何放大。"""

    def broken(*args):
        """模拟 PDFium 元数据读取异常。"""
        raise RuntimeError("metadata unavailable")

    monkeypatch.setattr(raster.raw, "FPDFPage_CountObjects", broken)
    for page in [SimpleNamespace(), SimpleNamespace(raw=object())]:
        page.get_size = lambda: (140, 200)
        page.get_bbox = lambda: (0, 0, 140, 200)
        assert raster.resolve_page_render_scale(page) == 320 / 72


def test_from_image_uses_source_dpi():
    """经公开工厂包装的独立图片沿用基础 DPI，避免小版面引发二次放大。"""
    data = BytesIO()
    with Image.new("RGB", (400, 600), "white") as source:
        source.save(data, "PNG")
    with PDFDocument.from_image(data.getvalue()) as document:
        (result,) = images.load_images_from_pdf_core(document.bytes)
        with result["img_pil"] as rendered:
            assert rendered.size == (400, 600)
            assert result["scale"] == 200 / 72


@pytest.mark.parametrize("backend", ["session", "legacy"])
def test_reused_worker_reads_parent_settings(monkeypatch, backend):
    """复用已经启动的进程并改变父进程环境，验证页图与裁图均使用本次配置。"""
    from contextlib import nullcontext
    from docvortex.document.pdf.visuals import _attach_prepared_visual_block_images

    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_BACKEND", backend)
    data = _make_pdf((100, 150))
    try:
        with PDFRenderSession(data, threads=1) if backend == "session" else nullcontext() as session:
            for dpi, auto, cap, expected in [
                (72, "off", 160, 72),
                (100, "on", 180, 180),
                (200, "on", None, 768),
                (200, "on", 320, 320),
                (200, "on", 600, 600),
                (90, "off", None, 90),
            ]:
                monkeypatch.setenv("DOCVORTEX_PDF_RENDER_DPI", str(dpi))
                monkeypatch.setenv("DOCVORTEX_PDF_AUTO_UPSCALE", auto)
                monkeypatch.setenv("DOCVORTEX_PDF_MAX_UPSCALE_DPI", "210")
                assert raster.get_pdf_max_upscale_dpi() == 320
                (result,) = images.load_images_from_pdf_bytes_range(
                    data, image_type="base64_img", session=session, max_upscale_dpi=cap
                )
                assert result["scale"] == expected / 72
                prepared = [[(0, {"type": "image", "angle": 0, "bbox": [0, 0, 1, 1]})]]
                actual = images._load_visual_crops_from_pdf_bytes_range(
                    data, prepared, 0, 0, 30, 1, session=session, max_upscale_dpi=cap
                )
                reference = images.load_images_from_pdf_core(data, expected, auto_upscale=False)
                try:
                    _attach_prepared_visual_block_images(prepared, reference)
                    assert actual == [[(0, prepared[0][0][1]["image_base64"])]]
                finally:
                    reference[0]["img_pil"].close()
    finally:
        if backend == "legacy":
            images.shutdown_pdf_render_executor()
