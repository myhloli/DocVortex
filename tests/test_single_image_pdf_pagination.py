"""单图 PDF 适配的结构正反例，独立核验原像素、源身份与色彩解释。"""

from contextlib import closing
from dataclasses import replace
import hashlib
from io import BytesIO
import struct
import zlib

import numpy as np
from PIL import Image, ImageCms, ImageDraw
import pypdfium2 as pdfium
from pypdf import PdfReader, PdfWriter
from pypdf.generic import (
    ArrayObject,
    BooleanObject,
    DecodedStreamObject,
    DictionaryObject,
    EncodedStreamObject,
    FloatObject,
    NameObject,
    NumberObject,
)
import pytest

from docvortex.document.image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    ImagePaginationPlan,
    _encode_pdf,
    _normalized_image,
    prepare_image_pdf,
    prepare_single_image_pdf,
)


def _jpeg(*, icc: bool = False, orientation: int = 1) -> bytes:
    """绘制已知字行及颜色带，并可附标准 RGB ICC 和 EXIF 反例。"""
    with Image.new("RGB", (120, 650), "white") as source, BytesIO() as output:
        draw = ImageDraw.Draw(source)
        for top in range(16, 640, 16):
            draw.text((10, top), "Test document", fill=(30, 60, 90))
        draw.rectangle((25, 100, 90, 150), fill=(150, 100, 50))
        exif = Image.Exif()
        exif[274] = orientation
        profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes() if icc else None
        source.save(output, format="JPEG", quality=95, icc_profile=profile, exif=exif)
        return output.getvalue()


