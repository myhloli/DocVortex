"""单图 PDF 的保守结构适配；不读取通用页面渲染结果替换原文档。"""

from __future__ import annotations

import hashlib
import math
import zlib
from io import BytesIO

from PIL import Image
from pypdf import PdfReader
from pypdf.errors import PdfReadError
from pypdf.generic import BooleanObject, ContentStream, DecodedStreamObject

from .image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    PreparedSingleImagePdf,
    _MAX_MONOLITHIC_PIXELS,
    _rgb_icc_profile,
    _prepare_image_pdf,
)


class _NotApplicable(Exception):
    """表示结构超出窄适配范围，与损坏输入和资源耗尽区分。"""


class _MalformedSingleImagePdf(ValueError):
    """标记单图探测中的 PDF 结构错误，供长页入口保留可读原件。"""


def _entry(dictionary, key, default=None):
    """通过 pypdf 的下标访问解引用条目，只有省略的键才使用 PDF 默认值。"""
    return dictionary[key] if key in dictionary else default


def _filter(stream: dict) -> str | None:
    """只接收单层过滤器，避免隐式支持尚未核验的解码链。"""
    value = _entry(stream, "/Filter")
    if isinstance(value, list):
        if len(value) != 1:
            raise _NotApplicable("multiple_stream_filters")
        value = value[0].get_object()
    if value is not None and not isinstance(value, str):
        raise _NotApplicable("unsupported_stream_filter")
    return value


def _bounded_stream(stream: dict, limit: int) -> bytes:
    """对无过滤或单层 Flate 流设置独立解压上限，不改第三方全局保护。"""
    if _entry(stream, "/DecodeParms"):
        raise _NotApplicable("stream_decode_parameters")
    compressed = stream._data
    kind = _filter(stream)
    if kind is None:
        if len(compressed) > limit:
            raise ImagePaginationLimitError("PDF stream exceeds adaptation budget")
        return compressed
    if kind != "/FlateDecode":
        raise _NotApplicable("unsupported_stream_filter")
    return _inflate(compressed, limit)


def _inflate(compressed: bytes, limit: int) -> bytes:
    """在分配输出时限制 Flate 解压量，同时检查尾部及终止标记。"""
    decoder = zlib.decompressobj()
    try:
        decoded = decoder.decompress(compressed, limit + 1)
    except zlib.error as exc:
        raise ValueError("Invalid compressed PDF stream") from exc
    if len(decoded) > limit or decoder.unconsumed_tail:
        raise ImagePaginationLimitError("Decoded PDF stream exceeds adaptation budget")
    if not decoder.eof or decoder.unused_data:
        raise ValueError("Truncated or trailing PDF stream data")
    return decoded


def _numbers(values: list, count: int) -> tuple[float, ...]:
    """拒绝非数值和非有限几何，不能将字符串或布尔值当作 PDF 坐标。"""
    if len(values) != count or any(isinstance(value, bool) or not isinstance(value, (int, float)) for value in values):
        raise _NotApplicable("invalid_geometry")
    result = tuple(float(value) for value in values)
    if not all(math.isfinite(value) for value in result):
        raise _NotApplicable("invalid_geometry")
    return result


def _same_geometry(actual: tuple[float, ...], expected: tuple[float, ...]) -> bool:
    """只容忍 PDF 数字序列化误差，不把真实留边或裁剪视为完整覆盖。"""
    return all(math.isclose(a, b, rel_tol=1e-8, abs_tol=1e-6) for a, b in zip(actual, expected, strict=True))


def _page_geometry(page) -> tuple[float, ...]:
    """核对单页的正交旋转、完整可见页框、批注和透明组。"""
    if any(key in page for key in ("/Annots", "/Group", "/AA", "/VP")):
        raise _NotApplicable("page_overlays_or_annotations")
    if _entry(page, "/Rotate", 0) not in (0, 90, 180, 270) or _entry(page, "/UserUnit", 1) != 1:
        raise _NotApplicable("rotated_or_scaled_page")
    box = _numbers(list(page.mediabox), 4)
    if box[2] <= box[0] or box[3] <= box[1]:
        raise _NotApplicable("unsupported_media_box")
    if not _same_geometry(_numbers(list(page.cropbox), 4), box):
        raise _NotApplicable("cropped_page")
    return box


_INTENTS = {"/Perceptual", "/RelativeColorimetric", "/AbsoluteColorimetric", "/Saturation"}


