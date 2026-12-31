"""Flash 各格式复用的轻量图片编码能力。"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, TypeAlias

from .._bridge import invoke

ImageFormat: TypeAlias = Literal["jpeg", "png", "webp"]
_IMAGE_FORMATS: dict[ImageFormat, tuple[str, str, str]] = {
    "jpeg": ("JPEG", "image/jpeg", "jpg"),
    "png": ("PNG", "image/png", "png"),
    "webp": ("WEBP", "image/webp", "webp"),
}


@dataclass(frozen=True, slots=True)
class ImageArtifact:
    """持有独立编码字节和尺寸，不依赖已关闭的图像或源文档。"""

    data: bytes
    image_format: ImageFormat
    width: int
    height: int

    def __post_init__(self) -> None:
        """拒绝未支持的格式，保证派生 MIME 与扩展名一致。"""
        if self.image_format not in _IMAGE_FORMATS:
            raise ValueError(f"Unsupported image format: {self.image_format}")

    @property
    def mime_type(self) -> str:
        """返回编码格式对应的标准 MIME 类型。"""
        return _IMAGE_FORMATS[self.image_format][1]

    @property
    def extension(self) -> str:
        """返回不带点的扩展名，JPEG 统一使用 jpg。"""
        return _IMAGE_FORMATS[self.image_format][2]


def transcode_image(data: bytes, *, image_format: ImageFormat = "jpeg") -> ImageArtifact:
    """将原始图像交给 Rust 编码，保留尺寸及实际格式。"""
    payload, width, height = invoke("transcode", data, image_format)
    return ImageArtifact(payload, image_format, width, height)


def _pixels(image, fmt, bbox):
    """把原始像素和通道信息交给原生编码器。"""
    if image.mode not in {"L", "RGB", "RGBA"}:
        with image.convert("RGBA") as converted:
            return _pixels(converted, fmt, bbox)
    return invoke("pil_image", image.tobytes(), (image.height, image.width, len(image.getbands())), fmt, bbox)


def encode_image(image, *, image_format: ImageFormat = "jpeg") -> ImageArtifact:
    """按公开编码格式返回带尺寸和 MIME 信息的产物。"""
    data, w, h = _pixels(image, image_format, None)
    return ImageArtifact(data, image_format, w, h)


def image_to_b64str(image, image_format: str = "JPEG") -> str:
    """把原生编码结果包装为与图片类型匹配的 data URI。"""
    from base64 import b64encode

    artifact = encode_image(image, image_format=image_format.lower())
    return f"data:{artifact.mime_type};base64,{b64encode(artifact.data).decode('ascii')}"