def _wrapped(jpeg: bytes, *, change: str | None = None, clip: bool = False) -> bytes:
    """直接构造 PDF 对象和绘制流，避免复用待测适配器作为正反例生成器。"""
    with Image.open(BytesIO(jpeg)) as image:
        width, height = image.size
        profile = image.info.get("icc_profile")
    with PdfWriter() as writer, BytesIO() as output:
        page = writer.add_blank_page(width, height)
        stream = EncodedStreamObject()
        stream._data = jpeg
        stream.update(
            {
                NameObject("/Type"): NameObject("/XObject"),
                NameObject("/Subtype"): NameObject("/Image"),
                NameObject("/Width"): NumberObject(width),
                NameObject("/Height"): NumberObject(height),
                NameObject("/BitsPerComponent"): NumberObject(8),
                NameObject("/ColorSpace"): NameObject("/DeviceRGB"),
                NameObject("/Filter"): NameObject("/DCTDecode"),
            }
        )
        if profile:
            icc = DecodedStreamObject()
            icc.set_data(profile)
            icc[NameObject("/N")] = NumberObject(3)
            stream[NameObject("/ColorSpace")] = ArrayObject([NameObject("/ICCBased"), writer._add_object(icc)])
        objects = DictionaryObject({NameObject("/Picture"): writer._add_object(stream)})
        page[NameObject("/Resources")] = DictionaryObject({NameObject("/XObject"): objects})
        prefix = f"0 0 {width} {height} re W n\n" if clip else ""
        intent = "/Perceptual ri\n" if profile else ""
        matrix = f"{width} 0 0 {height} 0 0"
        suffix = ""
        if change == "two_pages":
            writer.add_blank_page(width, height)
        elif change in {"rotation", "rotate180", "rotate270"}:
            page[NameObject("/Rotate")] = NumberObject({"rotation": 90, "rotate180": 180, "rotate270": 270}[change])
        elif change == "user_unit":
            page[NameObject("/UserUnit")] = NumberObject(2)
        elif change == "crop":
            page[NameObject("/CropBox")] = ArrayObject([FloatObject(v) for v in (0, 10, width, height)])
        elif change in {"offset_media", "unshifted_offset"}:
            page[NameObject("/MediaBox")] = ArrayObject([FloatObject(v) for v in (10, -20, width + 10, height - 20)])
            if change == "offset_media":
                matrix = f"{width} 0 0 {height} 10 -20"
                prefix = f"10 -20 {width} {height} re W n\n"
        elif change in {"benign_gs", "translucent_gs", "blend_gs", "softmask_gs"}:
            gs = DictionaryObject({NameObject("/ca"): FloatObject(0.5 if change == "translucent_gs" else 1),
                                   NameObject("/CA"): NumberObject(1), NameObject("/Type"): NameObject("/ExtGState"),
                                   NameObject("/SMask"): NameObject("/None"), NameObject("/OP"): BooleanObject(False),
                                   NameObject("/BM"): ArrayObject([NameObject("/Normal")]),
                                   NameObject("/RI"): NameObject("/Perceptual")})
            if change == "blend_gs":
                gs[NameObject("/BM")] = NameObject("/Multiply")
            if change == "softmask_gs":
                gs[NameObject("/SMask")] = DictionaryObject()
            page["/Resources"][NameObject("/ExtGState")] = DictionaryObject({NameObject("/GS"): writer._add_object(gs)})
            intent = "/GS gs\n"
        elif change == "annotation":
            page[NameObject("/Annots")] = ArrayObject([DictionaryObject({NameObject("/Subtype"): NameObject("/Text")})])
        elif change == "group":
            page[NameObject("/Group")] = DictionaryObject({NameObject("/S"): NameObject("/Transparency")})
        elif change == "mask":
            stream[NameObject("/Mask")] = ArrayObject([NumberObject(0), NumberObject(0)] * 3)
        elif change == "soft_mask":
            stream[NameObject("/SMask")] = writer._add_object(DecodedStreamObject())
        elif change == "image_mask":
            stream[NameObject("/ImageMask")] = BooleanObject(True)
        elif change == "decode":
            stream[NameObject("/Decode")] = ArrayObject([NumberObject(1), NumberObject(0)] * 3)
        elif change == "second_image":
            objects[NameObject("/Other")] = objects[NameObject("/Picture")]
        elif change == "form":
            stream[NameObject("/Subtype")] = NameObject("/Form")
        elif change == "text":
            suffix = "BT (hidden text) Tj ET"
        elif change == "drawing":
            suffix = "1 1 10 10 re f"
        elif change == "partial_clip":
            prefix = "0 0 10 10 re W n\n"
        elif change == "painted_rect":
            prefix = f"0 0 {width} {height} re f\n"
        elif change == "rotated_matrix":
            matrix = f"0 {height} {-width} 0 {width} 0"
        elif change == "reflected_matrix":
            matrix = f"{-width} 0 0 {height} {width} 0"
        elif change == "partial_image":
            matrix = f"{width - 1} 0 0 {height} 0 0"
        elif change == "nonuniform_scale":
            page[NameObject("/MediaBox")] = ArrayObject([FloatObject(v) for v in (0, 0, width, height + 50)])
            matrix = f"{width} 0 0 {height + 50} 0 0"
        elif change == "repeat":
            suffix = f"q {matrix} cm /Picture Do Q"
        elif change == "icc_mismatch":
            stream[NameObject("/ColorSpace")] = NameObject("/DeviceRGB")
        elif change == "intent":
            intent = "/Saturation ri\n"
        elif change == "wrong_dimensions":
            stream[NameObject("/Width")] = NumberObject(width * 2)
            stream[NameObject("/Height")] = NumberObject(height * 2)
        elif change == "budget_contents":
            prefix = " " * 70000
        content = DecodedStreamObject()
        content.set_data(f"q\n{prefix}{intent}{matrix} cm /Picture Do Q\n{suffix}".encode("ascii"))
        page[NameObject("/Contents")] = writer._add_object(content.flate_encode())
        writer.write(output)
        return output.getvalue()


@pytest.mark.parametrize("icc,clip", [(False, False), (False, True), (True, True)])
def test_single_image_adapter_matches_direct_image_input(icc: bool, clip: bool) -> None:
    """直接图片与严格 PDF 适配得到相同切点和字节，保留 PDF 与图像两层来源身份。"""
    jpeg = _jpeg(icc=icc)
    pdf = _wrapped(jpeg, clip=clip)
    options = ImagePaginationOptions(dpi=72)
    direct = prepare_image_pdf(jpeg, pagination=options)
    result = prepare_single_image_pdf(pdf, pagination=options)
    assert result.status == "prepared" and result.reason is None
    assert result.pdf_bytes == direct.pdf_bytes
    assert result.plan == direct.plan
    assert result.source_pdf_sha256 == hashlib.sha256(pdf).hexdigest()
    assert result.source_image_sha256 == hashlib.sha256(jpeg).hexdigest()
    assert result.source_image_bytes == jpeg
    assert result.source_matrix == (120, 0, 0, 650, 0, 0)
    assert result.plan.page_count > 1
    rebuilt = b"".join(
        page["/Resources"]["/XObject"]["/Image0"].get_data() for page in PdfReader(BytesIO(result.pdf_bytes)).pages
    )
    assert hashlib.sha256(rebuilt).hexdigest() == result.plan.normalized_sha256


