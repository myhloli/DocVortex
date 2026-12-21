"""独立验证分页计划与无损 PDF 封装，不把人工切点当作算法结果。"""

from contextlib import closing
from dataclasses import FrozenInstanceError, replace
import hashlib
from io import BytesIO
import warnings

import pypdfium2 as pdfium
import pytest
import numpy as np
from PIL import Image
from pypdf import PdfReader

from docvortex.document.image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    ImagePaginationPlan,
    PaginationDiagnostic,
    PreparedImagePdf,
    _encode_pdf,
    _normalized_image,
    _pixel_sha256,
    prepare_image_pdf,
    replay_image_pdf,
)


def _source(width: int = 20, height: int = 31) -> bytes:
    """构造每行每列都可区分的彩色图片，使漏行、重复和翻转无法通过拼回检查。"""
    with Image.new("RGB", (width, height)) as image, BytesIO() as output:
        image.putdata([(x * 11 % 256, y * 7 % 256, (x * 3 + y * 13) % 256) for y in range(height) for x in range(width)])
        image.save(output, format="PNG")
        return output.getvalue()


def _plan(source: bytes, image: Image.Image, cuts: tuple[int, ...]) -> ImagePaginationPlan:
    """只为封装合同指定不等高切点，记录精确源像素身份。"""
    return ImagePaginationPlan(
        source_sha256=hashlib.sha256(source).hexdigest(),
        normalized_sha256=_pixel_sha256(image),
        width_px=image.width,
        height_px=image.height,
        cuts=cuts,
        options=ImagePaginationOptions(dpi=72),
        status="partitioned" if len(cuts) > 2 else "not_needed",
        diagnostics=(PaginationDiagnostic("contract_fixture", "人工切点仅验证封装"),),
    )


def test_lossless_pdf_reconstructs_every_pixel_and_preserves_page_geometry() -> None:
    """解码每页 Flate 对象后拼回原图，并用独立 PDFium 检查实际方向和尺寸。"""
    source = _source()
    with _normalized_image(source, 1000) as (image, _, _):
        expected = image.tobytes()
        plan = _plan(source, image, (0, 9, 22, 31))
        result = PreparedImagePdf(_encode_pdf(np.asarray(image), plan), plan)
    reader = PdfReader(BytesIO(result.pdf_bytes))
    assert len(reader.pages) == 3
    rebuilt = []
    with closing(pdfium.PdfDocument(result.pdf_bytes)) as document:
        for index, (page, rect) in enumerate(zip(reader.pages, plan.source_rects, strict=True)):
            obj = page["/Resources"]["/XObject"]["/Image0"].get_object()
            assert obj["/Filter"] == "/FlateDecode"
            assert (obj["/Width"], obj["/Height"]) == (20, rect[3] - rect[1])
            assert tuple(float(v) for v in page.mediabox) == (0, 0, 20, rect[3] - rect[1])
            rebuilt.append(obj.get_data())
            with closing(document[index]) as pdf_page, closing(pdf_page.render(scale=1)) as bitmap:
                with bitmap.to_pil() as rendered:
                    assert rendered.size == (20, rect[3] - rect[1])
                    with rendered.convert("RGB") as rgb:
                        assert rgb.tobytes() == rebuilt[-1]
    assert b"".join(rebuilt) == expected
    assert result.pdf_sha256 == hashlib.sha256(result.pdf_bytes).hexdigest()


def test_plan_roundtrip_owns_its_data_and_rejects_unknown_fields() -> None:
    """持久计划恢复后身份稳定，修改导出字典不会改变缓存中的原始计划。"""
    source = _source()
    with _normalized_image(source, 1000) as (image, _, _):
        plan = _plan(source, image, (0, 12, 31))
    exported = plan.to_dict()
    restored = ImagePaginationPlan.from_dict(exported)
    assert restored == plan
    assert restored.sha256 == plan.sha256
    exported["cuts"][1] = 13
    assert plan.cuts == (0, 12, 31)
    with pytest.raises(FrozenInstanceError):
        plan.width_px = 99
    with pytest.raises(TypeError):
        ImagePaginationPlan.from_dict({**plan.to_dict(), "future_unknown": True})


