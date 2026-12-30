"""公共物化接口的命名、宿主回调、历史引用及冲突回归。"""

from __future__ import annotations

import base64
from io import BytesIO
from pathlib import Path
from random import Random
from zipfile import ZipFile

import pytest
from PIL import Image
from pypdf import PdfReader

from docvortex.api import render
from docvortex.assets import AssetStore
from docvortex.export import materialize_middle, validate_materialized_assets
from docvortex.render import LatexRenderOptions
from docvortex.schema import ImagePayloadBlock, MiddleJson, PageInfo, TableBlock, TableBodyBlock


def _uri(payload: bytes = b"\xff\xd8\xffimage") -> str:
    """生成可通过签名校验的 JPEG 载荷，避免引入图像解码依赖。"""
    return "data:image/jpeg;base64," + base64.b64encode(payload).decode()


def _document(content: str = "", image_base64: str | None = None) -> MiddleJson:
    """构造原始第六页的表格，父块和正文索引遵守共享协议。"""
    return MiddleJson(
        pages=[
            PageInfo(
                page_idx=5,
                blocks=[
                    TableBlock(
                        type="table",
                        index=3,
                        content=[TableBodyBlock(type="table_body", index=3, content=content, image_base64=image_base64)],
                    )
                ],
            )
        ],
        metadata={"file_suffix": "docx", "producer": {"name": "test", "version": "1"}},
        is_full_document=False,
    )


def test_lossy_webp_uses_same_jpeg_in_all_four_exports() -> None:
    """四种导出对表格内有损 WebP 采用相同 JPEG，保留原图并避开已有同名文件。"""
    # 固定噪点使 JPEG 超过每像素一字节，覆盖优化编码缓冲区不足的场景。
    pixels = Random(0).randbytes(320 * 240 * 3)
    with Image.frombytes("RGB", (320, 240), pixels) as image, BytesIO() as buffer:
        image.save(buffer, "WEBP", quality=90, method=0)
        webp = buffer.getvalue()
    with Image.open(BytesIO(webp)) as decoded, BytesIO() as expected:
        decoded.save(expected, "JPEG", quality=92, subsampling=0)
        jpeg = expected.getvalue()
    path = "images/figure.webp"
    assets = AssetStore({path: webp, "images/figure.JPG": b"occupied"})
    middle = _document(f'<table><tr><td><img src="{path}"></td></tr></table>')
    before = middle.to_json()
    latex = render(middle, "latex", assets=assets)
    converted = "images/figure_duplicate_1.jpg"
    assert converted.encode() in latex.content and latex.assets[converted] == jpeg
    assert latex.assets["images/figure.JPG"] == b"occupied" and path not in latex.assets
    with ZipFile(BytesIO(render(middle, "docx", assets=assets).content)) as docx:
        (name,) = [n for n in docx.namelist() if n.startswith("word/media/")]
        assert name.endswith(".jpg") and docx.read(name) == jpeg
    with ZipFile(BytesIO(render(middle, "epub", assets=assets).content)) as epub:
        (name,) = [n for n in epub.namelist() if n.startswith("EPUB/assets/")]
        assert name.endswith(".jpg") and epub.read(name) == jpeg
        assert b"image/jpeg" in epub.read("EPUB/package.opf")
    pdf = PdfReader(BytesIO(render(middle, "pdf", assets=assets).content))
    (reference,) = pdf.pages[0]["/Resources"]["/XObject"].values()
    stream = reference.get_object()
    assert "/DCTDecode" in stream["/Filter"] and stream.get_data() == jpeg
    assert middle.to_json() == before and assets[path] == webp and converted not in assets


