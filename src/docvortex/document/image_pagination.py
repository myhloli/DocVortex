"""长图与宽幅折页的不可变分页契约、原像素 PDF 封装和重放。"""

from __future__ import annotations

import hashlib
import json
import math
from dataclasses import asdict, dataclass, field
from typing import Literal

from PIL import Image

from .._bridge import invoke

_IMAGE_PAGINATION_VERSION = "image-pagination-v9"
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


def _options(pagination):
    """仅传输已校验过的分页选项。"""
    if not isinstance(pagination, ImagePaginationOptions):
        raise TypeError("pagination must be ImagePaginationOptions")
    return asdict(pagination)


def _prepared(image_bytes, op, options):
    """恢复绑定返回的二进制结果与可重放计划。"""
    data, plan, _ = invoke("paginate", op, image_bytes, options)
    return PreparedImagePdf(data, ImagePaginationPlan.from_dict(json.loads(plan)))


def prepare_image_pdf(image_bytes: bytes, *, pagination: ImagePaginationOptions | None = None) -> PreparedImagePdf:
    """显式配置时按选定编码安全分页；默认沿用既有图片工厂的单页编码。"""
    return _prepared(image_bytes, "prepare", json.dumps(_options(pagination) if pagination is not None else None))


def read_single_image_rgb(pdf_bytes: bytes, *, min_width: int, max_pixels: int) -> Image.Image | None:
    """提取可直接按页面坐标裁图的整页单图，返回值由调用方关闭；非等价页面和超预算图片返回空。"""
    result = invoke("single_rgb", pdf_bytes, min_width, max_pixels)
    if result is None:
        return None
    w, h, rgb = result
    return Image.frombytes("RGB", (w, h), rgb)


def prepare_single_image_pdf(pdf_bytes: bytes, *, pagination: ImagePaginationOptions) -> PreparedSingleImagePdf:
    """严格适配单页完整图像 PDF；混合内容等不适用输入原样返回，不隐式栅格化。"""
    data, metadata, image = invoke("paginate", "single", pdf_bytes, json.dumps(_options(pagination)))
    values = json.loads(metadata)
    if values["plan"] is not None:
        values["plan"] = ImagePaginationPlan.from_dict(values["plan"])
    if values["source_matrix"] is not None:
        values["source_matrix"] = tuple(values["source_matrix"])
    return PreparedSingleImagePdf(pdf_bytes=data, source_image_bytes=image, **values)


def replay_image_pdf(image_bytes: bytes, *, plan: ImagePaginationPlan) -> PreparedImagePdf:
    """按冻结的编码方式及切点重建 PDF，校验源身份和规范像素。"""
    if not isinstance(plan, ImagePaginationPlan):
        raise TypeError("plan must be ImagePaginationPlan")
    return _prepared(image_bytes, "replay", plan.to_json())
