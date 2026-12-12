import ctypes
import math
import os

import pypdfium2.raw as raw
from loguru import logger
from PIL import Image
from pypdfium2 import PdfBitmap, PdfPage

from ...schema import BBox
from .native_coordinates import _apply_pdf_matrix, _get_raw_object_matrix, _multiply_pdf_matrices
from .native_lifecycle import _bitmap_to_owned_pil, _closing_foreign_bitmap
from .native_objects import _image_bbox_from_matrix, _intersect_object_bbox, _transform_object_bbox
from .pdfium import pdfium_guard

DEFAULT_PDF_IMAGE_DPI = 200
DEFAULT_MAX_RENDER_EDGE = 3500
DEFAULT_MIN_REF_SHORT_PT = 595.276
DEFAULT_MIN_REF_LONG_PT = 841.890
DEFAULT_MIN_UPSCALE_RATIO = 1.01
DEFAULT_MAX_UPSCALE_DPI = 320
_SMALL_PAGE_LONG_EDGE = 1600
_IDENTITY = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)


def _positive_int_env(name: str, default: int) -> int:
    """读取正整数环境变量，缺失或非法时采用缺省值。"""
    try:
        value = int(os.environ[name])
    except (KeyError, ValueError):
        return default
    return value if value > 0 else default


def get_default_pdf_render_dpi() -> int:
    """读取页面栅格化使用的基础 DPI。"""
    return _positive_int_env("DOCVORTEX_PDF_RENDER_DPI", DEFAULT_PDF_IMAGE_DPI)


def get_pdf_auto_upscale() -> bool:
    """读取小页自动放大开关，未识别的配置沿用默认开启。"""
    return os.getenv("DOCVORTEX_PDF_AUTO_UPSCALE", "").strip().lower() not in {"0", "false", "no", "off"}


def get_pdf_max_upscale_dpi() -> int:
    """返回常规小开本的放大上限，极小页的实际比例由页面内容决定。"""
    return DEFAULT_MAX_UPSCALE_DPI


def _resolve_render_options(dpi, auto_upscale, max_upscale_dpi) -> tuple[int, bool, int | None]:
    """父进程固定基础配置，保留 None 以区分自动策略和调用者显式指定的上限。"""
    return (
        get_default_pdf_render_dpi() if dpi is None else dpi,
        get_pdf_auto_upscale() if auto_upscale is None else auto_upscale,
        max_upscale_dpi,
    )


def clamp_render_scale_to_max_edge(
    scale: float, long_side_pt: float, max_width_or_height: int = DEFAULT_MAX_RENDER_EDGE
) -> float:
    """限制长边，并防止浮点除法舍入后被 PDFium 向上取整多出一个像素。"""
    if long_side_pt <= 0 or max_width_or_height <= 0:
        return scale
    if long_side_pt * scale > max_width_or_height:
        scale = max_width_or_height / long_side_pt
    while scale > 0 and math.ceil(long_side_pt * scale) > max_width_or_height:
        scale = math.nextafter(scale, 0.0)
    return scale


def _geometric_scales(
    page_size: tuple[float, float], dpi: int, auto_upscale: bool, max_upscale_dpi: int | None
) -> tuple[float, float]:
    """返回常规比例和极小页候选比例。候选为零时无需判断是否有额外细节。"""
    short_pt, long_pt = sorted(page_size)
    cap = DEFAULT_MAX_UPSCALE_DPI if max_upscale_dpi is None else max_upscale_dpi
    if not auto_upscale or cap <= dpi or not 0 < short_pt <= long_pt:
        return dpi / 72.0, 0.0
    fit_ratio = min(DEFAULT_MIN_REF_LONG_PT / long_pt, DEFAULT_MIN_REF_SHORT_PT / short_pt)
    if fit_ratio <= DEFAULT_MIN_UPSCALE_RATIO:
        return dpi / 72.0, 0.0
    regular = min(dpi * fit_ratio, cap) / 72.0
    if max_upscale_dpi is not None or dpi != DEFAULT_PDF_IMAGE_DPI or math.ceil(long_pt * regular) >= _SMALL_PAGE_LONG_EDGE:
        return regular, 0.0
    target = clamp_render_scale_to_max_edge(_SMALL_PAGE_LONG_EDGE / long_pt, long_pt, _SMALL_PAGE_LONG_EDGE)
    return regular, target


def compute_render_scale(
    page_size: tuple[float, float],
    dpi: int | None = None,
    max_width_or_height: int = DEFAULT_MAX_RENDER_EDGE,
    *,
    auto_upscale: bool | None = None,
    max_upscale_dpi: int | None = None,
    bitmap_only_max_dpi: float | None = None,
) -> float:
    """无页面对象时按可能达到的最大比例估算，可用位图精度进一步限制。"""
    dpi, auto_upscale, max_upscale_dpi = _resolve_render_options(dpi, auto_upscale, max_upscale_dpi)
    regular, target = _geometric_scales(page_size, dpi, auto_upscale, max_upscale_dpi)
    scale = _limit_bitmap_scale(dpi, max(regular, target), bitmap_only_max_dpi)
    return clamp_render_scale_to_max_edge(scale, max(page_size), max_width_or_height)


