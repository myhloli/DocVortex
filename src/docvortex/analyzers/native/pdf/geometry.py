"""Flash 原生 PDF 提取使用的纯几何工具。"""

from __future__ import annotations

import math
from typing import Literal, Sequence

from ....schema import BBox
from ...._compute_backend import get_native
from .table_geometry import normalize_bbox as _coerce_bbox

from .models import _AxisLine, _LocalAxisLine


def _horizontal_bbox_gap(first_bbox: BBox, second_bbox: BBox) -> float:
    """返回两个局部 bbox 在 x 轴上的无方向净空，重叠时为零。"""

    return max(first_bbox[0] - second_bbox[2], second_bbox[0] - first_bbox[2], 0.0)


def _transform_axis_lines(
    lines: list[_AxisLine],
    page_size: tuple[float, float],
    angle: int,
) -> list[_LocalAxisLine]:
    """将原页面横竖线转入当前文本方向的局部坐标。"""

    output: list[_LocalAxisLine] = []
    for line in lines:
        local_bbox = _rotate_bbox_to_upright(line.bbox, page_size, angle)
        orientation: Literal["horizontal", "vertical"] = (
            "horizontal" if local_bbox[2] - local_bbox[0] >= local_bbox[3] - local_bbox[1] else "vertical"
        )
        output.append(
            _LocalAxisLine(
                bbox=local_bbox,
                original_bbox=line.bbox,
                orientation=orientation,
                width=line.width,
            )
        )
    return output


def _bbox_overlap_in_first(first: BBox, second: BBox) -> float:
    """计算交集面积占第一个 bbox 面积的比例。"""

    return get_native().box_overlap(first, second, False)


def _bbox_area(bbox: BBox) -> float:
    """返回合法 bbox 的非负面积。"""

    return get_native().box_area(bbox)


def _normalize_bbox_to_unit(
    bbox: BBox,
    page_size: tuple[float, float],
) -> list[float]:
    """将绝对 bbox 归一化到 0-1 单位区间，并保证舍入后的宽高至少各占一个刻度。"""

    page_width, page_height = page_size
    ticks = [
        max(0, min(1000, int(round(bbox[0] / page_width * 1000)))),
        max(0, min(1000, int(round(bbox[1] / page_height * 1000)))),
        max(0, min(1000, int(round(bbox[2] / page_width * 1000)))),
        max(0, min(1000, int(round(bbox[3] / page_height * 1000)))),
    ]
    if ticks[2] <= ticks[0]:
        if ticks[0] < 1000:
            ticks[2] = ticks[0] + 1
        else:
            ticks[0] = max(0, ticks[2] - 1)
    if ticks[3] <= ticks[1]:
        if ticks[1] < 1000:
            ticks[3] = ticks[1] + 1
        else:
            ticks[1] = max(0, ticks[3] - 1)
    return [tick / 1000 for tick in ticks]


def _rotate_bbox_to_upright(
    bbox: BBox,
    page_size: tuple[float, float],
    angle: int,
) -> BBox:
    """将页面 bbox 转到当前文本方向的正向局部坐标。"""

    return bbox if angle == 0 else get_native().rotate_box(bbox, page_size, angle)


def _rotate_bbox_from_upright(
    bbox: BBox,
    page_size: tuple[float, float],
    angle: int,
) -> BBox:
    """将正向局部 bbox 逆变换回 PDF 页面坐标。"""

    return bbox if angle == 0 else get_native().unrotate_box(bbox, page_size, angle)


def _rotate_origin_to_upright(
    origin: tuple[float, float],
    page_size: tuple[float, float],
    angle: int,
) -> tuple[float, float]:
    """将页面字符 origin 转到当前文字方向的正向局部坐标。"""

    return origin if angle == 0 else get_native().rotate_origin(origin, page_size, angle)


def _clip_bbox(
    bbox: BBox | None,
    page_size: tuple[float, float],
) -> BBox | None:
    """将 bbox 裁剪到页面范围，退化框返回 None。"""

    return _clip_validated_bbox(_coerce_bbox(bbox), page_size)


def _clip_validated_bbox(bbox: BBox | None, page_size: tuple[float, float]) -> BBox | None:
    """复用本阶段已校验的有限正向框；不再次转换、排序或校验同一组坐标。"""
    return None if bbox is None else get_native().clip_box(bbox, page_size)


def _bbox_union(first: BBox, second: BBox) -> BBox:
    """返回两个 bbox 的外接并集框。"""

    return get_native().box_bounds((first, second), False)


def _bbox_union_many(bboxes: Sequence[BBox]) -> BBox:
    """返回非空 bbox 序列的外接并集框。"""

    return bboxes[0] if len(bboxes) == 1 else get_native().box_bounds(bboxes, False)


def _expand_bbox(bbox: BBox, margin: float) -> BBox:
    """向四周扩展 bbox，仅供几何容差判定使用。"""

    return (
        bbox[0] - margin,
        bbox[1] - margin,
        bbox[2] + margin,
        bbox[3] + margin,
    )


def _bbox_center_x(bbox: BBox) -> float:
    """返回 bbox 的水平中心。"""

    return get_native().box_center(bbox)[0]


def _bbox_center_y(bbox: BBox) -> float:
    """返回 bbox 的垂直中心。"""

    return get_native().box_center(bbox)[1]


def _bbox_intersects(first: BBox, second: BBox) -> bool:
    """检查两个 bbox 是否存在正面积交叠。"""

    return get_native().box_intersects(first, second)


def _bbox_distance(first: BBox, second: BBox) -> float:
    """返回两个 bbox 的欧氏净空距离，交叠或相接时为零。"""

    horizontal_gap = max(first[0] - second[2], second[0] - first[2], 0.0)
    vertical_gap = max(first[1] - second[3], second[1] - first[3], 0.0)
    return math.hypot(horizontal_gap, vertical_gap)


def _bbox_overlap_in_smaller(first: BBox, second: BBox) -> float:
    """计算交集面积占较小 bbox 面积的比例。"""

    return get_native().box_overlap(first, second, True)


def _bbox_axis_overlap_ratio(
    first: BBox,
    second: BBox,
    *,
    axis: Literal["x", "y"],
) -> float:
    """计算指定轴上的交叠长度占较短轴长的比例。"""

    return get_native().box_axis_overlap(first, second, axis == "y", True)


def _point_in_bbox(point: tuple[float, float], bbox: BBox) -> bool:
    """检查点是否位于 bbox 内部或边界上。"""

    return get_native().box_contains(bbox, point)
