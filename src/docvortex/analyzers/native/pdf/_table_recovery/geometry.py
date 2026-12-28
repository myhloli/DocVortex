"""Native PDF 表格结构恢复使用的局部坐标与聚类原语。"""

from __future__ import annotations

from collections.abc import Iterable

from ....._compute_backend import get_native
from .....schema import BBox
from ..table_geometry import normalize_angle, normalize_bbox, rotate_local_bbox as rotate_local_bbox


def sorted_group_median(group, key):
    """对已按 key 升序排列的非空组，只读取中间一项或两项。"""
    middle = len(group) // 2
    right = key(group[middle])
    return right if len(group) % 2 else (key(group[middle - 1]) + right) / 2


def bbox_area(bbox: BBox) -> float:
    """返回 bbox 的非负面积。"""

    return get_native().box_area(bbox)


def bbox_union(bboxes: Iterable[BBox]) -> BBox:
    """返回一组有效 bbox 的最小外接框。"""

    return get_native().box_bounds(bboxes, False)


def bbox_intersection(first: BBox, second: BBox) -> BBox | None:
    """返回两个 bbox 的有效交集，无交集时返回空。"""

    return get_native().box_bounds((first, second), True)


def bbox_overlap_ratio(inner: BBox, outer: BBox) -> float:
    """返回 inner 面积被 outer 覆盖的比例。"""

    return min(1.0, get_native().box_overlap(inner, outer, False))


def bbox_center(bbox: BBox) -> tuple[float, float]:
    """返回 bbox 的中心坐标。"""

    return get_native().box_center(bbox)


def page_bbox_to_table_local(
    bbox: BBox,
    table_bbox: BBox,
    angle: int,
) -> BBox | None:
    """裁剪页面 bbox 并转换到正向表格局部坐标。"""

    return get_native().table_local_box(bbox, table_bbox, angle)


def table_local_size(table_bbox: BBox, angle: int) -> tuple[float, float]:
    """返回旋转到正向后的表格局部宽高。"""

    width = table_bbox[2] - table_bbox[0]
    height = table_bbox[3] - table_bbox[1]
    return (height, width) if angle in {90, 270} else (width, height)


def clamp(value: float, minimum: float, maximum: float) -> float:
    """把浮点值限制在闭区间内。"""

    return max(minimum, min(maximum, value))


def cluster_positions(values: Iterable[float], tolerance: float) -> list[float]:
    """按相邻距离聚类一维坐标，并返回各簇均值。"""

    return get_native().table_cluster_positions([float(value) for value in values], tolerance)


def covered_interval_ratio(
    intervals: Iterable[tuple[float, float]],
    start: float,
    end: float,
) -> float:
    """返回若干区间在目标区间上的并集覆盖比例。"""

    rules = [(0, 0.0, first, second) for first, second in intervals]
    return get_native().coverage_batch(rules, [(0, [0.0], start, end, 0.0)])[0]


__all__ = [
    "bbox_area",
    "bbox_center",
    "bbox_intersection",
    "bbox_overlap_ratio",
    "bbox_union",
    "clamp",
    "cluster_positions",
    "covered_interval_ratio",
    "normalize_angle",
    "normalize_bbox",
    "page_bbox_to_table_local",
    "table_local_size",
]
