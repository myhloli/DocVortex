"""无 PDF 句柄依赖的图像裁剪、旋转及编码。"""

from __future__ import annotations

import base64
from contextlib import closing
from io import BytesIO

import numpy as np
from PIL import Image

from ..schema import BBox
from ._geometry import normalize_to_int_bbox


def rotate_image_to_upright(image: np.ndarray, angle: int) -> np.ndarray:
    """按 layout 视觉块角度把裁图旋转至正向，角度语义与方向分类模型保持一致。"""
    turns = {90: 1, 180: 2, 270: 3}.get(angle)
    if turns is None:
        return image
    if not isinstance(image, np.ndarray) or image.ndim < 2 or image.size == 0:
        raise ValueError("Expected a non-empty image array")
    # 实际旋转返回独立连续数组，避免 NumPy 视图的负步长与原图共享写入。
    return np.rot90(image, turns).copy(order="C")


def _crop_rgb_pixels(image: np.ndarray) -> np.ndarray:
    """统一裁图编码前的通道选择、位深转换及有效性校验。"""
    if not isinstance(image, np.ndarray) or image.ndim != 3 or image.shape[2] not in (3, 4) or image.size == 0:
        raise ValueError("Expected a non-empty three- or four-channel image")
    if image.dtype not in (np.uint8, np.uint16, np.float32):
        raise ValueError("Unsupported image depth; expected uint8, uint16 or float32")
    rgb = image[..., :3]
    if rgb.dtype != np.uint8:
        # 高位深输入保持原编码器的饱和舍入规则，透明通道沿用既有忽略行为。
        with np.errstate(invalid="ignore"):
            rgb = np.clip(np.rint(rgb), 0, 255).astype(np.uint8)
    return rgb


def _encode_rgb_as_jpeg_bytes(image: np.ndarray) -> bytes:
    """显式 JPEG 接口仍使用原质量和采样设置。"""
    with closing(Image.fromarray(_crop_rgb_pixels(image))) as pil_image, BytesIO() as output:
        pil_image.save(output, format="JPEG", quality=95, subsampling=2, optimize=False, progressive=False)
        return output.getvalue()


def _encode_rgb_as_webp_data_uri(image: np.ndarray) -> str:
    """统一编码普通页图和原生位图裁片，使用最快的无损 WebP 模式。"""
    with closing(Image.fromarray(_crop_rgb_pixels(image))) as pil_image, BytesIO() as output:
        pil_image.save(output, format="WEBP", lossless=True, method=0)
        return f"data:image/webp;base64,{base64.b64encode(output.getvalue()).decode('ascii')}"


def _crop_upright_rgb(np_image: np.ndarray, page_bbox: BBox, angle: int) -> np.ndarray | None:
    """从页面原图按像素框裁剪并回正，空框不进入编码器。"""
    image_h, image_w = np_image.shape[:2]
    image_bbox = normalize_to_int_bbox(page_bbox, image_size=(image_h, image_w))
    if image_bbox is None:
        return None
    x0, y0, x1, y1 = image_bbox
    crop_rgb = np_image[y0:y1, x0:x1].copy()
    if crop_rgb.size == 0:
        return None

    return rotate_image_to_upright(crop_rgb, angle)


def encode_crop_as_webp_data_uri(np_image: np.ndarray, page_bbox: BBox, angle: int) -> str:
    """默认裁片采用无损 WebP，实际编码异常交由调用方报告。"""
    crop_rgb = _crop_upright_rgb(np_image, page_bbox, angle)
    return _encode_rgb_as_webp_data_uri(crop_rgb) if crop_rgb is not None else ""


def encode_crop_as_jpeg_data_uri(np_image: np.ndarray, page_bbox: BBox, angle: int) -> str:
    """保留显式 JPEG 裁片接口及其编码失败时的空串约定。"""
    crop_rgb = _crop_upright_rgb(np_image, page_bbox, angle)
    if crop_rgb is None:
        return ""
    try:
        encoded = _encode_rgb_as_jpeg_bytes(crop_rgb)
    except OSError:
        return ""
    return f"data:image/jpeg;base64,{base64.b64encode(encoded).decode('ascii')}"
