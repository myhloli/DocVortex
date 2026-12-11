from contextlib import closing, nullcontext
from pathlib import Path
from unittest.mock import Mock, patch

from PIL import Image
import pypdfium2 as pdfium
import pypdfium2.raw as raw
import pytest

from docvortex.document.pdf import native_lifecycle
from docvortex.document.pdf.classification_visuals import _render_rgb
from docvortex.document.pdf.native_text_geometry import _page_to_image
from docvortex.document.pdf.raster import page_to_image


@pytest.mark.parametrize(
    ("bitmap_format", "rev_byteorder", "needs_copy", "expected_pixel"),
    [
        (raw.FPDFBitmap_BGR, False, False, (3, 2, 1)),
        (raw.FPDFBitmap_BGRA, False, False, (3, 2, 1, 255)),
        (raw.FPDFBitmap_BGRx, False, False, (3, 2, 1, 255)),
        (raw.FPDFBitmap_BGRA, True, True, (1, 2, 3, 255)),
        (raw.FPDFBitmap_BGRx, True, True, (1, 2, 3, 255)),
        (raw.FPDFBitmap_Gray, False, True, 1),
    ],
    ids=["BGR", "BGRA", "BGRX", "RGBA", "RGBX", "L"],
)
def test_bitmap_to_owned_pil(bitmap_format, rev_byteorder, needs_copy, expected_pixel):
    """验证仅共享缓冲模式显式复制并关闭视图，所有模式在清零并释放位图后仍保留像素。"""
    with closing(pdfium.PdfBitmap.new_native(1, 1, bitmap_format, rev_byteorder=rev_byteorder)) as bitmap:
        bitmap.buffer[:] = bytes([1, 2, 3, 255])[: bitmap.stride]
        with patch.object(Image.Image, "copy", autospec=True, side_effect=Image.Image.copy) as copy:
            image = native_lifecycle._bitmap_to_owned_pil(bitmap)
        bitmap.buffer[:] = bytes(bitmap.stride)

    with closing(image):
        if needs_copy:
            copy.assert_called_once()
            (view,) = copy.call_args.args
            with pytest.raises(ValueError, match="closed image"):
                view.getpixel((0, 0))
        else:
            copy.assert_not_called()
        assert image.getpixel((0, 0)) == expected_pixel


@pytest.mark.parametrize("fail", [False, True])
def test_foreign_bitmap_disables_warning_at_close(monkeypatch, fail):
    """正常返回和异常退出都只在释放前关闭外源位图警告。"""
    warning_at_close = []

    class Bitmap:
        warn_on_close = True

        def close(self):
            """记录实际释放时的警告开关。"""
            warning_at_close.append(self.warn_on_close)

    bitmap = Bitmap()
    handle = object()
    from_raw = Mock(return_value=bitmap)
    monkeypatch.setattr(native_lifecycle.pdfium.PdfBitmap, "from_raw", from_raw)
    with pytest.raises(ValueError, match="test error") if fail else nullcontext():
        with native_lifecycle._closing_foreign_bitmap(handle) as wrapped:
            assert wrapped is bitmap
            assert wrapped.warn_on_close
            if fail:
                raise ValueError("test error")

    from_raw.assert_called_once_with(handle)
    assert warning_at_close == [False]


def test_foreign_bitmap_without_warning_attribute(monkeypatch):
    """旧版位图没有警告属性且无法新增字段时仍应正常释放。"""

    class Bitmap:
        __slots__ = ("close",)

    bitmap = Bitmap()
    bitmap.close = Mock()
    monkeypatch.setattr(native_lifecycle.pdfium.PdfBitmap, "from_raw", Mock(return_value=bitmap))
    with native_lifecycle._closing_foreign_bitmap(object()) as wrapped:
        assert wrapped is bitmap
    bitmap.close.assert_called_once_with()


@pytest.mark.parametrize("render", [_page_to_image, page_to_image, _render_rgb])
def test_render_returns_owned_pixels_after_closing_view(monkeypatch, render):
    """用真实共享的 RGBA 缓冲验证关闭顺序，以及清零后返回图像的每个像素。"""
    pixels = bytearray([0, 2, 3, 4, 5, 6, 7, 8])
    view = Image.frombuffer("RGBA", (2, 1), pixels, "raw", "RGBA", 0, 1)
    pixels[0] = 1
    assert view.getpixel((0, 0)) == (1, 2, 3, 4)

    events = []
    original_close = view.close

    def close_view():
        """释放 Pillow 对共享缓冲的引用并记录时序。"""
        original_close()
        events.append("view")

    def close_bitmap():
        """模拟 PDFium 位图释放后像素失效。"""
        pixels[:] = bytes(len(pixels))
        events.append("bitmap")

    monkeypatch.setattr(view, "close", close_view)
    bitmap = Mock()
    bitmap.to_pil.return_value = view
    bitmap.close.side_effect = close_bitmap
    page = Mock()
    page.get_size.return_value = view.size
    page.render.return_value = bitmap

    if render is _page_to_image:
        image = render(page, scale=1, max_edge=10).pil_image
    elif render is page_to_image:
        image, _ = render(page, dpi=72, auto_upscale=False)
    else:
        image = render(page, scale=1)

    try:
        assert events == ["view", "bitmap"]
        assert pixels == bytes(8)
        assert image.mode == ("RGB" if render is _render_rgb else "RGBA")
        assert image.tobytes() == (bytes([1, 2, 3, 5, 6, 7]) if render is _render_rgb else bytes(range(1, 9)))
    finally:
        image.close()


def test_only_lifecycle_wraps_raw_bitmap():
    """确保所有直接包装原生位图的调用均经过同一释放路径。"""
    lifecycle = Path(native_lifecycle.__file__)
    source = lifecycle.parents[2]
    assert [path for path in source.rglob("*.py") if "PdfBitmap.from_raw(" in path.read_text(encoding="utf-8")] == [lifecycle]
