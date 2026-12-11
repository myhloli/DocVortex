import ctypes
import math
import os

import pypdfium2.raw as raw
from loguru import logger
from PIL import Image
from pypdfium2 import PdfBitmap, PdfPage

from .native_coordinates import _get_raw_object_matrix, _multiply_pdf_matrices
from .native_lifecycle import _bitmap_to_owned_pil
from .pdfium import pdfium_guard

DEFAULT_PDF_IMAGE_DPI = 200
DEFAULT_MAX_RENDER_EDGE = 3500
DEFAULT_MIN_REF_SHORT_PT = 595.276
DEFAULT_MIN_REF_LONG_PT = 841.890
DEFAULT_MIN_UPSCALE_RATIO = 1.01
DEFAULT_MAX_UPSCALE_DPI = 320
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
    """读取小页自动放大的 DPI 上限。"""
    return _positive_int_env("DOCVORTEX_PDF_MAX_UPSCALE_DPI", DEFAULT_MAX_UPSCALE_DPI)


def _resolve_render_options(dpi, auto_upscale, max_upscale_dpi) -> tuple[int, bool, int]:
    """补全未指定的参数，供父进程在提交任务前固定本次配置。"""
    return (
        get_default_pdf_render_dpi() if dpi is None else dpi,
        get_pdf_auto_upscale() if auto_upscale is None else auto_upscale,
        get_pdf_max_upscale_dpi() if max_upscale_dpi is None else max_upscale_dpi,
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


def _geometric_dpi(page_size, dpi, auto_upscale, max_upscale_dpi) -> float:
    """按长短边同时适配 A4 参考尺寸，跳过接近 A4 的微小浮点误差，限制小页增益并保留显式高 DPI。"""
    short_pt, long_pt = sorted(page_size)
    if auto_upscale and short_pt > 0 and max_upscale_dpi > dpi:
        fit_ratio = min(DEFAULT_MIN_REF_LONG_PT / long_pt, DEFAULT_MIN_REF_SHORT_PT / short_pt)
        if fit_ratio > DEFAULT_MIN_UPSCALE_RATIO:
            return min(dpi * fit_ratio, float(max_upscale_dpi))
    return float(dpi)


def compute_render_scale(
    page_size: tuple[float, float],
    dpi: int | None = None,
    max_width_or_height: int = DEFAULT_MAX_RENDER_EDGE,
    *,
    auto_upscale: bool | None = None,
    max_upscale_dpi: int | None = None,
    bitmap_only_max_dpi: float | None = None,
) -> float:
    """计算物理页到像素的比例；纯位图页只在原图分辨率足够时增加 DPI。"""
    dpi, auto_upscale, max_upscale_dpi = _resolve_render_options(dpi, auto_upscale, max_upscale_dpi)
    effective = _geometric_dpi(page_size, dpi, auto_upscale, max_upscale_dpi)
    return _clamp_effective_dpi(dpi, effective, bitmap_only_max_dpi, max(page_size), max_width_or_height)


def _clamp_effective_dpi(base_dpi, effective_dpi, bitmap_only_max_dpi, long_side, max_edge) -> float:
    """将几何 DPI 限制到源图的可用精度，再统一换算并限制输出长边。"""
    if bitmap_only_max_dpi is not None and math.isfinite(bitmap_only_max_dpi) and bitmap_only_max_dpi >= 0:
        effective_dpi = min(effective_dpi, max(base_dpi, bitmap_only_max_dpi))
    return clamp_render_scale_to_max_edge(effective_dpi / 72.0, long_side, max_edge)


def _image_native_dpi(obj, page_raw, parent_matrix) -> float | None:
    """从图像元数据或 Form 叠加后的物理尺寸还原有效像素密度。"""
    meta = raw.FPDF_IMAGEOBJ_METADATA()
    if not raw.FPDFImageObj_GetImageMetadata(obj, page_raw, ctypes.byref(meta)) or not meta.width or not meta.height:
        return None
    if parent_matrix == _IDENTITY and all(math.isfinite(v) and v > 0 for v in (meta.horizontal_dpi, meta.vertical_dpi)):
        return max(meta.horizontal_dpi, meta.vertical_dpi)
    local = _get_raw_object_matrix(obj)
    if local is None:
        return None
    a, b, c, d, _, _ = _multiply_pdf_matrices(local, parent_matrix)
    w_pt, h_pt = math.hypot(a, b), math.hypot(c, d)
    if not all(math.isfinite(v) and v > 1e-6 for v in (w_pt, h_pt)):
        return None
    return max(meta.width * 72.0 / w_pt, meta.height * 72.0 / h_pt)


def _resolve_bitmap_only_max_dpi(page: PdfPage, *, max_depth: int = 15, max_objects: int = 256) -> float | None:
    """在调用方 PDFium 锁内检查纯位图页；遇到可见矢量或无法判定时保留几何放大。"""
    page_raw = getattr(page, "raw", None)
    if not page_raw:
        return None
    stack = [(page_raw, False, _IDENTITY, 0)]
    visited = painted_paths = 0
    image_dpis = []
    try:
        while stack:
            container, is_form, parent, depth = stack.pop()
            count = raw.FPDFFormObj_CountObjects(container) if is_form else raw.FPDFPage_CountObjects(container)
            visited += count
            if count < 0 or visited > max_objects or depth > max_depth:
                return None
            get_object = raw.FPDFFormObj_GetObject if is_form else raw.FPDFPage_GetObject
            for index in range(count):
                obj = get_object(container, index)
                if not obj:
                    return None
                kind = raw.FPDFPageObj_GetType(obj)
                if kind == raw.FPDF_PAGEOBJ_TEXT:
                    if raw.FPDFTextObj_GetTextRenderMode(obj) != raw.FPDF_TEXTRENDERMODE_INVISIBLE:
                        return None
                elif kind == raw.FPDF_PAGEOBJ_PATH:
                    fill, stroke = ctypes.c_int(), ctypes.c_int()
                    if not raw.FPDFPath_GetDrawMode(obj, ctypes.byref(fill), ctypes.byref(stroke)):
                        return None
                    if fill.value or stroke.value:
                        painted_paths += 1
                        if painted_paths > 1 or not 0 <= raw.FPDFPath_CountSegments(obj) <= 5:
                            return None
                elif kind == raw.FPDF_PAGEOBJ_FORM:
                    local = _get_raw_object_matrix(obj)
                    if local is None:
                        return None
                    stack.append((obj, True, _multiply_pdf_matrices(local, parent), depth + 1))
                elif kind == raw.FPDF_PAGEOBJ_IMAGE:
                    native_dpi = _image_native_dpi(obj, page_raw, parent)
                    if native_dpi is None:
                        return None
                    image_dpis.append(native_dpi)
                else:
                    return None
    except Exception:
        return None
    return max(image_dpis, default=None)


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
        effective = _geometric_dpi(size, dpi, auto_upscale, max_upscale_dpi)
        native_dpi = _resolve_bitmap_only_max_dpi(page) if effective > dpi else None
    return _clamp_effective_dpi(dpi, effective, native_dpi, max(size), max_width_or_height)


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