@pytest.mark.parametrize("cuts", [(1, 31), (0, 30), (0, 15, 15, 31), (0, 20, 19, 31), (0, True, 31), (0, 1.5, 31)])
def test_plan_rejects_invalid_coverage(cuts: tuple) -> None:
    """源像素区间必须完整、严格递增且为整数，不能自动修正无效计划。"""
    source = _source()
    with _normalized_image(source, 1000) as (image, _, _):
        with pytest.raises(ValueError):
            _plan(source, image, cuts)


@pytest.mark.parametrize(
    "config",
    [
        {"dpi": float("nan")},
        {"dpi": True},
        {"max_pages": 0},
        {"max_source_pixels": True},
        {"target_aspect_ratio": 0.5},
        {"mode": "force"},
        {"max_candidates": 1},
        {"max_page_height_px": True},
        {"max_page_height_px": 63},
        {"max_page_height_px": 64.5},
        {"encoding": "webp"},
    ],
)
def test_options_reject_invalid_values(config: dict) -> None:
    """预算与几何参数在解码前明确拒绝，不把布尔值当整数阈值。"""
    with pytest.raises(ValueError):
        ImagePaginationOptions(**config)


def test_pixel_budget_and_saved_plan_mismatch_are_distinct_failures() -> None:
    """超预算与错误计划分别报错，不产生可被当成成功结果的空 PDF。"""
    source = _source()
    with pytest.raises(ImagePaginationLimitError):
        with _normalized_image(source, 100):
            pytest.fail("Budget must be checked before materialization")
    with _normalized_image(source, 1000) as (image, _, _):
        plan = _plan(source, image, (0, 31))
        with pytest.raises(ValueError, match="pixels"):
            replay_image_pdf(source, plan=replace(plan, normalized_sha256="0" * 64))
        with pytest.raises(ImagePaginationLimitError):
            replace(plan, options=ImagePaginationOptions(max_source_pixels=1))


def test_transparency_is_composited_before_pixel_identity() -> None:
    """透明黑像素变成白底而非墨迹，半透明颜色采用明确的 RGB 合成。"""
    with Image.new("RGBA", (3, 1)) as source, BytesIO() as output:
        source.putdata([(0, 0, 0, 0), (255, 0, 0, 128), (0, 0, 0, 255)])
        source.save(output, format="PNG")
        data = output.getvalue()
    with _normalized_image(data, 10) as (image, mode, orientation):
        assert mode == "RGBA" and orientation == 1
        assert [image.getpixel((x, 0)) for x in range(3)] == [(255, 255, 255), (255, 127, 127), (0, 0, 0)]


def test_exif_orientation_applies_before_dimensions_and_cuts() -> None:
    """转正后的行列才是计划坐标，不沿用手机原始存储方向。"""
    with Image.new("RGB", (3, 5), "red") as source, BytesIO() as output:
        exif = Image.Exif()
        exif[274] = 6
        source.save(output, format="PNG", exif=exif)
        data = output.getvalue()
    with _normalized_image(data, 20) as (image, _, orientation):
        assert orientation == 6
        assert image.size == (5, 3)


def test_explicit_pagination_rejects_multiframe_sources() -> None:
    """新准备流程拒绝默默丢弃第二帧，默认旧图片工厂的语义另行保持。"""
    with Image.new("RGB", (5, 5), "red") as first, Image.new("RGB", (5, 5), "blue") as second, BytesIO() as output:
        first.save(output, format="GIF", save_all=True, append_images=[second])
        data = output.getvalue()
    with pytest.raises(ValueError, match="single-frame"):
        with _normalized_image(data, 100):
            pytest.fail("Second frame must not be silently dropped")