def _state_intent(resources, operands, intent: str) -> str:
    """只解释不会改变图像外观的外部图形状态，并保留当前渲染意图。"""
    states = resources.get("/ExtGState")
    if len(operands) != 1 or states is None or operands[0] not in states.get_object():
        raise _NotApplicable("unsupported_extgstate")
    state = states.get_object()[operands[0]]
    if not isinstance(state, dict):
        raise _NotApplicable("unsupported_extgstate")
    defaults = {"/Type": "/ExtGState", "/SMask": "/None", "/OPM": 0}
    for key, value in state.items():
        value = value.get_object()
        if key in {"/ca", "/CA"}:
            valid = isinstance(value, (int, float)) and value == 1
        elif key == "/BM":
            valid = value == "/Normal" or value == ["/Normal"]
        elif key in {"/AIS", "/SA"}:
            valid = isinstance(value, BooleanObject)
        elif key in {"/OP", "/op"}:
            valid = isinstance(value, BooleanObject) and not value.value
        elif key == "/RI":
            valid = isinstance(value, str) and value in _INTENTS
            intent = value
        else:
            valid = key in defaults and value == defaults[key]
        if not valid:
            raise _NotApplicable("unsupported_extgstate")
    return intent


def _drawing(
    reader: PdfReader, page: object, box: tuple[float, ...], *, allow_letterboxed: bool = False
) -> tuple[object, tuple[float, ...], str]:
    """核验唯一图像及整页等价裁剪；长页入口可显式接受位于页框内的留边图像。"""
    if "/Resources" not in page:
        raise _NotApplicable("missing_image_resources")
    resources = page["/Resources"]
    if any(key not in {"/XObject", "/ProcSet", "/ExtGState"} for key in resources):
        raise _NotApplicable("additional_resources")
    if "/XObject" not in resources:
        raise _NotApplicable("missing_image_resources")
    objects = resources["/XObject"]
    if len(objects) != 1:
        raise _NotApplicable("image_object_count")
    name, reference = next(iter(objects.items()))
    image = reference.get_object()
    if image.get("/Subtype") != "/Image":
        raise _NotApplicable("form_or_nonimage_object")
    raw_contents = page.get("/Contents")
    if raw_contents is None:
        raise _NotApplicable("missing_image_drawing")
    contents = raw_contents.get_object()
    streams = contents if isinstance(contents, list) else [contents]
    if len(streams) > 16:
        raise ImagePaginationLimitError("Too many PDF content streams")
    decoded = bytearray()
    for stream in streams:
        decoded.extend(_bounded_stream(stream.get_object(), 65536 - len(decoded)))
        decoded.extend(b"\n")
        if len(decoded) > 65536:
            raise ImagePaginationLimitError("PDF content exceeds adaptation budget")
    content = DecodedStreamObject()
    content.set_data(bytes(decoded))
    operations = ContentStream(content, reader).operations
    if len(operations) > 4096:
        raise ImagePaginationLimitError("Too many PDF drawing operations")
    matrix = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    x0, y0, x1, y1 = box
    width_pt, height_pt = x1 - x0, y1 - y0
    intent = "/RelativeColorimetric"
    stack = []
    drawn = None
    drawing_intent = intent
    pending_clip = 0
    for operands, operator in operations:
        if pending_clip:
            if pending_clip == 1 and operator in {b"W", b"W*"} and not operands:
                pending_clip = 2
                continue
            if pending_clip == 2 and operator == b"n" and not operands:
                pending_clip = 0
                continue
            raise _NotApplicable("unsupported_clip_path")
        if operator == b"q" and not operands:
            if len(stack) >= 32:
                raise ImagePaginationLimitError("PDF graphics stack exceeds adaptation budget")
            stack.append((matrix, intent))
        elif operator == b"Q" and not operands:
            if not stack:
                raise _NotApplicable("unbalanced_graphics_stack")
            matrix, intent = stack.pop()
        elif operator == b"cm":
            a, b, c, d, e, f = _numbers(operands, 6)
            if b != 0 or c != 0 or a <= 0 or d <= 0:
                raise _NotApplicable("rotated_or_reflected_image")
            ma, _, _, md, me, mf = matrix
            matrix = (ma * a, 0.0, 0.0, md * d, ma * e + me, md * f + mf)
        elif operator == b"gs":
            intent = _state_intent(resources, operands, intent)
        elif operator == b"ri" and len(operands) == 1 and operands[0] in _INTENTS:
            intent = str(operands[0])
        elif operator == b"re":
            x, y, width, height = _numbers(operands, 4)
            a, _, _, d, e, f = matrix
            if not _same_geometry((a * x + e, d * y + f, a * width, d * height), (x0, y0, width_pt, height_pt)):
                raise _NotApplicable("partial_clip_or_path")
            pending_clip = 1
        elif operator == b"Do" and operands == [name]:
            a, _, _, d, e, f = matrix
            covered = _same_geometry(matrix, (width_pt, 0.0, 0.0, height_pt, x0, y0))
            if allow_letterboxed:
                covered = x0 - 1e-3 <= e and e + a <= x1 + 1e-3 and y0 - 1e-3 <= f and f + d <= y1 + 1e-3
            if drawn is not None or not covered:
                raise _NotApplicable("repeated_or_partial_image")
            drawn, drawing_intent = matrix, intent
        else:
            raise _NotApplicable("additional_drawing_or_unsupported_operator")
    if stack or pending_clip or drawn is None:
        raise _NotApplicable("incomplete_image_drawing")
    return image, drawn, drawing_intent


