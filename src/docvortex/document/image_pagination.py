"""长图与宽幅折页的不可变分页契约、原像素 PDF 封装和重放。"""

from __future__ import annotations

import hashlib
import json
import math
import re
import struct
import zlib
from contextlib import closing, ExitStack, contextmanager, suppress
from dataclasses import asdict, dataclass, field, replace
from io import BytesIO
from typing import Iterator, Literal, TYPE_CHECKING

if TYPE_CHECKING:
    import numpy as np
    from PIL import Image


_MAX_MONOLITHIC_PIXELS = 80_000_000
_STREAMING_THRESHOLD_PIXELS = 50_000_000
_STREAMING_MAX_WIDTH = 8_192
_IMAGE_PAGINATION_VERSION = "image-pagination-v9"
_FOLD_PAGE_KEY = "/DocVortexFoldPanel"

PaginationStatus = Literal["not_needed", "partitioned", "partitioned_with_tall_regions", "no_safe_partition"]


class ImagePaginationLimitError(ValueError):
    """输入或规划超过显式资源预算，区别于不存在安全切点。"""


@dataclass(frozen=True)
class ImagePaginationOptions:
    """约束目标高宽比和资源上限，内部像素阈值不作为公共参数。"""

    mode: Literal["auto", "none"] = "auto"
    target_aspect_ratio: float = math.sqrt(2.0)
    dpi: float = 200.0
    max_source_pixels: int = 320_000_000
    max_analysis_pixels: int = 8_000_000
    max_candidates: int = 20_000
    max_search_edges: int = 2_000_000
    max_pages: int = 1_000
    max_page_height_px: int | None = 3400
    encoding: Literal["auto", "lossless", "jpeg"] = "auto"
    _min_page_height_px = 64

    def _should_paginate(self, width: int, height: int) -> bool:
        """仅按转正后的高宽比识别长图，页高上限只约束后续切片。"""
        return self.mode == "auto" and height / width > self.target_aspect_ratio * 1.5

    def __post_init__(self) -> None:
        """在解码和跨语言调用前拒绝非有限数值、布尔预算与零上限。"""
        if self.mode not in {"auto", "none"}:
            raise ValueError("Pagination mode must be auto or none")
        for name in ("target_aspect_ratio", "dpi"):
            value = getattr(self, name)
            if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or value <= 0:
                raise ValueError(f"{name} must be a finite positive number")
        if self.target_aspect_ratio < 1:
            raise ValueError("target_aspect_ratio must describe a portrait page")
        for name in ("max_source_pixels", "max_analysis_pixels", "max_candidates", "max_search_edges", "max_pages"):
            if type(getattr(self, name)) is not int or getattr(self, name) <= 0:
                raise ValueError(f"{name} must be a positive integer")
        if self.max_page_height_px is not None and (
            type(self.max_page_height_px) is not int or self.max_page_height_px < self._min_page_height_px
        ):
            raise ValueError(f"max_page_height_px must be None or an integer >= {self._min_page_height_px}")
        if self.encoding not in {"auto", "lossless", "jpeg"}:
            raise ValueError("encoding must be auto, lossless or jpeg")
        if self.max_candidates < 2:
            raise ValueError("max_candidates must allow both source endpoints")


@dataclass(frozen=True)
class _PdfGridOptions(ImagePaginationOptions):
    """记录 PDF 分析网格中的实际页高上限，缩小后允许不足 64 个像素。"""

    _min_page_height_px = 1

    @classmethod
    def from_values(cls, **values):
        """仅在缩小后的上限低于公开参数下限时，才使用内部网格参数类型。"""
        cap = values.get("max_page_height_px")
        options_type = cls if type(cap) is int and cap < ImagePaginationOptions._min_page_height_px else ImagePaginationOptions
        return options_type(**values)

    @classmethod
    def at_scale(cls, options, plan_scale, output_scale):
        """把输出像素上限向下取整到规划网格，冻结切点时保留实际使用的数值。"""
        cap = options.max_page_height_px
        plan_cap = None if cap is None else max(1, math.floor(cap * (plan_scale / output_scale)))
        return cls.from_values(**(asdict(options) | {"dpi": plan_scale * 72, "max_page_height_px": plan_cap}))


@dataclass(frozen=True)
class PaginationDiagnostic:
    """保存可定位到原图纵向区间的保守退让或规范化说明。"""

    code: str
    message: str
    source_y_range: tuple[int, int] | None = None

    def __post_init__(self) -> None:
        """诊断只携带不可变且合法的定位信息，不允许隐藏可变容器。"""
        if not isinstance(self.code, str) or not self.code or not isinstance(self.message, str):
            raise ValueError("Diagnostic code and message must be strings")
        value = self.source_y_range
        if value is not None and (
            not isinstance(value, tuple)
            or len(value) != 2
            or any(type(item) is not int for item in value)
            or not 0 <= value[0] < value[1]
        ):
            raise ValueError("Diagnostic source range must be a non-empty integer interval")