@pytest.mark.parametrize("algorithm_version", [f"image-pagination-v{version}" for version in range(1, 10)])
def test_saved_plan_replay_never_calls_the_planner(monkeypatch, algorithm_version: str) -> None:
    """新旧版本冻结计划在规划器不可用时仍能重建同一 PDF，源身份不符则拒绝。"""
    source = _source(width=100, height=500)
    prepared = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    assert prepared.plan.algorithm_version == "image-pagination-v9"
    plan = replace(ImagePaginationPlan.from_dict(prepared.plan.to_dict()), algorithm_version=algorithm_version)

    def unavailable():
        """强制原生入口不可用，确保重放不会偷偷重算切点。"""
        raise AssertionError("Frozen replay must not invoke the planner")

    monkeypatch.setattr("docvortex._compute_backend.get_native", unavailable)
    replayed = replay_image_pdf(source, plan=plan)
    assert replayed.plan is plan
    assert replayed.pdf_bytes == prepared.pdf_bytes
    with pytest.raises(ValueError, match="Source bytes"):
        replay_image_pdf(source + b"different-source-container", plan=plan)
    with pytest.raises(ValueError, match="pixels"):
        replay_image_pdf(source, plan=replace(plan, normalized_sha256="0" * 64))


def test_saved_plan_rejects_unknown_schema_and_outside_diagnostics() -> None:
    """损坏的计划不能用布尔版本号或超出源图的诊断定位混过校验。"""
    source = _source()
    prepared = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    with pytest.raises(ValueError, match="schema"):
        replace(prepared.plan, schema_version=True)
    with pytest.raises(ValueError, match="exceeds source"):
        replace(prepared.plan, diagnostics=(PaginationDiagnostic("bad", "错误范围", (0, 32)),))
    legacy = prepare_image_pdf(source)
    with pytest.raises(ValueError, match="Legacy JPEG"):
        replay_image_pdf(source, plan=legacy.plan)


@pytest.mark.parametrize("orientation", range(1, 9))
def test_all_exif_directions_match_independent_pixel_coordinates(orientation: int) -> None:
    """用手写坐标关系逐像素验证八种EXIF，覆盖消除无效复制后的方向与释放语义。"""
    with Image.open(BytesIO(_source(3, 5))) as original, BytesIO() as output:
        exif = Image.Exif()
        exif[274] = orientation
        original.save(output, format="PNG", exif=exif)
        with _normalized_image(output.getvalue(), 20) as (normalized, _, recorded):
            assert recorded == orientation
            assert normalized.size == ((5, 3) if orientation >= 5 else (3, 5))
            for y in range(normalized.height):
                for x in range(normalized.width):
                    coordinates = {
                        1: (x, y),
                        2: (2 - x, y),
                        3: (2 - x, 4 - y),
                        4: (x, 4 - y),
                        5: (y, x),
                        6: (y, 4 - x),
                        7: (2 - y, 4 - x),
                        8: (2 - y, x),
                    }
                    assert normalized.getpixel((x, y)) == original.getpixel(coordinates[orientation])
        with pytest.raises(ValueError):
            normalized.getpixel((0, 0))


@pytest.mark.parametrize("mode", ["L", "CMYK", "P", "RGBA", "RGB"])
def test_normalization_modes_preserve_expected_colors_after_copy_reduction(mode: str) -> None:
    """灰度、CMYK、调色板透明、RGBA和RGB色键在去除复制后仍按明确像素合同转换。"""
    with Image.new(mode, (2, 2)) as image, BytesIO() as output:
        if mode == "L":
            image.putdata([0, 64, 128, 255])
            expected = [(0, 0, 0), (64, 64, 64), (128, 128, 128), (255, 255, 255)]
        elif mode == "CMYK":
            image.putdata([(0, 255, 255, 0), (255, 0, 255, 0), (0, 0, 0, 128), (0, 0, 0, 0)])
            expected = [(255, 0, 0), (0, 255, 0), (127, 127, 127), (255, 255, 255)]
        elif mode == "P":
            image.putpalette([0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255] + [0] * (768 - 12))
            image.putdata([0, 1, 2, 3])
            image.info["transparency"] = bytes([0, 128, 255, 255])
            expected = [(255, 255, 255), (255, 127, 127), (0, 255, 0), (0, 0, 255)]
        elif mode == "RGBA":
            image.putdata([(0, 0, 0, 0), (255, 0, 0, 128), (0, 255, 0, 255), (0, 0, 255, 255)])
            expected = [(255, 255, 255), (255, 127, 127), (0, 255, 0), (0, 0, 255)]
        else:
            image.putdata([(0, 0, 0), (255, 0, 0), (0, 255, 0), (0, 0, 255)])
            image.info["transparency"] = (0, 0, 0)
            expected = [(255, 255, 255), (255, 0, 0), (0, 255, 0), (0, 0, 255)]
        image.save(output, format="TIFF" if mode == "CMYK" else "PNG")
        with _normalized_image(output.getvalue(), 4) as (normalized, recorded, _):
            assert recorded == mode
            assert [normalized.getpixel((x, y)) for y in range(2) for x in range(2)] == expected