@pytest.mark.parametrize(
    "change",
    [
        "two_pages",
        "translucent_gs",
        "blend_gs",
        "softmask_gs",
        "user_unit",
        "crop",
        "unshifted_offset",
        "annotation",
        "group",
        "mask",
        "soft_mask",
        "image_mask",
        "decode",
        "second_image",
        "form",
        "text",
        "drawing",
        "partial_clip",
        "painted_rect",
        "rotated_matrix",
        "reflected_matrix",
        "partial_image",
        "nonuniform_scale",
        "repeat",
        "wrong_dimensions",
    ],
)
def test_adapter_rejects_unsupported_structures_without_touching_pdf(change: str) -> None:
    """不能只看长宽比：混合内容、裁剪或不确定变换必须原样返回且不生成计划。"""
    pdf = _wrapped(_jpeg(), change=change)
    result = prepare_single_image_pdf(pdf, pagination=ImagePaginationOptions())
    assert result.status == "not_applicable" and result.reason
    assert result.pdf_bytes is pdf
    assert result.plan is None and result.source_matrix is None


@pytest.mark.parametrize("change", ["icc_mismatch", "intent"])
def test_adapter_rejects_color_interpretations_not_preserved_by_shared_encoder(change: str) -> None:
    """JPEG 与 PDF 色彩配置不一致或渲染意图尚未支持时保守拒绝。"""
    result = prepare_single_image_pdf(_wrapped(_jpeg(icc=True), change=change), pagination=ImagePaginationOptions())
    assert result.status == "not_applicable"


def test_adapter_rejects_jpeg_exif_rotation_and_encrypted_input() -> None:
    """PDF 图像坐标不能套用 JPEG EXIF 旋转，加密 PDF 不尝试解密后适配。"""
    pdf = _wrapped(_jpeg(orientation=6))
    assert prepare_single_image_pdf(pdf, pagination=ImagePaginationOptions()).status == "not_applicable"
    with PdfWriter(clone_from=BytesIO(_wrapped(_jpeg()))) as writer, BytesIO() as output:
        writer.encrypt("secret")
        writer.write(output)
        result = prepare_single_image_pdf(output.getvalue(), pagination=ImagePaginationOptions())
    assert result.reason == "encrypted_pdf"


def test_adapter_separates_invalid_input_and_resource_exhaustion() -> None:
    """损坏输入和预算不足抛明确异常，不能标记成结构不适用掩盖错误。"""
    with pytest.raises(ValueError, match="PDF"):
        prepare_single_image_pdf(b"not a PDF", pagination=ImagePaginationOptions())
    with pytest.raises(ValueError, match="Malformed"):
        prepare_single_image_pdf(b"%PDF-1.4\ntruncated", pagination=ImagePaginationOptions())
    with pytest.raises(ImagePaginationLimitError):
        prepare_single_image_pdf(_wrapped(_jpeg()), pagination=ImagePaginationOptions(max_source_pixels=100))
    with pytest.raises(ImagePaginationLimitError):
        prepare_single_image_pdf(_wrapped(_jpeg(), change="budget_contents"), pagination=ImagePaginationOptions())


def test_lossless_flate_pdf_can_use_same_adapter() -> None:
    """本库无损单页封装经明确调用可分页，适配器不依赖 JPEG 专用文件名。"""
    one = prepare_image_pdf(_jpeg(), pagination=ImagePaginationOptions(mode="none", encoding="lossless"))
    paged = prepare_single_image_pdf(one.pdf_bytes, pagination=ImagePaginationOptions())
    assert paged.status == "prepared" and paged.plan.page_count > 1
    assert paged.plan.normalized_sha256 == one.plan.normalized_sha256