def _predicted_pixels(image, width: int, height: int, colors: int) -> bytes:
    """按已核准的行宽有界解压，逐行还原 PNG 五种滤波器的字节预测值。"""
    import numpy as np

    params = image["/DecodeParms"]
    # PDFium 按 Filter 的形状选择参数；混用名称和数组会忽略预测器并显示不同像素。
    if isinstance(image["/Filter"], list) != isinstance(params, list):
        raise _NotApplicable("mismatched_filter_parameters")
    if isinstance(params, list) and len(params) == 1:
        params = params[0].get_object()
    defaults = {"/Predictor": 1, "/Colors": 1, "/Columns": 1, "/BitsPerComponent": 8}
    if not isinstance(params, dict) or params.keys() - defaults.keys():
        raise _NotApplicable("unsupported_image_predictor")
    predictor, ncolors, columns, bits = values = tuple(_entry(params, k, v) for k, v in defaults.items())
    if (
        any(not isinstance(v, int) or isinstance(v, bool) for v in values)
        or predictor not in range(10, 16)
        or (ncolors, columns, bits) != (colors, width, 8)
    ):
        raise _NotApplicable("unsupported_image_predictor")
    stride = width * colors
    raw = _inflate(image._data, (stride + 1) * height)
    if len(raw) != (stride + 1) * height:
        raise ValueError("Incorrect predicted PDF image length")
    rows = np.frombuffer(raw, dtype=np.uint8).reshape(height, stride + 1)
    pixels = np.empty((height, stride), dtype=np.uint8)
    previous = bytes(stride)
    for row, dest in zip(rows, pixels, strict=True):
        kind = int(row[0])
        dest[:] = row[1:]
        if kind == 1:
            channels = dest.reshape(width, colors)
            np.cumsum(channels, axis=0, dtype=np.uint8, out=channels)
        elif kind == 2:
            dest += np.frombuffer(previous, dtype=np.uint8)
        elif kind in (3, 4):
            out = memoryview(dest)
            for i in range(stride):
                left = out[i - colors] if i >= colors else 0
                up = previous[i]
                if kind == 3:
                    prediction = (left + up) // 2
                else:
                    corner = previous[i - colors] if i >= colors else 0
                    a, b, c = abs(up - corner), abs(left - corner), abs(left + up - 2 * corner)
                    prediction = left if a <= b and a <= c else up if b <= c else corner
                out[i] = (out[i] + prediction) & 255
        elif kind != 0:
            raise ValueError("Invalid PNG row filter in PDF image")
        previous = memoryview(dest)
    return pixels.tobytes()