def test_pillow_size_warning_promoted_to_error_remains_a_resource_failure(monkeypatch) -> None:
    """调用方把Pillow尺寸告警升级为异常时仍返回资源错误，生产代码不修改全局上限。"""
    source = _source(3, 5)
    monkeypatch.setattr(Image, "MAX_IMAGE_PIXELS", 10)
    with warnings.catch_warnings():
        warnings.simplefilter("error", Image.DecompressionBombWarning)
        with pytest.raises(ImagePaginationLimitError, match="Pillow"):
            prepare_image_pdf(source, pagination=ImagePaginationOptions())


def test_v7_plan_without_new_options_retains_serialized_identity():
    """缺少新配置的旧计划可直接重放，并保留调用方已存储的规范 JSON 身份。"""
    import json

    source = _source()
    payload = prepare_image_pdf(source, pagination=ImagePaginationOptions()).plan.to_dict()
    payload["algorithm_version"] = "image-pagination-v7"
    for key in ("max_page_height_px", "encoding"):
        del payload["options"][key]
    plan = ImagePaginationPlan.from_dict(payload)
    assert plan.to_dict() == payload
    assert plan.to_json() == json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    assert replay_image_pdf(source, plan=plan).plan.cuts == tuple(payload["cuts"])


@pytest.mark.parametrize("with_icc", [False, True])
def test_auto_baseline_jpeg_passes_through_original_stream_and_replays(with_icc, tmp_path):
    """可直通 JPEG 的原始码流、解码像素和可选 RGB ICC 均应在单页与重放中保持一致。"""
    from PIL import ImageCms
    from tools.long_image_pagination import _verify_pdf_pixels

    profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes() if with_icc else None
    with Image.open(BytesIO(_source())) as image, BytesIO() as output:
        image.save(output, format="JPEG", quality=90, icc_profile=profile)
        source = output.getvalue()
    prepared = prepare_image_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    assert prepared.plan.status == "not_needed" and prepared.plan.pixel_encoding == "passthrough_jpeg"
    obj = PdfReader(BytesIO(prepared.pdf_bytes)).pages[0]["/Resources"]["/XObject"]["/Image0"]
    assert obj["/Filter"] == "/DCTDecode" and obj.get_data() == source
    if with_icc:
        assert obj["/ColorSpace"][1].get_object().get_data() == profile
    path = tmp_path / "original.pdf"
    path.write_bytes(prepared.pdf_bytes)
    assert _verify_pdf_pixels(path, 20, 31, prepared.plan.normalized_sha256, 620,
                              expected_icc_sha256=prepared.plan.normalized_icc_sha256, pixel_encoding="passthrough_jpeg") == "exact"
    assert replay_image_pdf(source, plan=prepared.plan).pdf_bytes == prepared.pdf_bytes
    with pytest.raises(ValueError, match="pixels"):
        replay_image_pdf(source, plan=replace(prepared.plan, normalized_sha256="0" * 64))


@pytest.mark.parametrize("mode, orientation, progressive, encoding", [
    ("L", 1, False, "auto"), ("RGB", 6, False, "auto"),
    ("RGB", 1, True, "auto"), ("RGB", 1, False, "lossless"),
])
def test_jpeg_fallback_decodes_and_normalizes_before_flate(mode, orientation, progressive, encoding):
    """灰度、需转正、渐进 JPEG 和显式无损编码应按规范 RGB 像素封装。"""
    with Image.open(BytesIO(_source())) as image, image.convert(mode) as converted, BytesIO() as output:
        exif = Image.Exif()
        exif[274] = orientation
        converted.save(output, format="JPEG", exif=exif, progressive=progressive)
        source = output.getvalue()
    result = prepare_image_pdf(source, pagination=ImagePaginationOptions(encoding=encoding))
    assert result.plan.pixel_encoding == "flate_rgb"
    obj = PdfReader(BytesIO(result.pdf_bytes)).pages[0]["/Resources"]["/XObject"]["/Image0"]
    with _normalized_image(source, 1000) as (normalized, _, _):
        assert obj.get_data() == normalized.tobytes()