def test_icc_identity_and_rendering_survive_lossless_encoding() -> None:
    """ICC 字节纳入计划并原样写入 PDF；独立 PDFium 比较单页原文与逐片显示。"""
    jpeg = _jpeg(icc=True)
    result = prepare_single_image_pdf(_wrapped(jpeg, clip=True), pagination=ImagePaginationOptions(dpi=72))
    with Image.open(BytesIO(jpeg)) as image:
        profile = image.info["icc_profile"]
    assert result.plan.normalized_icc_sha256 == hashlib.sha256(profile).hexdigest()
    assert ImagePaginationPlan.from_dict(result.plan.to_dict()) == result.plan
    for page in PdfReader(BytesIO(result.pdf_bytes)).pages:
        obj = page["/Resources"]["/XObject"]["/Image0"]
        assert obj["/ColorSpace"][1].get_object().get_data() == profile
        assert obj["/Intent"] == "/Perceptual"
    with (
        closing(pdfium.PdfDocument(_wrapped(jpeg, clip=True))) as original,
        closing(pdfium.PdfDocument(result.pdf_bytes)) as derived,
    ):
        with closing(original[0]) as page, closing(page.render(scale=1)) as bitmap, bitmap.to_pil() as rendered:
            for index, (_, top, _, bottom) in enumerate(result.plan.source_rects):
                with closing(derived[index]) as part, closing(part.render(scale=1)) as part_bitmap:
                    with part_bitmap.to_pil() as actual, rendered.crop((0, top, 120, bottom)) as expected:
                        assert actual.tobytes() == expected.tobytes()
    with _normalized_image(jpeg, 100_000) as (normalized, _, _):
        with pytest.raises(ValueError, match="color profile"):
            _encode_pdf(np.asarray(normalized), replace(result.plan, normalized_icc_sha256="0" * 64), profile=profile)
        # 旧计划明确没有 ICC 时，重放仍使用原 DeviceRGB，身份不增加空字段。
        old = replace(result.plan, normalized_icc_sha256=None)
        assert "normalized_icc_sha256" not in old.to_dict()
        legacy = _encode_pdf(np.asarray(normalized), old)
        assert PdfReader(BytesIO(legacy)).pages[0]["/Resources"]["/XObject"]["/Image0"]["/ColorSpace"] == "/DeviceRGB"


def _predictor_pdf(*, rotation=0, predictor=12, colors=3, bad_filter=False, excess=False, array=False):
    """从独立 PNG 编码器取得带预测的行，叠加旋转和默认外部图形状态。"""
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_wrapped(_jpeg(), change="benign_gs"))).pages[0])
        page.rotate(rotation)
        obj = page["/Resources"]["/XObject"]["/Picture"]
        with Image.open(BytesIO(obj._data)) as pixels, BytesIO() as png:
            pixels.save(png, format="PNG")
            data = png.getvalue()
        offset = 8
        compressed = bytearray()
        while offset < len(data):
            length = struct.unpack_from(">I", data, offset)[0]
            if data[offset + 4:offset + 8] == b"IDAT":
                compressed.extend(data[offset + 8:offset + 8 + length])
            offset += length + 12
        if bad_filter or excess:
            raw = zlib.decompress(compressed)
            compressed = zlib.compress(b"\xff" + raw[1:] if bad_filter else raw + b"x")
        obj._data = bytes(compressed)
        flate = NameObject("/FlateDecode")
        obj[NameObject("/Filter")] = ArrayObject([flate]) if array else flate
        params = DictionaryObject({NameObject("/Predictor"): NumberObject(predictor), NameObject("/Colors"): NumberObject(colors),
                                   NameObject("/Columns"): obj["/Width"], NameObject("/BitsPerComponent"): NumberObject(8)})
        obj[NameObject("/DecodeParms")] = ArrayObject([params]) if array else params
        writer.write(out)
        return out.getvalue()


def _check_adapter_render(source):
    """独立使用 PDFium 拼接派生页，与源页转正后的所有 RGB 像素逐个比较。"""
    result = prepare_single_image_pdf(source, pagination=ImagePaginationOptions(dpi=72, encoding="lossless"))
    assert result.status == "prepared", result.reason
    parts = []
    with closing(pdfium.PdfDocument(result.pdf_bytes)) as doc:
        for i in range(len(doc)):
            with closing(doc[i]) as page, closing(page.render(scale=1)) as bmp, bmp.to_pil() as image:
                parts.append(np.array(image))
    with closing(pdfium.PdfDocument(source)) as doc, closing(doc[0]) as page:
        with closing(page.render(scale=1)) as bmp, bmp.to_pil() as image:
            assert np.array_equal(np.asarray(image), np.concatenate(parts))
    return result


@pytest.mark.parametrize("change", ["rotation", "rotate180", "rotate270", "offset_media", "benign_gs"])
def test_single_image_adapter_preserves_visual_pixels(change):
    """完整平移页框、三种直角旋转及默认透明状态均应保留阅读器像素。"""
    _check_adapter_render(_wrapped(_jpeg(), change=change, clip=True))


@pytest.mark.parametrize("rotation,array", [(0, False), (90, True), (180, True), (270, False)])
def test_predicted_flate_rotation_and_extgstate_match_pdfium(rotation, array):
    """同时覆盖 PNG 行预测器、外部状态与正交旋转，按独立原页比对。"""
    _check_adapter_render(_predictor_pdf(rotation=rotation, array=array))