@dataclass(frozen=True)
class ImagePaginationPlan:
    """冻结切点与规范源身份，避免旧结果随新算法重新分页。"""

    source_sha256: str
    normalized_sha256: str
    width_px: int
    height_px: int
    cuts: tuple[int, ...]
    options: ImagePaginationOptions
    status: PaginationStatus
    diagnostics: tuple[PaginationDiagnostic, ...] = ()
    source_mode: str = "RGB"
    source_orientation: int = 1
    schema_version: int = 1
    algorithm_version: str = _IMAGE_PAGINATION_VERSION
    pixel_encoding: Literal["flate_rgb", "legacy_jpeg", "passthrough_jpeg", "slice_jpeg"] = "flate_rgb"
    normalized_icc_sha256: str | None = None
    axis: Literal["x", "y"] = "y"
    _omitted_options: tuple[str, ...] = field(default=(), init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        """校验冻结计划的整数连续覆盖与资源合同，禁止加载退化或可变计划。"""
        if not isinstance(self.options, ImagePaginationOptions):
            raise ValueError("Plan options must use ImagePaginationOptions")
        if type(self.schema_version) is not int or (self.schema_version, self.axis) not in ((1, "y"), (2, "x")):
            raise ValueError("Unsupported image pagination plan schema")
        if self.axis == "x" and (self.status != "partitioned" or self.options.mode != "auto"):
            raise ValueError("Horizontal pagination requires a partitioned image")
        if not isinstance(self.algorithm_version, str) or not self.algorithm_version:
            raise ValueError("algorithm_version must be a non-empty string")
        if not isinstance(self.source_mode, str) or not self.source_mode:
            raise ValueError("source_mode must be a non-empty string")
        if type(self.source_orientation) is not int:
            raise ValueError("source_orientation must be an integer")
        if self.pixel_encoding not in {"flate_rgb", "legacy_jpeg", "passthrough_jpeg", "slice_jpeg"}:
            raise ValueError("Unsupported pagination pixel encoding")
        if self.status not in {"not_needed", "partitioned", "partitioned_with_tall_regions", "no_safe_partition"}:
            raise ValueError("Invalid pagination status")
        if type(self.width_px) is not int or type(self.height_px) is not int or min(self.width_px, self.height_px) <= 0:
            raise ValueError("Plan dimensions must be positive integers")
        if not isinstance(self.cuts, tuple) or not isinstance(self.diagnostics, tuple):
            raise ValueError("Plan cuts and diagnostics must be immutable tuples")
        if any(not isinstance(item, PaginationDiagnostic) for item in self.diagnostics):
            raise ValueError("Plan diagnostics must use PaginationDiagnostic")
        if any(item.source_y_range is not None and item.source_y_range[1] > self.height_px for item in self.diagnostics):
            raise ValueError("Diagnostic range exceeds source height")
        extent = self.width_px if self.axis == "x" else self.height_px
        if len(self.cuts) < 2 or self.cuts[0] != 0 or self.cuts[-1] != extent:
            raise ValueError("Plan cuts must cover the full source axis")
        if any(type(cut) is not int for cut in self.cuts) or any(a >= b for a, b in zip(self.cuts, self.cuts[1:])):
            raise ValueError("Plan cuts must be strictly increasing integers")
        if self.width_px * self.height_px > self.options.max_source_pixels or self.page_count > self.options.max_pages:
            raise ImagePaginationLimitError("Plan exceeds source pixel or page budget")
        if self.status in {"not_needed", "no_safe_partition"} and self.page_count != 1:
            raise ValueError("Single-page statuses cannot contain multiple pages")
        if self.status in {"partitioned", "partitioned_with_tall_regions"} and self.page_count < 2:
            raise ValueError("Partitioned statuses require multiple pages")
        if self.pixel_encoding == "passthrough_jpeg" and self.status != "not_needed":
            raise ValueError("JPEG passthrough requires a single unpartitioned page")
        identities = (self.source_sha256, self.normalized_sha256)
        if self.normalized_icc_sha256 is not None:
            identities += (self.normalized_icc_sha256,)
        for value in identities:
            if not isinstance(value, str) or len(value) != 64 or any(char not in "0123456789abcdef" for char in value):
                raise ValueError("Plan identities must be lowercase SHA-256 hashes")

    @property
    def page_count(self) -> int:
        """根据冻结的半开区间得到派生 PDF 的页数。"""
        return len(self.cuts) - 1

    @property
    def source_rects(self) -> tuple[tuple[int, int, int, int], ...]:
        """按冻结轴返回无重叠、无遗漏且保持源方向的切片。"""
        if self.axis == "x":
            return tuple((a, 0, b, self.height_px) for a, b in zip(self.cuts, self.cuts[1:]))
        return tuple((0, a, self.width_px, b) for a, b in zip(self.cuts, self.cuts[1:]))

    def to_dict(self) -> dict:
        """生成独立的 JSON 兼容副本，不泄露可修改的内部容器。"""
        value = asdict(self)
        if self.schema_version == 1:
            value.pop("axis")
        for key in value.pop("_omitted_options"):
            value["options"].pop(key)
        # 不添加空字段，历史未标记 ICC 的计划重读后仍保持原来的缓存身份。
        if self.normalized_icc_sha256 is None:
            value.pop("normalized_icc_sha256")
        return json.loads(json.dumps(value, ensure_ascii=False, allow_nan=False))

    def to_json(self) -> str:
        """稳定序列化完整执行配置与切点，供缓存记录计算身份。"""
        return json.dumps(self.to_dict(), ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False)

    @property
    def sha256(self) -> str:
        """计算计划身份，PDF 容器时间等变化不参与切点身份。"""
        return hashlib.sha256(self.to_json().encode("utf-8")).hexdigest()

    @classmethod
    def from_dict(cls, value: dict) -> ImagePaginationPlan:
        """严格恢复保存的计划，不运行当前版本的切点算法。"""
        payload = dict(value)
        payload["cuts"] = tuple(payload["cuts"])
        options = payload["options"]
        omitted = tuple(key for key in ("max_page_height_px", "encoding") if key not in options)
        restore_options = (
            _PdfGridOptions.from_values
            if payload.get("algorithm_version") in ("pdf-vector-pagination-v1", "pdf-raster-pagination-v1")
            else ImagePaginationOptions
        )
        payload["options"] = restore_options(**options)
        payload["diagnostics"] = tuple(
            PaginationDiagnostic(
                **{**item, "source_y_range": tuple(item["source_y_range"]) if item.get("source_y_range") is not None else None}
            )
            for item in payload.get("diagnostics", ())
        )
        plan = cls(**payload)
        # 保留历史 JSON 的字段形状，使外部持有的计划摘要在读写往返后仍可命中。
        object.__setattr__(plan, "_omitted_options", omitted)
        return plan


@dataclass(frozen=True)
class PreparedImagePdf:
    """保存独立 PDF 字节及生成它的冻结计划，不保留图像或 PDFium 句柄。"""

    pdf_bytes: bytes
    plan: ImagePaginationPlan

    @property
    def pdf_sha256(self) -> str:
        """计算派生 PDF 文件身份，与原图和计划身份分别保存。"""
        return hashlib.sha256(self.pdf_bytes).hexdigest()


@dataclass(frozen=True)
class PreparedSingleImagePdf:
    """显式单图 PDF 适配结果；不适用时保留输入字节且不生成伪分页计划。"""

    status: Literal["prepared", "not_applicable"]
    pdf_bytes: bytes
    source_pdf_sha256: str
    plan: ImagePaginationPlan | None = None
    source_image_sha256: str | None = None
    source_image_bytes: bytes | None = None
    source_matrix: tuple[float, float, float, float, float, float] | None = None
    reason: str | None = None


def _check_monolithic_pixels(pixels, max_pixels):
    """区分显式源预算和整图解码上限，二者同时超限时优先报告源预算。"""
    if pixels > max_pixels:
        raise ImagePaginationLimitError("Decoded source exceeds max_source_pixels")
    if pixels > _MAX_MONOLITHIC_PIXELS:
        raise ImagePaginationLimitError("Non-streaming source exceeds in-memory pixel budget")


@contextmanager
def _normalized_image(
    image_bytes: bytes, max_pixels: int, *, composite_alpha: bool = True, jpeg_divisor: int = 1
) -> Iterator[tuple[Image.Image, str, int]]:
    """在解码前检查尺寸，转正并白底合成透明像素，退出时释放全部图像。"""
    from PIL import Image, ImageOps

    if not isinstance(image_bytes, bytes) or not image_bytes:
        raise ValueError("Expected non-empty image bytes")
    if image_bytes.startswith(b"BM"):
        from PIL.BmpImagePlugin import BmpImageFile

        # BMP 只有整图路径。在 Image.open 发出尺寸告警前用 Pillow 的读头器检查预算。
        # 若格式不符，仍由 Image.open 统一识别和报告。
        with suppress(SyntaxError), closing(BmpImageFile(BytesIO(image_bytes))) as bmp:
            _check_monolithic_pixels(bmp.width * bmp.height, max_pixels)
    try:
        if jpeg_divisor == 1:
            opened = Image.open(BytesIO(image_bytes))
        else:
            # 已核验原始尺寸的基线 JPEG 在首次 load 前配置 IDCT，实际尺寸仍须通过整图预算。
            from PIL.JpegImagePlugin import jpeg_factory

            opened = jpeg_factory(BytesIO(image_bytes))
    except (Image.DecompressionBombError, Image.DecompressionBombWarning) as exc:
        # 部分格式在 Image.open 返回尺寸前就被 Pillow 拒绝，仍优先报告调用方的预算。
        match = re.search(r"Image size \((\d+) pixels\)", str(exc))
        if match:
            _check_monolithic_pixels(int(match[1]), max_pixels)
        raise ImagePaginationLimitError("Pillow rejected the decoded source size") from exc
    with closing(opened) as source, ExitStack() as owned:
        if jpeg_divisor != 1:
            source.draft(None, (source.width // jpeg_divisor, source.height // jpeg_divisor))
        _check_monolithic_pixels(source.width * source.height, max_pixels)
        if getattr(source, "n_frames", 1) != 1:
            raise ValueError("Image pagination supports single-frame sources only")
        mode, orientation = source.mode, source.getexif().get(274, 1)
        if orientation in {2, 3, 4, 5, 6, 7, 8}:
            oriented = owned.enter_context(closing(ImageOps.exif_transpose(source)))
        else:
            # 无转正动作时直接读取自有源对象，避免 ImageOps 的整幅无效 copy。
            source.load()
            oriented = source
        if composite_alpha and ("A" in oriented.getbands() or "transparency" in oriented.info):
            rgba = oriented if oriented.mode == "RGBA" else owned.enter_context(closing(oriented.convert("RGBA")))
            with closing(Image.new("RGB", oriented.size, "white")) as rgb, closing(rgba.getchannel("A")) as alpha:
                rgb.paste(rgba, mask=alpha)
                if oriented.mode in {"RGB", "RGBA", "P", "PA"} and "icc_profile" in oriented.info:
                    rgb.info["icc_profile"] = oriented.info["icc_profile"]
                yield rgb, mode, orientation
        elif oriented.mode == "RGB":
            # 图片归本上下文所有且只读；已经是 RGB 时不再复制一份相同像素。
            yield oriented, mode, orientation
        else:
            with closing(oriented.convert("RGB")) as rgb:
                # CMYK/灰度 profile 不能当作三通道 RGB profile 写回。
                if oriented.mode not in {"RGB", "RGBA", "P", "PA"}:
                    rgb.info.pop("icc_profile", None)
                yield rgb, mode, orientation


def _rgb_icc_profile(profile: bytes | None) -> bytes | None:
    """只保留结构完整的三通道 RGB ICC，不将其他色彩空间的配置错绑到 RGB。"""
    if not profile:
        return None
    if (
        not isinstance(profile, bytes)
        or not 128 <= len(profile) <= 4 * 1024 * 1024
        or int.from_bytes(profile[:4], "big") != len(profile)
        or profile[16:20] != b"RGB "
        or profile[36:40] != b"acsp"
    ):
        raise ValueError("Unsupported or malformed RGB ICC profile")
    return profile


def _pixel_sha256(image: Image.Image | bytes | memoryview | np.ndarray) -> str:
    """直接访问连续 RGB 缓冲区；离线工具也可传入尚未转换的 Pillow 图像。"""
    from PIL import Image

    return hashlib.sha256(image.tobytes() if isinstance(image, Image.Image) else image).hexdigest()


def _baseline_jpeg(data: bytes) -> bool:
    """沿标记段跳过 APP/ICC 等变长元数据，只接受首个图像帧为基线顺序 DCT。"""
    offset = 2
    while offset + 4 <= len(data) and data[offset] == 0xFF:
        marker = data[offset + 1]
        if marker == 0xFF:
            offset += 1
            continue
        if marker == 0xC0:
            return True
        if marker not in {0xC4, 0xDB, 0xDD, 0xFE} and not 0xE0 <= marker <= 0xEF:
            return False
        length = int.from_bytes(data[offset + 2 : offset + 4], "big")
        if length < 2:
            return False
        offset += 2 + length
    return False


def _jpeg_draft(
    data: bytes, max_pixels: int, *, frozen_size: tuple[int, int] | None = None
) -> tuple[int, tuple[int, int] | None]:
    """为超大基线 JPEG 选择预算内最高解码分辨率，保留原尺寸用于判断长图。"""
    if not data.startswith(b"\xff\xd8\xff") or not _baseline_jpeg(data):
        return 1, None
    from PIL.JpegImagePlugin import jpeg_factory

    # 与 BMP 一样仅读头部，不改 Pillow 的全局像素上限。多帧、渐进式和其他格式仍按原路径处理。
    with suppress(SyntaxError), closing(jpeg_factory(BytesIO(data))) as source:
        w, h = source.size
        if w * h > max_pixels:
            raise ImagePaginationLimitError("Decoded source exceeds max_source_pixels")
        if source.format != "JPEG" or (frozen_size is None and w * h <= _MAX_MONOLITHIC_PIXELS):
            return 1, None
        for divisor in (2, 4, 8):
            if min(w, h) < divisor:
                break
            size = math.ceil(w / divisor), math.ceil(h / divisor)
            if frozen_size is not None:
                # 阈值变化后重放仍使用原来的比例；解码前会另行检查当前内存预算。
                if size == frozen_size:
                    return divisor, source.size
            elif math.prod(size) <= _MAX_MONOLITHIC_PIXELS:
                return divisor, source.size
        if frozen_size is not None:
            raise ValueError("JPEG draft does not match the frozen geometry")
    return 1, None


def _can_pass_jpeg(image: Image.Image, orientation: int, data: bytes) -> bool:
    """仅当原始 RGB JPEG 无透明、无需转正且颜色配置完整时复用原码流。"""
    return (
        image.format == "JPEG"
        and image.mode == "RGB"
        and orientation == 1
        and "transparency" not in image.info
        and ("icc_profile" not in image.info or bool(image.info["icc_profile"]))
        and _baseline_jpeg(data)
    )


def _add_rgb_page(
    writer,
    fragment,
    pixel_size,
    point_size,
    encoding,
    *,
    color_space=None,
    jpeg_source=None,
    flate_source=None,
    intent="/Perceptual",
    image_stream=None,
):
    """按指定物理尺寸写入一页 RGB 切片，图片重放与 PDF 分片共用编码参数。"""
    from pypdf.generic import (
        ArrayObject,
        DecodedStreamObject,
        DictionaryObject,
        FloatObject,
        NameObject,
        NumberObject,
        StreamObject,
    )

    pixel_width, pixel_height = pixel_size
    width, height = point_size
    page = writer.add_blank_page(width=width, height=height)
    encoded = StreamObject() if image_stream is None else image_stream
    if encoding == "flate_rgb":
        payload = flate_source if flate_source is not None else zlib.compress(fragment, level=1)
        pdf_filter = "/FlateDecode"
    else:
        if encoding == "slice_jpeg":
            from PIL import Image

            with (
                Image.frombuffer("RGB", (pixel_width, pixel_height), fragment, "raw", "RGB", 0, 1) as image,
                BytesIO() as buffer,
            ):
                image.save(buffer, format="JPEG", quality=95, subsampling=0)
                payload = buffer.getvalue()
        else:
            payload = jpeg_source
        pdf_filter = "/DCTDecode"
    encoded.set_data(payload)
    encoded.update(
        {
            NameObject("/Type"): NameObject("/XObject"),
            NameObject("/Subtype"): NameObject("/Image"),
            NameObject("/Filter"): NameObject(pdf_filter),
            NameObject("/Width"): NumberObject(pixel_width),
            NameObject("/Height"): NumberObject(pixel_height),
            NameObject("/ColorSpace"): color_space if color_space is not None else NameObject("/DeviceRGB"),
            NameObject("/BitsPerComponent"): NumberObject(8),
        }
    )
    if color_space is not None:
        encoded[NameObject("/Intent")] = NameObject(intent)
    page[NameObject("/Resources")] = DictionaryObject(
        {NameObject("/XObject"): DictionaryObject({NameObject("/Image0"): writer._add_object(encoded)})}
    )
    content = DecodedStreamObject()
    content.set_data(f"q\n{width:.10f} 0 0 {height:.10f} 0 0 cm\n/Image0 Do\nQ\n".encode("ascii"))
    page[NameObject("/Contents")] = writer._add_object(content)
    page[NameObject("/MediaBox")] = ArrayObject([FloatObject(0), FloatObject(0), FloatObject(width), FloatObject(height)])


def _pdf_color_space(writer, profile):
    """为所有切片注册共享 RGB 色彩配置。"""
    from pypdf.generic import ArrayObject, DecodedStreamObject, NameObject, NumberObject

    if profile is None:
        return None
    icc = DecodedStreamObject()
    icc.set_data(profile)
    icc[NameObject("/N")] = NumberObject(3)
    icc[NameObject("/Alternate")] = NameObject("/DeviceRGB")
    return ArrayObject([NameObject("/ICCBased"), writer._add_object(icc.flate_encode())])


def _plan_intent(plan):
    """从冻结计划恢复 PDF 图像的渲染意图。"""
    intent = next((d.message for d in plan.diagnostics if d.code == "pdf_image_rendering_intent"), "/Perceptual")
    if intent not in {"/Perceptual", "/RelativeColorimetric", "/AbsoluteColorimetric", "/Saturation"}:
        raise ValueError("Invalid PDF image rendering intent")
    return intent


def _encode_pdf(
    rgb: bytes | memoryview | np.ndarray,
    plan: ImagePaginationPlan,
    *,
    profile: bytes | None = None,
    jpeg_source: bytes | None = None,
    verify_pixel_hash: bool = False,
) -> bytes:
    """按半开矩形封装源像素；仅在外部计划重放时再次校验像素身份。"""
    from pypdf import PdfWriter
    from pypdf.generic import NameObject, NumberObject

    view = memoryview(rgb)
    row_bytes = plan.width_px * 3
    if (
        view.format != "B"
        or not view.c_contiguous
        or view.shape not in {(plan.height_px, plan.width_px, 3), (plan.height_px * row_bytes,)}
    ):
        raise ValueError("Image does not match the plan's normalized geometry")
    pixels = view.cast("B")
    if plan.pixel_encoding == "legacy_jpeg":
        raise ValueError("Replay requires a non-legacy image plan")
    if plan.pixel_encoding == "passthrough_jpeg" and jpeg_source is None:
        raise ValueError("Frozen plan requires a compatible baseline JPEG source")
    if verify_pixel_hash and _pixel_sha256(rgb) != plan.normalized_sha256:
        raise ValueError("Image pixels do not match the frozen plan")
    with PdfWriter() as writer:
        writer.add_metadata({"/Producer": "DocVortex image pagination"})
        if plan.normalized_icc_sha256 is not None and (
            profile is None or hashlib.sha256(profile).hexdigest() != plan.normalized_icc_sha256
        ):
            raise ValueError("Image color profile does not match the frozen plan")
        color_space = _pdf_color_space(writer, profile if plan.normalized_icc_sha256 is not None else None)
        intent = _plan_intent(plan)
        if plan.axis == "x":
            import numpy as np

            rows = np.frombuffer(pixels, dtype=np.uint8).reshape(plan.height_px, row_bytes)
        for x0, y0, x1, y1 in plan.source_rects:
            width = (x1 - x0) * 72.0 / plan.options.dpi
            height = (y1 - y0) * 72.0 / plan.options.dpi
            if plan.axis == "x":
                # 仅物化当前折面，避免转置整幅图及改变阅读方向。
                fragment = rows[:, x0 * 3 : x1 * 3].tobytes()
            else:
                fragment = pixels[y0 * row_bytes : y1 * row_bytes]
            _add_rgb_page(
                writer,
                fragment,
                (x1 - x0, y1 - y0),
                (width, height),
                plan.pixel_encoding,
                color_space=color_space,
                jpeg_source=jpeg_source,
                intent=intent,
            )
            del fragment
            if plan.axis == "x":
                # 页级标识可随 PDF 选页一起保留，避免预览 PDF 被再次纵向分页。
                writer.pages[-1][NameObject(_FOLD_PAGE_KEY)] = NumberObject(1)
        with BytesIO() as output:
            writer.write(output)
            return output.getvalue()


def prepare_image_pdf(image_bytes: bytes, *, pagination: ImagePaginationOptions | None = None) -> PreparedImagePdf:
    """显式配置时按选定编码安全分页；默认沿用既有图片工厂的单页编码。"""
    return _prepare_image_pdf(image_bytes, pagination=pagination, allow_folds=True)


def _partition_diagnostics(cuts, tall, short, summary, table_boundaries, soft_boundaries):
    """将整图或流式合并后的统计量与原图坐标转换为统一的分页诊断。"""
    diagnostics = []
    status = "no_safe_partition" if len(cuts) == 2 else "partitioned_with_tall_regions" if tall else "partitioned"
    diagnostics.append(
        PaginationDiagnostic(
            "analysis_summary",
            json.dumps(
                dict(
                    zip(
                        (
                            "analysis_width",
                            "analysis_height",
                            "components",
                            "safe_candidates",
                            "rejected_candidates",
                            "search_edges",
                        ),
                        summary,
                        strict=True,
                    )
                ),
                sort_keys=True,
            ),
        )
    )
    for start, end in tall:
        diagnostics.append(PaginationDiagnostic("tall_region", "保留无法在普通页高内安全分开的区域", (start, end)))
    for start, end in short:
        diagnostics.append(PaginationDiagnostic("short_region", "安全边界限制形成较短页面，需检查内容关系", (start, end)))
    for start, end in table_boundaries:
        diagnostics.append(
            PaginationDiagnostic(
                "table_row_boundary",
                "在原图核验的完整表格横边界顶端分页；边界像素完整归下一页",
                (start, end),
            )
        )
    for start, end in soft_boundaries:
        diagnostics.append(
            PaginationDiagnostic("soft_split_in_tall_block", "超高区域内部按低纹理横向留白带执行二级安全切分", (start, end))
        )
    if len(cuts) == 2:
        diagnostics.append(PaginationDiagnostic("no_safe_partition", "未找到能够完整覆盖源图的多页安全方案"))
    return status, diagnostics


def _plan_rgb_array(
    rgb: bytes | np.ndarray,
    width: int,
    height: int,
    *,
    options: ImagePaginationOptions,
    source_sha256: str,
    algorithm_version: str,
    protected_ranges: tuple[tuple[int, int], ...] = (),
    stage_guards=None,
    source_mode: str = "RGB",
    orientation: int = 1,
    profile: bytes | None = None,
    passthrough_jpeg: bool = False,
    legacy: bool = False,
    original_size: tuple[int, int] | None = None,
    allow_folds: bool = False,
) -> ImagePaginationPlan:
    """直接在连续 RGB 缓冲区规划切点，原生矢量分页无需编码分析图或创建图片 PDF。"""
    cuts = (0, height)
    axis = "y"
    status: PaginationStatus = "not_needed"
    diagnostics: list[PaginationDiagnostic] = []
    # 降采样会对奇数边向上取整，长图门槛按转正后的原始比例判断，切点仍使用解码像素。
    if original_size is not None and orientation in {5, 6, 7, 8}:
        original_size = original_size[::-1]
    if options._should_paginate(*(original_size or (width, height))):
        from .._compute_backend import get_native

        try:
            native_cuts, tall, short, summary, table_boundaries, soft_boundaries = get_native().image_partition_plan(
                memoryview(rgb),
                width,
                height,
                options.target_aspect_ratio,
                options.max_analysis_pixels,
                options.max_candidates,
                options.max_search_edges,
                options.max_pages,
                protected_ranges=protected_ranges,
                max_page_height=options.max_page_height_px,
                stage_guards=stage_guards,
            )
        except MemoryError as exc:
            raise ImagePaginationLimitError(str(exc)) from exc
        cuts = tuple(native_cuts)
        status, diagnostics = _partition_diagnostics(cuts, tall, short, summary, table_boundaries, soft_boundaries)
    elif options.mode == "auto" and width > height:
        source_width, source_height = original_size or (width, height)
        if allow_folds and source_width >= 1.8 * source_height and height >= 300:
            from ._wide_folds import find_wide_folds

            if folds := find_wide_folds(rgb, width, height, options):
                axis, cuts, status = "x", folds, "partitioned"
                diagnostics.append(PaginationDiagnostic("wide_folds", "按重复竖向分隔从左至右拆分独立折面"))
        if axis == "y" and options.max_page_height_px is not None and width > options.max_page_height_px:
            diagnostics.append(PaginationDiagnostic("wide_aspect_not_paginated", "超宽横图不在纵向分页范围内，保持单页"))
    if protected_ranges:
        diagnostics.append(PaginationDiagnostic("native_protection", f"保护 {len(protected_ranges)} 个原生纵向区间"))
    if legacy:
        encoding = "legacy_jpeg"
    elif options.encoding == "jpeg":
        encoding = "slice_jpeg"
    elif status == "not_needed" and passthrough_jpeg:
        encoding = "passthrough_jpeg"
    else:
        encoding = "flate_rgb"
    return ImagePaginationPlan(
        source_sha256=source_sha256,
        normalized_sha256=_pixel_sha256(rgb),
        width_px=width,
        height_px=height,
        cuts=cuts,
        options=options,
        status=status,
        diagnostics=tuple(diagnostics),
        source_mode=source_mode,
        source_orientation=orientation,
        axis=axis,
        schema_version=2 if axis == "x" else 1,
        algorithm_version="image-folds-v1" if axis == "x" else algorithm_version,
        pixel_encoding=encoding,
        normalized_icc_sha256=hashlib.sha256(profile).hexdigest() if profile is not None else None,
    )


def _png_ihdr_pixels(image_bytes: bytes) -> int:
    """只读首个完整 IHDR 的尺寸，非 PNG 或不完整的头部交给 Pillow 识别。"""
    if len(image_bytes) < 33 or not image_bytes.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR"):
        return 0
    width, height = struct.unpack_from(">II", image_bytes, 16)
    return width * height


def _prepare_image_pdf(
    image_bytes: bytes,
    *,
    pagination: ImagePaginationOptions | None,
    protected_ranges: tuple[tuple[int, int], ...] = (),
    stage_guards=None,
    intent: str = "/Perceptual",
    allow_folds: bool = False,
) -> PreparedImagePdf:
    """共享图片规范化及封装，原生 PDF 可附加原像素坐标中的禁止切分区间。"""
    options = pagination if pagination is not None else ImagePaginationOptions(mode="none")
    if not isinstance(options, ImagePaginationOptions):
        raise TypeError("pagination must be ImagePaginationOptions or None")
    jpeg_divisor = 1
    original_size = None
    if pagination is not None and isinstance(image_bytes, bytes):
        if options.mode == "auto" and options.encoding == "auto" and not protected_ranges and stage_guards is None:
            jpeg_divisor, original_size = _jpeg_draft(image_bytes, options.max_source_pixels)
        pixels = _png_ihdr_pixels(image_bytes)
        if pixels > options.max_source_pixels:
            raise ImagePaginationLimitError("Decoded source exceeds max_source_pixels")
        if pixels > _STREAMING_THRESHOLD_PIXELS:
            if not protected_ranges and stage_guards is None:
                from ._streaming_png import prepare_streaming_png, probe_png

                png = probe_png(image_bytes, options.max_source_pixels)
                if png.eligible(options):
                    return prepare_streaming_png(image_bytes, png, options, intent)
            _check_monolithic_pixels(pixels, options.max_source_pixels)

    from PIL import Image, UnidentifiedImageError

    max_pixels = options.max_source_pixels if pagination is not None else min(options.max_source_pixels, _MAX_MONOLITHIC_PIXELS)
    try:
        with _normalized_image(image_bytes, max_pixels, composite_alpha=pagination is not None, jpeg_divisor=jpeg_divisor) as (
            image,
            source_mode,
            orientation,
        ):
            profile = _rgb_icc_profile(image.info.get("icc_profile")) if pagination is not None else None
            jpeg_source = (
                image_bytes
                if jpeg_divisor == 1 and options.encoding == "auto" and _can_pass_jpeg(image, orientation, image_bytes)
                else None
            )
            width, height = image.size
            raw_bytes = image.tobytes()
        plan = _plan_rgb_array(
            raw_bytes,
            width,
            height,
            options=options,
            source_sha256=hashlib.sha256(image_bytes).hexdigest(),
            protected_ranges=protected_ranges,
            stage_guards=stage_guards,
            source_mode=source_mode,
            orientation=orientation,
            profile=profile,
            passthrough_jpeg=jpeg_source is not None,
            legacy=pagination is None,
            original_size=original_size,
            allow_folds=allow_folds,
            algorithm_version=("pdf-pagination-v2" if protected_ranges else _IMAGE_PAGINATION_VERSION)
            if pagination is not None
            else "legacy-single-page-v1",
        )
        if jpeg_divisor != 1:
            note = PaginationDiagnostic("jpeg_draft", f"超大 JPEG 按 1/{jpeg_divisor} 解码，分页坐标使用解码后的像素")
            plan = replace(plan, diagnostics=(*plan.diagnostics, note))
        if profile and intent != "/Perceptual":
            plan = replace(plan, diagnostics=(*plan.diagnostics, PaginationDiagnostic("pdf_image_rendering_intent", intent)))
        if pagination is None:
            from .pdf import PDFDocument

            with PDFDocument.from_image(image_bytes) as document:
                return PreparedImagePdf(document.bytes, plan)
        return PreparedImagePdf(_encode_pdf(raw_bytes, plan, profile=profile, jpeg_source=jpeg_source), plan)
    except Image.DecompressionBombError as exc:
        raise ImagePaginationLimitError("Pillow rejected the decoded source size") from exc
    except UnidentifiedImageError as exc:
        raise ValueError("Cannot identify image input") from exc


def read_single_image_rgb(pdf_bytes: bytes, *, min_width: int, max_pixels: int) -> Image.Image | None:
    """提取可直接按页面坐标裁图的整页单图，返回值由调用方关闭；非等价页面和超预算图片返回空。"""
    from ._single_image_pdf import read_single_image_rgb as read_rgb

    return read_rgb(pdf_bytes, min_width=min_width, max_pixels=max_pixels)


def prepare_single_image_pdf(pdf_bytes: bytes, *, pagination: ImagePaginationOptions) -> PreparedSingleImagePdf:
    """严格适配单页完整图像 PDF；混合内容等不适用输入原样返回，不隐式栅格化。"""
    from ._single_image_pdf import prepare

    if not isinstance(pagination, ImagePaginationOptions):
        raise TypeError("pagination must be ImagePaginationOptions")
    return prepare(pdf_bytes, pagination)


def replay_image_pdf(image_bytes: bytes, *, plan: ImagePaginationPlan) -> PreparedImagePdf:
    """按冻结的编码方式及切点重建 PDF，校验源身份和规范像素。"""
    if not isinstance(plan, ImagePaginationPlan):
        raise TypeError("plan must be ImagePaginationPlan")
    if plan.pixel_encoding == "legacy_jpeg":
        raise ValueError("Legacy JPEG replay requires the cached original PDF")
    if not isinstance(image_bytes, bytes) or hashlib.sha256(image_bytes).hexdigest() != plan.source_sha256:
        raise ValueError("Source bytes do not match the frozen plan")
    pixels = plan.width_px * plan.height_px
    if plan.axis == "y" and pixels > _STREAMING_THRESHOLD_PIXELS and image_bytes.startswith(b"\x89PNG\r\n\x1a\n"):
        from ._streaming_png import probe_png, replay_streaming_png

        try:
            png = probe_png(image_bytes, plan.options.max_source_pixels)
        except ValueError:
            if pixels > _MAX_MONOLITHIC_PIXELS:
                raise
            png = None
        # 旧计划可能只因绝对高度进入规划，未找到切点时也要沿用流式解码。
        if (
            png is not None
            and png.can_stream(plan.options)
            and (plan.status != "not_needed" or plan.pixel_encoding == "flate_rgb")
        ):
            return replay_streaming_png(image_bytes, png, plan)
    jpeg_divisor = 1
    if any(item.code == "jpeg_draft" for item in plan.diagnostics):
        size = (plan.width_px, plan.height_px)
        if plan.source_orientation in {5, 6, 7, 8}:
            size = size[::-1]
        jpeg_divisor, _ = _jpeg_draft(image_bytes, plan.options.max_source_pixels, frozen_size=size)
    with _normalized_image(image_bytes, plan.options.max_source_pixels, jpeg_divisor=jpeg_divisor) as (image, _, orientation):
        profile = _rgb_icc_profile(image.info.get("icc_profile")) if plan.normalized_icc_sha256 is not None else None
        jpeg_source = (
            image_bytes
            if jpeg_divisor == 1
            and plan.pixel_encoding == "passthrough_jpeg"
            and _can_pass_jpeg(image, orientation, image_bytes)
            else None
        )
        if image.size != (plan.width_px, plan.height_px):
            raise ValueError("Image does not match the plan's normalized geometry")
        raw_bytes = image.tobytes()
    return PreparedImagePdf(
        _encode_pdf(raw_bytes, plan, profile=profile, jpeg_source=jpeg_source, verify_pixel_hash=True), plan
    )


__all__ = [
    "ImagePaginationLimitError",
    "ImagePaginationOptions",
    "PaginationDiagnostic",
    "ImagePaginationPlan",
    "PreparedImagePdf",
    "PreparedSingleImagePdf",
    "prepare_image_pdf",
    "prepare_single_image_pdf",
    "read_single_image_rgb",
    "replay_image_pdf",
]