def _limit_bitmap_scale(base_dpi: int, scale: float, bitmap_only_max_dpi: float | None) -> float:
    """源图精度只限制放大增益，不压低基础 DPI。"""
    if bitmap_only_max_dpi is not None and math.isfinite(bitmap_only_max_dpi) and bitmap_only_max_dpi >= 0:
        return min(scale, max(base_dpi, bitmap_only_max_dpi) / 72.0)
    return scale


def _image_resolution(
    obj: raw.FPDF_PAGEOBJECT, page_raw: raw.FPDF_PAGE, parent_matrix: tuple, frame: BBox | None
) -> tuple[float | None, float]:
    """保留常规位图 DPI，只有正交铺满可见页的图像才另算双轴都支持的比例。"""
    meta = raw.FPDF_IMAGEOBJ_METADATA()
    if not raw.FPDFImageObj_GetImageMetadata(obj, page_raw, ctypes.byref(meta)) or not meta.width or not meta.height:
        return None, 0.0
    native_dpi = None
    if parent_matrix == _IDENTITY and all(math.isfinite(v) and v > 0 for v in (meta.horizontal_dpi, meta.vertical_dpi)):
        native_dpi = max(meta.horizontal_dpi, meta.vertical_dpi)
        if frame is None:
            return native_dpi, 0.0
    local = _get_raw_object_matrix(obj)
    if local is None:
        return native_dpi, 0.0
    matrix = _multiply_pdf_matrices(local, parent_matrix)
    a, b, c, d, _, _ = matrix
    w_pt, h_pt = math.hypot(a, b), math.hypot(c, d)
    if not all(math.isfinite(v) and v > 1e-6 for v in (w_pt, h_pt)):
        return native_dpi, 0.0
    if native_dpi is None:
        native_dpi = max(meta.width * 72.0 / w_pt, meta.height * 72.0 / h_pt)
    axis_aligned = max(abs(b), abs(c)) <= 1e-6 or max(abs(a), abs(d)) <= 1e-6
    if frame is None or not axis_aligned:
        return native_dpi, 0.0
    # 页框和对象都在未旋转的 PDF 坐标中，页面 /Rotate 不影响铺满判断。
    box = _image_bbox_from_matrix(matrix, frame, 0)
    if box is None or max(box[0], box[1], frame[2] - frame[0] - box[2], frame[3] - frame[1] - box[3]) > 1e-3:
        return native_dpi, 0.0
    return native_dpi, min(meta.width / w_pt, meta.height / h_pt)


def _opaque_image(page: PdfPage, obj: raw.FPDF_PAGEOBJECT) -> bool:
    """对象透明标记不包含图片软蒙版，仅对唯一整页候选按放置尺寸核对 alpha。"""
    matrix = _get_raw_object_matrix(obj)
    if matrix is None:
        return False
    a, b, c, d, _, _ = matrix
    # PDFium 在对象局部坐标中取样，父 Form 缩小前的边界也必须受限。
    if max(abs(a) + abs(c), abs(b) + abs(d)) > DEFAULT_MAX_RENDER_EDGE:
        return False
    handle = raw.FPDFImageObj_GetRenderedBitmap(page.pdf, page, obj)
    if not handle:
        return False
    with _closing_foreign_bitmap(handle) as bitmap, bitmap.to_pil() as image:
        return image.mode == "RGBA" and image.getextrema()[3] == (255, 255)


def _can_use_for_upscale(obj: raw.FPDF_PAGEOBJECT, parent: tuple, frame: BBox) -> bool:
    """仅用活动且落在可见页内的绘制对象证明细节，遇到额外裁剪或遮罩保守跳过。"""
    active = ctypes.c_int()
    if not raw.FPDFPageObj_GetIsActive(obj, ctypes.byref(active)) or not active.value:
        return False
    clip = raw.FPDFPageObj_GetClipPath(obj)
    if (clip and raw.FPDFClipPath_CountPaths(clip) > 0) or raw.FPDFPageObj_HasTransparency(obj):
        return False
    bounds = [ctypes.c_float() for _ in range(4)]
    if not raw.FPDFPageObj_GetBounds(obj, *(ctypes.byref(value) for value in bounds)):
        return False
    box = _transform_object_bbox(tuple(value.value for value in bounds), lambda p: _apply_pdf_matrix(p, parent))
    left, bottom, right, top = _intersect_object_bbox(box, frame)
    return left < right and bottom < top