@pytest.mark.parametrize("existing", ["images/figure.png", "images/figure.PNG"])
def test_latex_webp_sidecars_avoid_conflicts_and_preserve_source(tmp_path: Path, existing: str) -> None:
    """表格回退图与单元格引用共享同一 PNG，不覆盖同名原图，也不改写输入协议。"""
    with Image.new("RGBA", (5, 7), (10, 30, 255, 127)) as image, BytesIO() as buffer:
        image.save(buffer, "WEBP", lossless=True, method=0)
        webp = buffer.getvalue()
    path = "images/figure.webp"
    original = AssetStore({path: webp, existing: b"occupied"})
    middle = _document(f'<table><tr><td><img src="{path}"><img src="./{path}"></td></tr></table>')
    fallback = TableBodyBlock(type="table_body", index=4, content="", image_path=path)
    middle.pages[0].blocks.append(TableBlock(type="table", index=4, content=[fallback]))
    before = middle.to_json()
    artifact = render(middle, "latex", assets=original, options=LatexRenderOptions(asset_base_path="assets"))
    png = "images/figure_duplicate_1.png"
    assert artifact.content.count(f"assets/{png}".encode()) == 3
    assert b"image unavailable" not in artifact.content
    assert set(artifact.assets) == {png, existing}
    assert artifact.assets[existing] == b"occupied"
    artifact.write(tmp_path / "assets" / "doc.tex")
    with Image.open(tmp_path / "assets" / png) as converted:
        assert converted.format == "PNG" and converted.size == (5, 7)
        assert converted.getpixel((0, 0)) == (10, 30, 255, 127)
    assert middle.to_json() == before and original[path] == webp and png not in original


def test_markup_ordinals_preserve_attributes_and_count_external_sources() -> None:
    """单双引号、无引号和外链按位置编号，非 src 属性及格式原样保留。"""
    uri = _uri()
    markup = (
        '<img src="https://example.test/a.png">'
        f'<IMG alt="a > b" data-src="untouched" SRC = \'{uri}\' width="20">'
        f"<img src={uri} height=3>"
        f'<img src="{uri}">'
    )
    middle = _document(markup)
    original = middle.to_json()
    saved, assets = materialize_middle(middle)
    expected = markup
    for ordinal in (2, 3, 4):
        expected = expected.replace(uri, f"images/page_5_table_image_3_{ordinal}.jpg", 1)
    assert saved.pages[0].blocks[0].content[0].content == expected
    assert set(assets) == {f"images/page_5_table_image_3_{ordinal}.jpg" for ordinal in (2, 3, 4)}
    validate_materialized_assets(saved, assets)
    assert middle.to_json() == original
    repeated, repeated_assets = materialize_middle(saved, assets)
    assert repeated == saved and dict(repeated_assets) == dict(assets)


def test_collision_allocation_preserves_existing_assets_and_inline_ordinals() -> None:
    """同名异内容分配独立后缀，相同载荷复用，输入素材不被覆盖。"""
    red, blue = b"\xff\xd8\xffred", b"\xff\xd8\xffblue"
    direct = "images/page_5_table_3.jpg"
    inline = "images/page_5_table_image_3_1.jpg"
    supplied = AssetStore({direct: red, inline: red, "images/unrelated.png": b"keep"})
    middle = _document(f'<img src="{_uri(blue)}">', _uri(blue))
    saved, assets = materialize_middle(middle, supplied)
    body = saved.pages[0].blocks[0].content[0]
    assert body.image_path == "images/page_5_table_3_duplicate_1.jpg"
    assert body.content == '<img src="images/page_5_table_image_3_1_duplicate_1.jpg">'
    assert assets[direct] == supplied[direct] == red
    assert assets[inline] == supplied[inline] == red
    assert assets[body.image_path] == blue
    assert set(supplied) == {direct, inline, "images/unrelated.png"}
    repeated, repeated_assets = materialize_middle(middle, assets)
    assert repeated == saved and dict(repeated_assets) == dict(assets)
    with pytest.raises(ValueError, match="Conflicting asset payload"):
        supplied.add(direct, blue)


def test_collision_candidates_are_bounded() -> None:
    """全部候选名称被不同内容占用时，明确失败而不覆盖任意素材。"""
    assets = AssetStore({f"images/page_5_table_3{'_duplicate_' + str(n) if n else ''}.jpg": b"occupied" for n in range(10000)})
    with pytest.raises(ValueError, match="Too many conflicting image assets"):
        materialize_middle(_document(image_base64=_uri()), assets)
    assert len(assets) == 10000


