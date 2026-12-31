"""只在调用图像接口时引入数组库。计算在 Rust 中完成。"""

import json
import struct

import numpy as np

from .._bridge import invoke


def _dims(array):
    """在绑定边界明确高、宽和通道数。"""
    if array.ndim not in (2, 3):
        raise ValueError("Expected a two- or three-dimensional image")
    return (*array.shape[:2], array.shape[2] if array.ndim == 3 else 1)


def _array(pair, dtype):
    """返回可写且不引用 Rust 临时存储的数组。"""
    raw, shape = pair
    return np.frombuffer(raw, dtype=dtype).reshape(shape).copy()


def pixels(image, operation, **options):
    """传递原始像素与少量参数，保留不同位深和返回类型。"""
    a = np.asarray(image)
    if not a.dtype.isnative:
        a = a.astype(a.dtype.newbyteorder("="))
    pair = invoke("pixels", a.tobytes(), _dims(a), a.dtype.name, json.dumps(dict(op=operation, **options)))
    if operation == "contrast":
        return struct.unpack("=d", pair[0])[0]
    if operation == "uri":
        return pair[0].decode("ascii")
    return _array(pair, a.dtype)


def decode_image(data, *, color, apply_orientation):
    """恢复解码器报告的实际位深与通道布局。"""
    out = invoke("decode_pixels", data, color, apply_orientation)
    return None if out is None else _array(out[1], out[0])


def gray_image(image, *, color_order):
    """传递原始通道顺序。"""
    return pixels(image, "gray", order=color_order)


def resize_image(image, size, *, interpolation, scale):
    """保持目标尺寸与缩放比例两种调用形式。"""
    return pixels(image, "resize", size=size, interpolation=interpolation, scale=scale)


def warp_image(image, matrix, size, *, interpolation, border, value):
    """将仿射或投影矩阵转换为行数组。"""
    return pixels(
        image, "warp", matrix=np.asarray(matrix).tolist(), size=size, interpolation=interpolation, border=border, value=value
    )


def morphology(image, kernel, *, operation):
    """保留形态学核大小和运算类型。"""
    return pixels(image, "morph", kernel=kernel, operation=operation)


def perspective_matrix(source, target):
    """返回双精度投影矩阵。"""
    return np.asarray(invoke("perspective", np.asarray(source).tolist(), np.asarray(target).tolist()), dtype=np.float64)


def affine_matrix(source, target):
    """返回双精度仿射矩阵。"""
    return np.asarray(invoke("affine", np.asarray(source).tolist(), np.asarray(target).tolist()), dtype=np.float64)


def trace_contours(mask, *, external_only):
    """将每个轮廓按原三维布局返回。"""
    a = np.asarray(mask, dtype=bool)
    return [
        np.frombuffer(raw, np.int32).reshape(-1, 1, 2).copy()
        for raw in invoke("contours", a.tobytes(), _dims(a), external_only)
    ]


def _points(points, op, epsilon=0.0, closed=True, matrix=None):
    """按输入精度转发点计算，将几何结果恢复为宿主数组。"""
    a = np.asarray(points)
    if a.dtype not in (np.int32, np.float32, np.float64):
        a = a.astype(np.int32 if a.dtype.kind in "iu" else np.float64)
    return invoke("point_op", a.tobytes(), a.dtype.name, op, epsilon, closed, matrix)


def minimum_rectangle(points):
    """保留旋转矩形顶点的元组约定。"""
    center, size, angle = _points(points, "rectangle")
    return tuple(center), tuple(size), angle


def rectangle_corners(rectangle):
    """返回四个浮点角点。"""
    return np.asarray(invoke("corners", rectangle), dtype=np.float32)


def simplify_contour(points, epsilon, *, closed):
    """保持轮廓维度和坐标位深。"""
    a = np.asarray(points)
    if not a.size:
        return a.copy()
    if a.dtype not in (np.float32, np.int32, np.float64):
        a = a.astype(np.float64)
    raw = _points(a, "simplify", epsilon, closed)
    return np.frombuffer(raw, a.dtype).reshape((-1, 1, 2) if a.ndim == 3 else (-1, 2)).astype(np.asarray(points).dtype)


def rasterize_polygons(shape, polygons, *, value):
    """按整数点序列构造单通道掩膜。"""
    rings = [np.asarray(p, np.int32).reshape(-1, 2).tolist() for p in polygons]
    return _array(invoke("polygons", shape, rings, value), np.uint8)


def label_components(mask):
    """恢复标签平面以及每个分量的统计列。"""
    a = np.asarray(mask, dtype=bool)
    count, labels, stats = invoke("components", a.tobytes(), _dims(a))
    return count, _array(labels, np.int32), np.frombuffer(stats, np.int32).reshape(-1, 5).copy()


def draw_line(image, start, end, *, value, width, antialias):
    """单条线段沿用批量绘制入口。"""
    return draw_lines(image, [(*start, *end)], value=value, width=width, antialias=antialias)


def draw_lines(image, lines, *, value, width, antialias):
    """输出线段渲染后的独立数组。"""
    a = np.asarray(image, dtype=np.uint8)
    coords = np.asarray(lines, np.int32).reshape(-1, 4).tolist()
    return _array(invoke("lines", a.tobytes(), _dims(a), coords, value, width, antialias), np.uint8)


def contour_area(points):
    """读取 Rust 计算的轮廓面积。"""
    return _points(points, "area")


def contour_length(points, *, closed):
    """读取开闭轮廓的长度。"""
    return _points(points, "length", closed=closed)


def rotation_matrix(center, angle, scale):
    """返回旋转的二维仿射矩阵。"""
    return np.asarray(invoke("rotation", center, angle, scale), dtype=np.float64)


def transform_points(points, matrix):
    """按调用方的点阵形状返回坐标。"""
    a = np.asarray(points)
    dtype = a.dtype if a.dtype in (np.float32, np.int32, np.float64) else np.dtype(np.float64)
    raw = _points(a.astype(dtype, copy=False), "transform", matrix=np.asarray(matrix).tolist())
    return np.frombuffer(raw, dtype).reshape(a.shape).astype(a.dtype)