def _resolve_page_scale(
    page: PdfPage, dpi: int, regular: float, target: float, *, max_depth: int = 15, max_objects: int = 256
) -> float:
    """在 PDFium 锁内一次有界遍历，分别判断常规位图限高和极小页的额外增益。"""
    page_raw = getattr(page, "raw", None)
    if not page_raw:
        return regular
    visited = painted_paths = 0
    bitmap_only = True
    vector_detail = False
    unknown_paint = False
    image_dpis = []
    full_page_image = None
    full_page_scale = 0.0
    try:
        frame = page.get_bbox() if target else None
        stack = [(page_raw, False, _IDENTITY, 0, frame)]
        while stack:
            container, is_form, parent, depth, frame = stack.pop()
            count = raw.FPDFFormObj_CountObjects(container) if is_form else raw.FPDFPage_CountObjects(container)
            if count < 0 or depth > max_depth:
                return regular
            # 多字转曲页允许从预算内的前缀确认矢量内容，纯位图结论仍要求完整遍历。
            remaining = max_objects - visited
            if count > remaining and frame is None:
                return regular
            get_object = raw.FPDFFormObj_GetObject if is_form else raw.FPDFPage_GetObject
            for index in range(min(count, remaining)):
                obj = get_object(container, index)
                if not obj:
                    return regular
                kind = raw.FPDFPageObj_GetType(obj)
                if kind == raw.FPDF_PAGEOBJ_TEXT:
                    mode = raw.FPDFTextObj_GetTextRenderMode(obj)
                    if mode == raw.FPDF_TEXTRENDERMODE_INVISIBLE:
                        continue
                    detail = mode not in (raw.FPDF_TEXTRENDERMODE_CLIP, raw.FPDF_TEXTRENDERMODE_UNKNOWN)
                elif kind == raw.FPDF_PAGEOBJ_PATH:
                    fill, stroke = ctypes.c_int(), ctypes.c_int()
                    if not raw.FPDFPath_GetDrawMode(obj, ctypes.byref(fill), ctypes.byref(stroke)):
                        return regular
                    if not (fill.value or stroke.value):
                        continue
                    painted_paths += 1
                    segments = raw.FPDFPath_CountSegments(obj)
                    if segments < 0:
                        return regular
                    detail = segments > 5
                    if painted_paths == 1 and not detail:
                        continue  # 保留常规纯位图判定允许的单个简单底框。
                elif kind == raw.FPDF_PAGEOBJ_FORM:
                    local = _get_raw_object_matrix(obj)
                    if local is None:
                        return regular
                    child_frame = frame if frame is not None and _can_use_for_upscale(obj, parent, frame) else None
                    stack.append((obj, True, _multiply_pdf_matrices(local, parent), depth + 1, child_frame))
                    continue
                elif kind == raw.FPDF_PAGEOBJ_IMAGE:
                    image_frame = frame if frame is not None and _can_use_for_upscale(obj, parent, frame) else None
                    native_dpi, full_page_scale = _image_resolution(obj, page_raw, parent, image_frame)
                    if native_dpi is None:
                        return regular
                    image_dpis.append(native_dpi)
                    if full_page_scale:
                        full_page_image = obj
                    continue
                else:
                    unknown_paint = True
                    detail = False
                bitmap_only = False
                if not target:
                    return regular
                # 记录矢量证据，等遍历结束再决定增益，不推测文字和整页图的遮挡顺序。
                if detail and not vector_detail and frame is not None:
                    vector_detail = _can_use_for_upscale(obj, parent, frame)
            visited += count
            if visited > max_objects:
                return target if vector_detail and not image_dpis else regular
        if full_page_image is None and vector_detail:
            return target
        # 整页图与文字并存时只按唯一整页图补足，常规比例不降低。
        if len(image_dpis) == 1 and full_page_image is not None and not unknown_paint:
            if full_page_scale > regular and _opaque_image(page, full_page_image):
                return min(target, full_page_scale)
    except Exception:
        return regular
    return _limit_bitmap_scale(dpi, regular, max(image_dpis, default=None)) if bitmap_only else regular


def resolve_page_render_scale(
    page: PdfPage,
    dpi: int | None = None,
    max_width_or_height: int = DEFAULT_MAX_RENDER_EDGE,
    *,
    auto_upscale: bool | None = None,
    max_upscale_dpi: int | None = None,
) -> float:
    """先判断几何放大是否生效，仅在候选小页上遍历 PDFium 对象。"""
    dpi, auto_upscale, max_upscale_dpi = _resolve_render_options(dpi, auto_upscale, max_upscale_dpi)
    with pdfium_guard():
        size = page.get_size()
        regular, target = _geometric_scales(size, dpi, auto_upscale, max_upscale_dpi)
        scale = _resolve_page_scale(page, dpi, regular, target) if regular > dpi / 72.0 else regular
    return clamp_render_scale_to_max_edge(scale, max(size), max_width_or_height)