def _image_samples(
    image: object, matrix: tuple[float, ...], intent: str, options: ImagePaginationOptions, *, allow_letterboxed=False
) -> tuple[bytes | Image.Image, bytes | None]:
    """核验尺寸、色彩与遮罩，保留 JPEG 码流或交付调用方负责关闭的原始像素。"""
    for key in ("/Mask", "/SMask", "/SMaskInData", "/Decode", "/Alternates", "/OPI", "/OC"):
        if key in image:
            raise _NotApplicable("image_mask_or_interpretation")
    kind = _filter(image)
    if kind not in {None, "/DCTDecode", "/FlateDecode"}:
        raise _NotApplicable("unsupported_image_filter")
    for key, reason in (("/ImageMask", "unsupported_image_samples"), ("/Interpolate", "interpolated_image")):
        if key in image:
            flag = image[key]
            if not isinstance(flag, BooleanObject) or flag.value:
                raise _NotApplicable(reason)
    if _entry(image, "/BitsPerComponent") != 8:
        raise _NotApplicable("unsupported_image_samples")
    width, height = _entry(image, "/Width"), _entry(image, "/Height")
    if any(isinstance(value, bool) or not isinstance(value, int) or value <= 0 for value in (width, height)):
        raise ValueError("Invalid PDF image dimensions")
    if width * height > options.max_source_pixels:
        raise ImagePaginationLimitError("PDF image exceeds max_source_pixels")
    if width * height > _MAX_MONOLITHIC_PIXELS:
        raise _NotApplicable("image_exceeds_in_memory_pixel_budget")
    if not math.isclose(matrix[0], matrix[3] * width / height, rel_tol=1e-6, abs_tol=1e-3 if allow_letterboxed else 0):
        raise _NotApplicable("nonuniform_image_scale")
    color = image["/ColorSpace"]
    profile = None
    if isinstance(color, list) and len(color) == 2 and color[0].get_object() == "/ICCBased":
        icc = color[1].get_object()
        if _entry(icc, "/N") != 3 or _entry(icc, "/Alternate", "/DeviceRGB") != "/DeviceRGB" or "/Range" in icc:
            raise _NotApplicable("unsupported_icc_space")
        profile = _bounded_stream(icc, 4 * 1024 * 1024)
        if _entry(image, "/Intent", intent) not in (_INTENTS if allow_letterboxed else {"/Perceptual"}):
            raise _NotApplicable("unsupported_icc_rendering_intent")
        color = "/DeviceRGB"
    if not isinstance(color, str) or color not in {"/DeviceRGB", "/DeviceGray"}:
        raise _NotApplicable("unsupported_image_color_space")
    mode = "RGB" if color == "/DeviceRGB" else "L"
    if "/DecodeParms" in image and kind != "/FlateDecode":
        raise _NotApplicable("stream_decode_parameters")
    if kind == "/DCTDecode":
        payload = image._data
        with Image.open(BytesIO(payload)) as decoded:
            if decoded.format != "JPEG" or decoded.size != (width, height) or decoded.mode != mode:
                raise _NotApplicable("jpeg_sample_mismatch")
            if decoded.getexif().get(274, 1) != 1:
                raise _NotApplicable("jpeg_exif_orientation")
            if decoded.info.get("icc_profile") != profile:
                raise _NotApplicable("jpeg_pdf_color_profile_mismatch")
            if profile is not None:
                _rgb_icc_profile(profile)
        return payload, profile
    pixels = (
        _predicted_pixels(image, width, height, len(mode))
        if "/DecodeParms" in image
        else _bounded_stream(image, width * height * len(mode))
    )
    if len(pixels) != width * height * len(mode):
        raise ValueError("PDF image length does not match declared dimensions")
    return Image.frombytes(mode, (width, height), pixels), profile


def _extract_image(
    image: object, matrix: tuple[float, ...], intent: str, options: ImagePaginationOptions, *, allow_letterboxed=False
) -> bytes:
    """分页入口保留原始 JPEG，其余像素无损编码成 PNG。"""
    samples, profile = _image_samples(image, matrix, intent, options, allow_letterboxed=allow_letterboxed)
    if isinstance(samples, bytes):
        return samples
    with samples as decoded, BytesIO() as encoded:
        if profile is not None:
            decoded.info["icc_profile"] = profile
            _rgb_icc_profile(profile)
        decoded.save(encoded, format="PNG", icc_profile=profile)
        return encoded.getvalue()


def read_single_image_rgb(pdf_bytes: bytes, *, min_width: int, max_pixels: int) -> Image.Image | None:
    """仅对无覆盖、无旋转且完整铺页的单图返回自有 RGB 像素，不重新编码或渲染 PDF。"""
    options = ImagePaginationOptions(max_source_pixels=max_pixels)
    if len(pdf_bytes) > 256 * 1024 * 1024:
        return None
    try:
        with BytesIO(pdf_bytes) as stream:
            reader = PdfReader(stream, strict=True)
            if reader.is_encrypted or len(reader.pages) != 1:
                return None
            if any(key in reader.root_object for key in ("/AcroForm", "/OCProperties")):
                return None
            page = reader.pages[0]
            if _entry(page, "/Rotate", 0) != 0:
                return None
            image, matrix, intent = _drawing(reader, page, _page_geometry(page))
            width = _entry(image, "/Width")
            if not isinstance(width, int) or width < min_width:
                return None
            if _entry(image, "/ColorSpace") != "/DeviceRGB":
                return None
            samples, _ = _image_samples(image, matrix, intent, options)
            if isinstance(samples, Image.Image):
                return samples
            with Image.open(BytesIO(samples)) as decoded:
                return decoded.copy()
    except (_NotApplicable, ImagePaginationLimitError):
        return None
    except (PdfReadError, KeyError, IndexError, TypeError, AttributeError) as exc:
        raise ValueError("Malformed single-image PDF input") from exc