def test_predicted_flate_is_bounded_and_rejects_unsupported_parameters():
    """只接受声明尺寸一致的 PNG 预测器，损坏行、超额解压和不支持的参数分开报告。"""
    options = ImagePaginationOptions()
    for kwargs in ({"predictor": 2}, {"colors": 1}):
        assert prepare_single_image_pdf(_predictor_pdf(**kwargs), pagination=options).reason == "unsupported_image_predictor"
    with pytest.raises(ValueError, match="row filter"):
        prepare_single_image_pdf(_predictor_pdf(bad_filter=True), pagination=options)
    with pytest.raises(ImagePaginationLimitError, match="Decoded PDF stream"):
        prepare_single_image_pdf(_predictor_pdf(excess=True), pagination=options)


def test_predictor_parameter_shape_matches_filter():
    """名称过滤器与数组参数混用时 PDFium 忽略预测器，故保留原 PDF。"""
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_predictor_pdf(array=True))).pages[0])
        page["/Resources"]["/XObject"]["/Picture"][NameObject("/Filter")] = NameObject("/FlateDecode")
        writer.write(out)
        source = out.getvalue()
    result = prepare_single_image_pdf(source, pagination=ImagePaginationOptions())
    assert result.reason == "mismatched_filter_parameters" and result.pdf_bytes is source


def test_grayscale_png_predictor_all_five_row_filters():
    """以手算的灰度行核对五种滤波、首列处理及字节溢出回绕。"""
    from docvortex.document._single_image_pdf import _predicted_pixels

    image = EncodedStreamObject()
    image[NameObject("/Filter")] = NameObject("/FlateDecode")
    image[NameObject("/DecodeParms")] = DictionaryObject({NameObject("/Predictor"): NumberObject(15), NameObject("/Columns"): NumberObject(3)})
    image._data = zlib.compress(bytes([0, 10, 20, 30, 1, 15, 6, 12, 2, 248, 29, 67, 3, 17, 54, 26, 4, 5, 212, 41]))
    assert _predicted_pixels(image, 3, 5, 1) == bytes([10, 20, 30, 15, 21, 33, 7, 50, 100, 20, 89, 120, 25, 45, 130])


@pytest.mark.parametrize(("change", "reason"), [
    ("indirect", None), ("mask_false", None), ("jpx", "unsupported_image_filter"),
    ("interpolate", "interpolated_image"), ("missing_colors", "unsupported_image_predictor"),
    ("missing_columns", "unsupported_image_predictor"), ("float_bits", "unsupported_image_predictor"),
    ("boolean_colors", "unsupported_image_predictor"),
])
def test_pdf_image_dictionary_defaults_and_references(change, reason):
    """直接及间接条目均遵循图像字典默认值，未知过滤器优先退出并保留原件。"""
    with PdfWriter() as writer, BytesIO() as out:
        page = writer.add_page(PdfReader(BytesIO(_predictor_pdf(predictor=15))).pages[0])
        obj = page["/Resources"]["/XObject"]["/Picture"]
        params = obj["/DecodeParms"]
        if change == "indirect":
            for key in list(params):
                params[key] = writer._add_object(params[key])
            for key in ("/Width", "/Height", "/BitsPerComponent", "/ColorSpace", "/Filter", "/DecodeParms"):
                obj[NameObject(key)] = writer._add_object(obj[key])
            for key, value in (("/Rotate", 0), ("/UserUnit", 1)):
                page[NameObject(key)] = writer._add_object(NumberObject(value))
        elif change == "jpx":
            del obj["/ColorSpace"]
            obj[NameObject("/Filter")] = NameObject("/JPXDecode")
        elif change == "mask_false":
            obj[NameObject("/ImageMask")] = writer._add_object(BooleanObject(False))
        elif change == "interpolate":
            obj[NameObject("/Interpolate")] = writer._add_object(BooleanObject(True))
        elif change == "float_bits":
            params[NameObject("/BitsPerComponent")] = FloatObject(8.5)
        elif change == "boolean_colors":
            params[NameObject("/Colors")] = BooleanObject(True)
        else:
            del params["/Colors" if change == "missing_colors" else "/Columns"]
        writer.write(out)
        source = out.getvalue()
    result = prepare_single_image_pdf(source, pagination=ImagePaginationOptions())
    assert result.reason == reason
    if reason is None:
        assert result.status == "prepared" and result.plan.width_px == 120
    else:
        assert result.status == "not_applicable" and result.pdf_bytes is source