def test_callbacks_receive_original_page_and_validated_relative_path() -> None:
    """宿主只提供字节，图片扩展名和旧 HTML 属性由共享导出逻辑保留。"""
    middle = _document('<img src="图%20片.JPEG">', _uri())
    calls: list[object] = []

    def image_resolver(block: ImagePayloadBlock, page_idx: int) -> tuple[bytes, str]:
        """记录原始页号，模拟宿主从源 PDF 或本地文件取得载荷。"""
        calls.append((block.type, page_idx))
        return b"\x89PNG\r\n\x1a\ndirect", ".PNG"

    def asset_resolver(path: str) -> bytes:
        """接收完成 URL 解码及安全检查后的相对路径。"""
        calls.append(path)
        return b"\xff\xd8\xffinline"

    saved, assets = materialize_middle(middle, image_resolver=image_resolver, asset_resolver=asset_resolver)
    assert calls == [("table_body", 5), "图 片.JPEG"]
    assert dict(assets) == {
        "images/page_5_table_3.png": b"\x89PNG\r\n\x1a\ndirect",
        "images/page_5_table_image_3_1.jpeg": b"\xff\xd8\xffinline",
    }
    assert saved.pages[0].blocks[0].content[0].content == '<img src="images/page_5_table_image_3_1.jpeg">'
    assert middle.pages[0].blocks[0].content[0].image_base64 == _uri()
    validate_materialized_assets(saved, assets)


def test_tif_sidecar_preserves_extension_and_bytes() -> None:
    """外部 TIFF 素材保留短后缀，内嵌图片沿用 MIME 对应的长后缀。"""
    with Image.new("RGB", (2, 3), "blue") as image, BytesIO() as buffer:
        image.save(buffer, "TIFF")
        payload = buffer.getvalue()
    uri = "data:image/tiff;base64," + base64.b64encode(payload).decode()
    middle = _document('<img src="scan.TIF">', uri)
    saved, assets = materialize_middle(middle, asset_resolver={"scan.TIF": payload}.__getitem__)
    body = saved.pages[0].blocks[0].content[0]
    assert body.image_path == "images/page_5_table_3.tiff"
    assert body.content == '<img src="images/page_5_table_image_3_1.tif">'
    assert assets[body.image_path] == assets["images/page_5_table_image_3_1.tif"] == payload
    validate_materialized_assets(saved, assets)


def test_callback_none_preserves_payload_without_default_fallback() -> None:
    """宿主获取失败不会隐式回退，由调用者的交付边界负责校验保留载荷。"""
    middle = _document(image_base64="invalid")

    def unavailable(block: ImagePayloadBlock, page_idx: int) -> None:
        """模拟宿主无法取得图片字节。"""
        return None

    saved, assets = materialize_middle(middle, image_resolver=unavailable)
    assert saved == middle and not assets
    with pytest.raises(ValueError, match="Invalid image data URI"):
        materialize_middle(middle)


@pytest.mark.parametrize("reference", ["../outside.jpg", "%2e%2e/outside.jpg", "/outside.jpg"])
def test_unsafe_paths_rejected_before_asset_callback(reference: str) -> None:
    """宿主读取回调不能接收到目录穿越或绝对路径。"""

    def reject_call(path: str) -> bytes:
        """安全校验失败时不允许触发真实文件读取。"""
        raise AssertionError(path)

    with pytest.raises(ValueError):
        materialize_middle(_document(f'<img src="{reference}">'), asset_resolver=reject_call)


def test_historical_paths_stay_unchanged_and_missing_assets_still_fail() -> None:
    """默认不重命名历史引用，也不自动从当前目录读取缺失图片。"""
    direct = "images/page_5_table_body_3.jpg"
    inline = "images/page_5_table_body_3_1.jpg"
    middle = _document(f'<img src="{inline}">')
    middle.pages[0].blocks[0].content[0].image_path = direct
    supplied = AssetStore({direct: b"\xff\xd8\xffold-direct", inline: b"\xff\xd8\xffold-inline"})
    saved, assets = materialize_middle(middle, supplied)
    assert saved == middle and dict(assets) == dict(supplied)
    validate_materialized_assets(saved, assets)
    missing, missing_assets = materialize_middle(middle)
    with pytest.raises(ValueError, match="Missing materialized asset"):
        validate_materialized_assets(missing, missing_assets)
