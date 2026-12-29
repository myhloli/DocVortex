"""仅以可证明的后绘制不透明矩形排除完全遮挡文字，原始文本接口保持不变。"""

from __future__ import annotations

import ctypes
from ..._compute_backend import get_native

import pypdfium2.raw as raw

from .native_objects import (
    _ClippedObject,
    _clip_object_visual_bbox,
    _filled_rectangle_bbox,
    _read_raw_path_subpaths,
    _transform_path_subpath,
)


def _safe_paint_resources(page):
    """混合、软遮罩、透明组或未知资源均拒绝遮挡推断，避免把不透明外框当作实心覆盖。"""
    visited = set()

    def visit(node):
        """递归核验实际资源中的图形状态和Form，循环引用保守拒绝。"""
        identity = id(node)
        if identity in visited:
            return True
        visited.add(identity)
        if node.get("/Group"):
            return False
        resources = node.get("/Resources", {})
        if hasattr(resources, "get_object"):
            resources = resources.get_object()
        # 平铺和渐变路径填充均引用 Pattern，独立的 sh 渐变不参与矩形遮挡。
        patterns = resources.get("/Pattern")
        if hasattr(patterns, "get_object"):
            patterns = patterns.get_object()
        if patterns:
            return False
        for state in resources.get("/ExtGState", {}).values():
            state = state.get_object()
            if (
                state.get("/BM", "/Normal") != "/Normal"
                or state.get("/SMask", "/None") != "/None"
                or state.get("/ca", 1) != 1
                or state.get("/CA", 1) != 1
                or getattr(state.get("/OP", False), "value", state.get("/OP", False))
                or getattr(state.get("/op", False), "value", state.get("/op", False))
            ):
                return False
        return all(
            visit(obj.get_object())
            for obj in resources.get("/XObject", {}).values()
            if obj.get_object().get("/Subtype") == "/Form"
        )

    try:
        return page is not None and visit(page)
    except Exception:
        return False


def _rectangular_clip(obj):
    """只接受无裁剪或由轴对齐矩形组成的裁剪，曲线外框不能作为完全覆盖证明。"""
    clip = raw.FPDFPageObj_GetClipPath(obj)
    for path in range(raw.FPDFClipPath_CountPaths(clip) if clip else 0):
        points = []
        for index in range(raw.FPDFClipPath_CountPathSegments(clip, path)):
            segment = raw.FPDFClipPath_GetPathSegment(clip, path, index)
            if raw.FPDFPathSegment_GetType(segment) not in {raw.FPDF_SEGMENT_MOVETO, raw.FPDF_SEGMENT_LINETO}:
                return False
            x, y = ctypes.c_float(), ctypes.c_float()
            if not raw.FPDFPathSegment_GetPoint(segment, ctypes.byref(x), ctypes.byref(y)):
                return False
            points.append((round(x.value, 3), round(y.value, 3)))
        if not points:
            return False
        xs, ys = {p[0] for p in points}, {p[1] for p in points}
        if len(xs) != 2 or len(ys) != 2 or set(points) != {(x, y) for x in xs for y in ys}:
            return False
        if any(a[0] != b[0] and a[1] != b[1] for a, b in zip(points, points[1:] + points[:1])):
            return False
    return True


def _opaque_rectangle(member, page_bbox, rotation):
    """仅核验顶层单一闭合实心矩形，嵌套透明组与复合路径不参与覆盖推断。"""
    # Rust 已按绘制顺序核验顶层路径、段数、填充模式与不透明度。
    if not _rectangular_clip(member.raw):
        return None
    paths = _read_raw_path_subpaths(member.raw)
    if len(paths) != 1 or not paths[0].closed:
        return None
    transformed = _transform_path_subpath(paths[0], member.matrix, page_bbox, rotation)
    rectangle = _filled_rectangle_bbox(transformed)
    return _clip_object_visual_bbox(rectangle, member.clip, page_bbox, rotation) if rectangle else None


def exclude_fully_overpainted_text(page_bbox, rotation, visibility, page_reader, roots, paint, *, uncertain_coverage=None):
    """仅在原生绘制顺序、完整矩形和资源状态均证明遮挡时排除文字。"""
    covers = []
    try:
        for order, (address, matrix, parent, depth, clip) in roots:
            member = _ClippedObject(ctypes.cast(address, raw.FPDF_PAGEOBJECT), matrix, parent, depth, clip)
            rectangle = _opaque_rectangle(member, page_bbox, rotation)
            if rectangle is not None:
                covers.append((order, rectangle))
        if not covers:
            return visibility
        covered = set(get_native().overpainted_addresses(paint, covers))
        if covered:
            if _safe_paint_resources(page_reader()):
                return {address: (False if address in covered else value[0], value[1]) for address, value in visibility.items()}
            if uncertain_coverage is not None:
                # 这里只报告证据缺口；不删除可能还代表后绘可见副本的原字符。
                uncertain_coverage.update(covered)
    except Exception:
        # 任何读取失败都不能以缺失证据删除正文。
        pass
    return visibility