def prepare(pdf_bytes: bytes, options: ImagePaginationOptions) -> PreparedSingleImagePdf:
    """只将经过结构验证的完整图像交给公共分页器，拒绝路径原样返回 PDF。"""
    if not isinstance(pdf_bytes, bytes) or not pdf_bytes.startswith(b"%PDF-"):
        raise ValueError("Expected PDF bytes")
    if len(pdf_bytes) > 256 * 1024 * 1024:
        raise ImagePaginationLimitError("PDF input exceeds adaptation byte budget")
    identity = hashlib.sha256(pdf_bytes).hexdigest()
    try:
        with BytesIO(pdf_bytes) as source:
            reader = PdfReader(source, strict=True)
            if reader.is_encrypted:
                raise _NotApplicable("encrypted_pdf")
            if len(reader.pages) != 1:
                raise _NotApplicable("page_count")
            if any(key in reader.trailer["/Root"] for key in ("/AcroForm", "/OCProperties")):
                raise _NotApplicable("document_layers_or_forms")
            return _prepare_page(reader, reader.pages[0], pdf_bytes, identity, options)
    except _NotApplicable as exc:
        return PreparedSingleImagePdf("not_applicable", pdf_bytes, identity, reason=str(exc))
    except (PdfReadError, KeyError, IndexError, TypeError, AttributeError) as exc:
        raise ValueError("Malformed single-image PDF input") from exc


def _long_image_dimensions(image, rotation, options):
    """只读图像字典，按页面转正后的像素宽高筛选足够宽的超长图。"""
    width, height = _entry(image, "/Width"), _entry(image, "/Height")
    if not isinstance(width, int) or not isinstance(height, int):
        return False
    if rotation in (90, 270):
        width, height = height, width
    return width >= 400 and height > width * options.target_aspect_ratio * 1.5


def _prepare_page(
    reader, page, pdf_bytes, identity, options, *, probe_drawing=False, allow_letterboxed: bool = False
) -> PreparedSingleImagePdf:
    """在已核验文档中直接适配指定页，共用读取器而无需复制相邻页或资源。"""
    try:
        box = _page_geometry(page)
        try:
            image, matrix, intent = _drawing(reader, page, box, allow_letterboxed=allow_letterboxed)
        except ImagePaginationLimitError as exc:
            if probe_drawing:
                # 单图探测达到小流预算时，长页入口可用独立有界的原生路径继续。
                raise _NotApplicable("drawing_probe_limit") from exc
            raise
        rotation = _entry(page, "/Rotate", 0)
        if allow_letterboxed and not _long_image_dimensions(image, rotation, options):
            raise _NotApplicable("embedded_image_not_long")
        payload = _extract_image(image, matrix, intent, options, allow_letterboxed=allow_letterboxed)
        if rotation:
            transpose = {90: Image.Transpose.ROTATE_270, 180: Image.Transpose.ROTATE_180, 270: Image.Transpose.ROTATE_90}
            with Image.open(BytesIO(payload)) as decoded, decoded.transpose(transpose[rotation]) as upright, BytesIO() as png:
                upright.save(png, format="PNG", icc_profile=decoded.info.get("icc_profile"))
                payload = png.getvalue()
        image_intent = _entry(image, "/Intent", intent) if allow_letterboxed else "/Perceptual"
    except _NotApplicable as exc:
        return PreparedSingleImagePdf(status="not_applicable", pdf_bytes=pdf_bytes, source_pdf_sha256=identity, reason=str(exc))
    except (PdfReadError, KeyError, IndexError, TypeError, AttributeError) as exc:
        raise _MalformedSingleImagePdf("Malformed single-image PDF input") from exc

    prepared = _prepare_image_pdf(payload, pagination=options, intent=image_intent)
    return PreparedSingleImagePdf(
        status="prepared",
        pdf_bytes=prepared.pdf_bytes,
        source_pdf_sha256=identity,
        plan=prepared.plan,
        source_image_sha256=hashlib.sha256(payload).hexdigest(),
        source_image_bytes=payload,
        source_matrix=matrix,
    )
