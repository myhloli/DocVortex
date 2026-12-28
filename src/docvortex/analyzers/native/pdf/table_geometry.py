"""提供表格恢复与文本投影共享的局部几何，不改变各业务层校验策略。"""

from __future__ import annotations

from ...._compute_backend import get_native
from ....schema import BBox


def normalize_angle(value: object) -> int:
    """把输入角度限制为表格流程支持的四个标准方向。"""

    try:
        angle = int(float(value or 0)) % 360
    except (TypeError, ValueError):
        return 0
    return angle if angle in {0, 90, 180, 270} else 0


def normalize_bbox(value: object) -> BBox | None:
    """把任意四元组规范为有效浮点 bbox，异常或退化框返回空。"""

    return get_native().normalize_box(value, False)


def rotate_local_bbox(
    bbox: BBox,
    width: float,
    height: float,
    angle: int,
) -> BBox:
    """把表格裁剪框内 bbox 转换到正向表格局部坐标。"""

    return bbox if angle == 0 else get_native().rotate_box(bbox, (width, height), angle)


__all__ = ["normalize_angle", "normalize_bbox", "rotate_local_bbox"]