def test_explicit_jpeg_slices_use_frozen_geometry_and_deterministic_encoding(tmp_path):
    """显式 JPEG 每页都与同一 RGB 裁片的 95 质量无色度抽样编码相同，审计保留有损标记。"""
    from tools.long_image_pagination import _verify_pdf_pixels

    source = _source(width=80, height=50)
    with Image.open(BytesIO(source)) as original, BytesIO() as output:
        with Image.new("RGB", (80, 340), "white") as image:
            for y in range(0, 330, 68):
                image.paste(original, (0, y))
            image.save(output, format="PNG")
        data = output.getvalue()
    result = prepare_image_pdf(data, pagination=ImagePaginationOptions(encoding="jpeg"))
    assert result.plan.page_count >= 2 and result.plan.pixel_encoding == "slice_jpeg"
    with Image.open(BytesIO(data)) as original:
        for page, rect in zip(PdfReader(BytesIO(result.pdf_bytes)).pages, result.plan.source_rects, strict=True):
            obj = page["/Resources"]["/XObject"]["/Image0"]
            with original.crop(rect) as part, BytesIO() as expected:
                part.save(expected, format="JPEG", quality=95, subsampling=0)
                assert obj["/Filter"] == "/DCTDecode" and obj.get_data() == expected.getvalue()
    assert replay_image_pdf(data, plan=result.plan).pdf_bytes == result.pdf_bytes
    path = tmp_path / "slices.pdf"
    path.write_bytes(result.pdf_bytes)
    assert _verify_pdf_pixels(path, 80, 340, result.plan.normalized_sha256, 80 * 340,
                              expected_cuts=result.plan.cuts, pixel_encoding="slice_jpeg") == "lossy_geometry_verified"


def test_prepare_hashes_shared_contiguous_pixels_once(monkeypatch):
    """记录实际调用的缓冲区，摘要与原生复核共享同一不可变字节串，重放单独复核一次。"""
    import docvortex.document.image_pagination as codec

    from docvortex._compute_backend import get_native

    native = get_native()
    planner = native.image_partition_plan
    buffers = []
    seen = []

    def record_plan(view, *args, **kwargs):
        """记录传给 Rust 的视图后转发真实规划，核对与摘要使用同一不可变字节串。"""
        assert isinstance(view, memoryview) and view.c_contiguous
        buffers.append(view.obj)
        return planner(view, *args, **kwargs)

    monkeypatch.setattr(native, "image_partition_plan", record_plan)
    original = codec._pixel_sha256

    def record(rgb):
        """记录每次像素摘要的输入，保留真实摘要计算。"""
        assert isinstance(rgb, bytes)
        seen.append(rgb)
        return original(rgb)

    monkeypatch.setattr(codec, "_pixel_sha256", record)
    data = _source(60, 300)
    result = prepare_image_pdf(data, pagination=ImagePaginationOptions())
    assert len(seen) == len(buffers) == 1 and seen[0] is buffers[0]
    replay_image_pdf(data, plan=result.plan)
    assert len(seen) == 2


@pytest.mark.parametrize(("key", "value"), [
    ("source_mode", []), ("source_mode", ""), ("algorithm_version", []), ("algorithm_version", ""),
    ("source_orientation", []), ("source_orientation", True),
])
def test_plan_rejects_invalid_scalar_identity_fields(key, value):
    """从 JSON 恢复时，参与计划摘要的标量必须是相应的不可变类型。"""
    payload = prepare_image_pdf(_source(), pagination=ImagePaginationOptions()).plan.to_dict()
    payload[key] = value
    with pytest.raises(ValueError, match=key):
        ImagePaginationPlan.from_dict(payload)