def _render_page_bitmap(page: PdfPage, dpi, max_width_or_height, *, auto_upscale=None, max_upscale_dpi=None):
    """在调用方 PDFium 锁内使用同一缩放规则，返回须由调用方关闭的位图。"""
    scale = resolve_page_render_scale(
        page, dpi, max_width_or_height, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi
    )
    return page.render(scale=scale), scale


def page_to_pixel_file(
    page: PdfPage, path, dpi: int | None = None, *, auto_upscale: bool | None = None, max_upscale_dpi: int | None = None
):
    """直接写出原始位图缓冲及解码元数据，避免 worker 构造 PIL 和完整字节副本。"""
    from pypdfium2.internal import BitmapTypeToStrReverse

    with pdfium_guard():
        bitmap = None
        try:
            bitmap, scale = _render_page_bitmap(
                page, dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi
            )
            with open(path, "wb") as output:
                output.write(bitmap.buffer)
            return {
                "scale": scale,
                "mode": BitmapTypeToStrReverse[bitmap.format],
                "size": (bitmap.width, bitmap.height),
                "raw_mode": bitmap.mode,
                "stride": bitmap.stride,
                "path": path,
            }
        finally:
            if bitmap is not None:
                bitmap.close()


def page_to_shared_pixels(
    page: PdfPage, name, dpi: int | None = None, *, auto_upscale: bool | None = None, max_upscale_dpi: int | None = None
):
    """复制原始位图到调用方登记的共享内存，关闭 PDFium 句柄后由父进程解码并释放。"""
    from multiprocessing.shared_memory import SharedMemory
    from pypdfium2.internal import BitmapTypeToStrReverse

    with pdfium_guard():
        bitmap = storage = None
        try:
            bitmap, scale = _render_page_bitmap(
                page, dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi
            )
            size = len(bitmap.buffer)
            storage = SharedMemory(name=name, create=True, size=size)
            storage.buf[:size] = memoryview(bitmap.buffer).cast("B")
            return {
                "scale": scale,
                "mode": BitmapTypeToStrReverse[bitmap.format],
                "size": (bitmap.width, bitmap.height),
                "raw_mode": bitmap.mode,
                "stride": bitmap.stride,
                "shared_memory": name,
            }
        except BaseException:
            if storage is not None:
                storage.unlink()
            raise
        finally:
            if storage is not None:
                storage.close()
            if bitmap is not None:
                bitmap.close()


def estimate_page_image_bytes(
    page_size: tuple[float, float],
    dpi: int | None = None,
    *,
    auto_upscale: bool | None = None,
    max_upscale_dpi: int | None = None,
) -> int:
    """按现有渲染缩放估算四通道页图字节，用于限制批量驻留内存。"""
    width, height = page_size
    scale = compute_render_scale(page_size, dpi, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi)
    return math.ceil(width * scale) * math.ceil(height * scale) * 4


def page_to_image(
    page: PdfPage,
    dpi: int | None = None,
    max_width_or_height: int = DEFAULT_MAX_RENDER_EDGE,
    *,
    auto_upscale: bool | None = None,
    max_upscale_dpi: int | None = None,
) -> tuple[Image.Image, float]:
    """按既有 DPI 与长边上限渲染页面，并独立持有返回图片的像素。"""
    with pdfium_guard():
        bitmap: PdfBitmap | None = None
        try:
            bitmap, scale = _render_page_bitmap(
                page, dpi, max_width_or_height, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi
            )
            image = _bitmap_to_owned_pil(bitmap)
        finally:
            if bitmap is not None:
                try:
                    bitmap.close()
                except Exception as e:
                    logger.error(f"Failed to close bitmap: {e}")
    return image, scale


def page_to_owned_bitmap(
    page: PdfPage, dpi: int | None = None, *, auto_upscale: bool | None = None, max_upscale_dpi: int | None = None
):
    """一次复制 PDFium 位图到不可变字节，关闭句柄后供 Rust 安全裁剪和旋转。"""
    with pdfium_guard():
        bitmap = None
        try:
            bitmap, _ = _render_page_bitmap(
                page, dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi
            )
            return bytes(bitmap.buffer), bitmap.width, bitmap.height, bitmap.stride, bitmap.mode
        finally:
            if bitmap is not None:
                bitmap.close()


__all__ = [
    "clamp_render_scale_to_max_edge",
    "compute_render_scale",
    "resolve_page_render_scale",
    "get_default_pdf_render_dpi",
    "get_pdf_auto_upscale",
    "get_pdf_max_upscale_dpi",
    "estimate_page_image_bytes",
    "page_to_image",
]
