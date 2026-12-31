"""原生分页、归档资源缓存与错误协议的真实输入回归。"""

from io import BytesIO

import pytest
from PIL import Image, ImageDraw

from docvortex.document.image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    prepare_image_pdf,
    prepare_single_image_pdf,
    read_single_image_rgb,
    replay_image_pdf,
)
from docvortex.document.mhtml import MhtmlArchive, MhtmlParseError
from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf_pagination import preflight_long_page_pdf, prepare_long_page_pdf


def test_replay_and_long_pages():
    """用同一份长图检查 RGB 回读、切点重放和 PDF 源页映射。"""
    buf = BytesIO()
    with Image.new("RGB", (320, 1900), "white") as im:
        draw = ImageDraw.Draw(im)
        for y in range(30, 1870, 110):
            draw.rectangle((21, y, 260, y + 63), fill="red")
        im.save(buf, "PNG")
    opts = ImagePaginationOptions(encoding="lossless")
    data = buf.getvalue()
    p = prepare_image_pdf(data, pagination=opts)
    assert p.plan.page_count == 4
    assert replay_image_pdf(data, plan=p.plan).plan.sha256 == p.plan.sha256
    pdf = prepare_image_pdf(data, pagination=ImagePaginationOptions(mode="none")).pdf_bytes
    with read_single_image_rgb(pdf, min_width=10, max_pixels=1000000) as pixels:
        assert pixels.size == (320, 1900)
    assert prepare_single_image_pdf(pdf, pagination=opts).status == "prepared"
    assert preflight_long_page_pdf(pdf, pagination=opts) is None
    assert prepare_long_page_pdf(pdf, pagination=opts).status == "prepared"
    with PDFDocument.from_image(data, pagination=opts) as doc:
        assert doc.page_count == p.plan.page_count
    with PDFDocument(pdf, pagination=opts) as doc:
        assert doc.page_count == 4
    with pytest.raises(ImagePaginationLimitError):
        prepare_image_pdf(data, pagination=ImagePaginationOptions(max_source_pixels=100))


def test_mhtml_resource_aliases():
    """相对路径和 CID 复用已解码部件，外部归档不能解码同一个句柄。"""
    mime = b"""Content-Type: multipart/related; boundary="test"

--test
Content-Type: text/html; charset=utf-8
Content-Location: https://example.com/index.html

<p>Hi</p>
--test
Content-Type: image/png
Content-Location: logo.png
Content-ID: <logo>
Content-Transfer-Encoding: base64

YWJj
--test--
""".replace(b"\n", b"\r\n")
    archive = MhtmlArchive(mime)
    a = archive.find("cid:logo")
    assert a is archive.find("logo.png") and archive.decode(a) == b"abc" and a.media_type == "image/png"
    assert archive.decode(a) is a.payload
    archive.report("bad", "1")
    archive.report("bad", "1")
    assert len(archive.diagnostics) == 1
    with pytest.raises(MhtmlParseError):
        MhtmlArchive(mime).decode(a)
    with pytest.raises(MhtmlParseError):
        MhtmlArchive(b"test")