@pytest.mark.parametrize(("limit", "expected"), [(600, (33, 17)), (550, (17, 9)), (150, (9, 5))])
def test_large_jpeg_uses_bounded_decoder_and_replays_frozen_size(monkeypatch, limit, expected):
    """奇数边向上取整；解码器首次加载即使用预算内容量，放宽预算后重放不改变比例。"""
    from PIL import JpegImagePlugin
    from docvortex.document import image_pagination as ip

    with Image.new("RGB", (65, 33), "navy") as image, BytesIO() as buffer:
        image.save(buffer, format="JPEG")
        source = buffer.getvalue()
    original_load = JpegImagePlugin.JpegImageFile.load
    seen = []

    def checked_load(image):
        """监测真实 JPEG 像素分配，避免先解码整图再缩放。"""
        seen.append(image.size)
        assert image.size == expected
        return original_load(image)

    monkeypatch.setattr(JpegImagePlugin.JpegImageFile, "load", checked_load)
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", limit)
    result = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    plan = ImagePaginationPlan.from_dict(result.plan.to_dict())
    assert seen and (plan.width_px, plan.height_px) == expected
    assert plan.pixel_encoding == "flate_rgb" and plan.page_count == 1
    assert any(item.code == "jpeg_draft" for item in plan.diagnostics)
    assert plan.source_sha256 == hashlib.sha256(source).hexdigest()
    assert PdfReader(BytesIO(result.pdf_bytes)).pages[0].images[0].image.size == expected
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", 5000)
    assert replay_image_pdf(source, plan=plan).pdf_bytes == result.pdf_bytes
    # 损坏的计划不能把原尺寸 JPEG 写入已缩小的 PDF 图像对象。
    with pytest.raises(ValueError, match="compatible baseline JPEG"):
        replay_image_pdf(source, plan=replace(plan, pixel_encoding="passthrough_jpeg"))
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", expected[0] * expected[1] - 1)
    with pytest.raises(ImagePaginationLimitError, match="in-memory"):
        replay_image_pdf(source, plan=plan)


@pytest.mark.parametrize(("height", "expected_pages"), [(441, 1), (443, 2)])
def test_large_jpeg_uses_original_aspect_ratio(monkeypatch, height, expected_pages):
    """208×441 降采样为 104×221 后越过长图门槛，仍应单页；真正的长图可在留白处切开。"""
    from docvortex.document import image_pagination as ip

    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", 30_000)
    with Image.new("RGB", (208, height), "white") as image, BytesIO() as output:
        image.paste("black", (20, 44, 188, 154))
        image.paste("black", (20, 265, 188, 375))
        image.save(output, format="JPEG")
        plan = prepare_image_pdf(output.getvalue(), pagination=ImagePaginationOptions()).plan
    assert (plan.width_px, plan.height_px) == (104, (height + 1) // 2)
    assert plan.page_count == expected_pages
    assert (plan.status == "not_needed") == (expected_pages == 1)


def test_large_jpeg_rotation_and_source_limits(monkeypatch):
    """先按原始宽高检查源预算，按缩放后像素转正，显式无损及渐进 JPEG 不自动降采样。"""
    from docvortex.document import image_pagination as ip

    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", 600)
    with Image.new("RGB", (65, 33), "red") as image, BytesIO() as plain, BytesIO() as progressive:
        exif = Image.Exif()
        exif[274] = 6
        image.save(plain, format="JPEG", exif=exif)
        image.save(progressive, format="JPEG", progressive=True)
        source = plain.getvalue()
        other = progressive.getvalue()
    options = ImagePaginationOptions(max_source_pixels=65 * 33)
    result = prepare_image_pdf(source, pagination=options)
    assert (result.plan.width_px, result.plan.height_px) == (17, 33)
    assert result.plan.source_orientation == 6
    assert replay_image_pdf(source, plan=result.plan).pdf_bytes == result.pdf_bytes
    with pytest.raises(ImagePaginationLimitError, match="max_source_pixels"):
        prepare_image_pdf(source, pagination=replace(options, max_source_pixels=65 * 33 - 1))
    for payload, settings in [(other, options), (source, replace(options, encoding="lossless")), (source, None)]:
        with pytest.raises(ImagePaginationLimitError):
            prepare_image_pdf(payload, pagination=settings)
