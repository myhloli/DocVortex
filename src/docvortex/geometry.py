"""与 SDK 共享几何坐标和数组取整规则。"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, Literal

from ._bridge import invoke
from .schema import BBox, IntBBox

if TYPE_CHECKING:
    import numpy as np


def bbox_to_quad(bbox: list[float] | tuple[float, ...]) -> np.ndarray:
    """将轴对齐矩形转换为按边界顺序排列的四点坐标。"""
    import numpy as np

    return np.asarray(invoke("bbox_to_quad", bbox), dtype=np.float32)


def bbox_center(bbox: BBox) -> tuple[float, float]:
    """计算 bbox 中心点，用于判断图片或公式应归属哪个表格。"""
    return tuple(invoke("bbox_center", bbox))


def normalize_quarter_turn_angle(angle: Any) -> int:
    """规范视觉块角度为 0/90/180/270，无法识别的角度按 0 处理。"""
    try:
        return invoke("normalize_quarter_turn_angle", float(angle or 0))
    except (ValueError, TypeError):
        return 0


def rotate_bbox(
    bbox: BBox,
    image_width: float,
    image_height: float,
    angle: int,
) -> BBox:
    """把原表格裁图中的 bbox 同步转换到旋转后裁图坐标系。"""
    return tuple(invoke("rotate_bbox", bbox, image_width, image_height, angle))


def convert_bbox(
    bbox: BBox | None,
    *,
    source_space: Literal["unit", "pixel", "point"],
    target_space: Literal["unit", "pixel", "point"],
    page_size: tuple[float, float],
    render_scale: float = 1.0,
    clip: bool = False,
) -> BBox | None:
    """显式转换坐标空间；page_size 使用 PDF point，render_scale 表示每 point 像素数。"""
    if bbox is not None and len(bbox) != 4:
        return None
    out = invoke("convert_bbox", bbox, source_space, target_space, page_size, render_scale, clip)
    return None if out is None else tuple(out)


def normalize_bbox(raw_bbox: Any) -> BBox | None:
    """校验模型 block 的四点框，返回可用于面积包含判断的浮点坐标。"""
    try:
        if raw_bbox is None or len(raw_bbox) != 4:
            return None
        result = invoke("normalize_bbox", tuple(map(float, raw_bbox)))
        return tuple(result) if result is not None else None
    except (TypeError, ValueError):
        return None


def normalize_to_int_bbox(
    box: list[list[float]] | list[float] | BBox | None,
    image_size: tuple[int, int] | None = None,
) -> IntBBox | None:
    """按公开参数调用 Rust SDK 的同名操作。"""
    import numpy as np

    if box is None:
        return None
    array = np.asarray(box, dtype=np.float64)
    result = invoke("int_bbox", array.tobytes(), array.ndim == 2 and array.shape[-1] == 2, image_size)
    return tuple(result) if result is not None else None


def bbox_relative_pos(bbox1: BBox, bbox2: BBox) -> tuple[bool, bool, bool, bool]:
    """返回 bbox1 相对 bbox2 的左、右、下、上位置关系。"""
    return invoke("bbox_relative_pos", bbox1, bbox2)


def bbox_distance(bbox1: BBox, bbox2: BBox) -> float:
    """计算两个不相交矩形之间的最短欧氏距离。"""
    return invoke("bbox_distance", bbox1, bbox2)


def bbox_center_distance(bbox1: BBox, bbox2: BBox) -> float:
    """计算两个矩形中心点之间的欧氏距离。"""
    return invoke("bbox_center_distance", bbox1, bbox2)


def calculate_overlap_area_2_minbox_area_ratio(bbox1: BBox, bbox2: BBox) -> float:
    """计算交集面积占两个矩形较小面积的比例。"""
    return invoke("calculate_overlap_area_2_minbox_area_ratio", bbox1, bbox2)


def calculate_overlap_area_in_bbox1_area_ratio(bbox1: BBox, bbox2: BBox) -> float:
    """计算两个矩形交集面积占 bbox1 面积的比例。"""
    return invoke("calculate_overlap_area_in_bbox1_area_ratio", bbox1, bbox2)


__all__ = [
    "normalize_bbox",
    "normalize_to_int_bbox",
    "bbox_relative_pos",
    "bbox_distance",
    "bbox_center_distance",
    "calculate_overlap_area_2_minbox_area_ratio",
    "calculate_overlap_area_in_bbox1_area_ratio",
    "bbox_to_quad",
    "bbox_center",
    "normalize_quarter_turn_angle",
    "rotate_bbox",
    "convert_bbox",
]
