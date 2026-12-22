"""显式拆分 PDF 中的长页并记录各切片的原页坐标，原生解析与 OCR 路由仍由调用方决定。"""

from __future__ import annotations

from bisect import bisect_left, bisect_right
from contextlib import ExitStack, closing, contextmanager
from dataclasses import asdict, dataclass, replace
import hashlib
from io import BytesIO
import math
from statistics import median
from typing import TYPE_CHECKING, Literal

import pypdfium2
from pypdf import PdfReader, PdfWriter
from pypdf.errors import PdfReadError
from pypdf.generic import NameObject

from ._single_image_pdf import _entry

from .image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    ImagePaginationPlan,
    PaginationDiagnostic,
    _FOLD_PAGE_KEY,
    _MAX_MONOLITHIC_PIXELS,
    _PdfGridOptions,
    _add_rgb_page,
    _prepare_image_pdf,
    _plan_rgb_array,
)

if TYPE_CHECKING:
    from .pdf import PDFDocument

_MAX_PDF_BYTES = 256 * 1024 * 1024
_MAX_NATIVE_ITEMS = 100_000
_PYPDF_STRUCTURE_ERRORS = (PdfReadError, UnicodeDecodeError, KeyError, IndexError, TypeError, AttributeError)


class _UnreadablePdfStructure(Exception):
    """标记已通过 PDFium 检查、但严格解析无法安全分页的原件。"""


@contextmanager
def _pypdf_structure():
    """仅在读取或克隆 PDF 对象时，将严格解析失败标记为原件结构问题。"""
    try:
        yield
    except _PYPDF_STRUCTURE_ERRORS as exc:
        raise _UnreadablePdfStructure from exc


@dataclass(frozen=True)
class PagePaginationMapping:
    """记录派生页对应的源页、视觉纵向点区间和切分策略。"""

    output_page_index: int
    source_page_index: int
    slice_index: int
    source_y_range_pt: tuple[float, float]
    strategy: Literal["passthrough", "extract_image", "vector_split", "render_page"]


@dataclass(frozen=True)
class PreparedLongPagePdf:
    """记录派生 PDF、原件身份、分析图和视觉坐标映射；未分页时返回原件字节。"""

    status: Literal["prepared", "not_applicable"]
    pdf_bytes: bytes
    source_pdf_sha256: str
    strategy: Literal["extract_image", "vector_split", "render_page", "mixed"] | None = None
    plan: ImagePaginationPlan | None = None
    source_image_bytes: bytes | None = None
    source_page_size_pt: tuple[float, float] | None = None
    render_scale: float | None = None
    protected_ranges: tuple[tuple[int, int], ...] = ()
    reason: str | None = None
    page_mappings: tuple[PagePaginationMapping, ...] = ()
    source_page_count: int | None = None
    output_page_count: int | None = None
    vector_fallback_reason: str | None = None


def _preflight(reader):
    """检查不适合独立派生的文档级结构；页框与用户单位按长页单独判断。"""
    from ._vector_pdf import _is_null

    if reader.is_encrypted:
        return "encrypted_pdf"
    for key in ("/AcroForm", "/Perms"):
        if not _is_null(_entry(reader.root_object, key)):
            return "document_layers_or_forms"
    return None


def _render_geometry(
    size: tuple[float, float], options: ImagePaginationOptions, max_width: int, *, whole_page: bool = True
) -> tuple[float, int, int]:
    """按 DPI 和宽度上限确定设备尺寸；分配整页时同时核对像素预算。"""
    width, height = size
    if not all(math.isfinite(value) and value > 0 for value in size):
        raise ValueError("Invalid PDF page dimensions")
    scale = min(options.dpi / 72, max_width / width)
    scaled = width * scale, height * scale
    if not all(math.isfinite(value) for value in scaled):
        raise ImagePaginationLimitError("PDF raster dimensions overflow")
    pixels = math.ceil(scaled[0]), math.ceil(scaled[1])
    if max(pixels) > 2**31 - 1 or (
        whole_page and pixels[0] * pixels[1] > min(options.max_source_pixels, _MAX_MONOLITHIC_PIXELS)
    ):
        raise ImagePaginationLimitError("PDF raster exceeds max_source_pixels")
    return scale, *pixels


def _heading_boxes(chars: list) -> list[tuple[float, float, float, float]]:
    """明显大于正文的标题绑定相邻下一行；连续标题行逐段连接，避免孤立在页尾。"""
    from .pdf import get_lines_from_chars

    sizes = [float(char["font"]["size"]) for char in chars if char["char"].strip() and char["font"]["size"] > 0]
    if not sizes:
        return []
    body_size = median(sizes)
    lines = sorted(get_lines_from_chars(chars), key=lambda line: (line["bbox"][1], line["bbox"][0]))
    result = []
    tops = [line["bbox"][1] for line in lines]
    for line in lines:
        fonts = [float(span["font"]["size"]) for span in line["spans"] if span["text"].strip()]
        if not fonts or median(fonts) < body_size * 1.1:
            continue
        a = line["bbox"]
        for i in range(bisect_left(tops, a[3]), bisect_right(tops, a[3] + median(fonts) * 3)):
            b = lines[i]["bbox"]
            if b[1] > a[1] and (min(a[2], b[2]) > max(a[0], b[0]) or abs(a[0] - b[0]) <= body_size * 4):
                result.append((min(a[0], b[0]), a[1], max(a[2], b[2]), max(a[3], b[3])))
                break
    return result


def _native_protection(
    document,
    page_index: int,
    scale: float,
    width: int,
    height: int,
    max_image_protect_height_pt: float,
    *,
    include_stage_guards=False,
):
    """返回共同禁切区间，规划时另取常规字符护边。"""
    from .pdf.native_coordinates import _normalize_pdf_page_bbox
    from .pdf.native_objects import _extract_page_image_bboxes

    # 在既有提取器物化字符及路径前检查计数和 Form 深度，不能静默跳过深层对象。
    if document.page_char_count(page_index) > _MAX_NATIVE_ITEMS:
        raise ImagePaginationLimitError("PDF native character budget exceeded")
    with document._open_page(page_index) as page:
        import pypdfium2.raw as raw

        for index, obj in enumerate(page.get_objects(max_depth=16)):
            if index >= _MAX_NATIVE_ITEMS or (obj.type == raw.FPDF_PAGEOBJ_FORM and obj.level >= 14):
                raise ImagePaginationLimitError("PDF native object/depth budget exceeded")
        images = _extract_page_image_bboxes(page, _normalize_pdf_page_bbox(page.get_bbox()), page.get_rotation())
    geometry = document.get_page_chars_with_geometry(page_index)
    chars = [char for char in geometry.chars if char.get("text_render_mode") != 3]
    char_boxes = sorted(
        (geometry.loose_bboxes.get(char["char_idx"], tuple(char["bbox"])) for char in chars if char["char"].strip()),
        key=lambda box: box[1],
    )
    char_tops = [box[1] for box in char_boxes]
    boxes = _heading_boxes(chars)
    page_width, page_height = document.page_size(page_index)
    tiled = set()
    if len(chars) < 10 and len(images) >= 2:
        wide = sorted((box for box in images if box[2] - box[0] >= page_width * 0.90), key=lambda box: (box[1], box[3]))
        spans = [(max(0.0, top), min(page_height, bottom)) for _, top, _, bottom in wide]
        threshold = page_height * 0.85
        gaps = [a - prev_b for (_, prev_b), (a, _) in zip(spans, spans[1:])]
        # 只接受首尾相接的扫描条，覆盖长度扣除接缝重叠，也不计入空隙。
        if (
            len(spans) >= 2
            and all(0 < b - a < threshold for a, b in spans)
            and all(abs(gap) <= 2.0 for gap in gaps)
            and spans[-1][1] - spans[0][0] - sum(max(0.0, gap) for gap in gaps) >= threshold
        ):
            tiled.update(wide)
    # 超高位图可能是一整篇文章，交给像素规划区分行隙和插图。
    boxes.extend(box for box in images if box not in tiled and box[3] - box[1] <= max_image_protect_height_pt)
    for path in document.get_page_path_infos(page_index):
        if not (path.fill_visible or path.stroke_visible):
            continue
        x0, y0, x1, y1 = path.bbox
        # 贯穿页面的背景和细竖装饰不应把整页锁死，字形、公式和局部图形仍受保护。
        if x1 - x0 >= page_width * 0.95 and y1 - y0 >= page_height * 0.95:
            continue
        at_page_edge = x0 <= 4 or x1 >= page_width - 4
        if x1 - x0 <= 2 and (y1 - y0 > page_width * 3 or (at_page_edge and y1 - y0 > 100)):
            continue
        if y1 - y0 > page_width * 0.5 or (x1 - x0 >= page_width * 0.35 and y1 - y0 > 40):
            enclosed = 0
            for i in range(bisect_left(char_tops, y0), bisect_left(char_tops, y1)):
                left, _, right, bottom = char_boxes[i]
                if x0 <= left and right <= x1 and bottom <= y1:
                    enclosed += 1
                    if enclosed == 3:
                        break
            if enclosed == 3:
                continue
        boxes.append(path.bbox)

    def pixel_ranges(group, guard):
        """对可见对象向外取整；原生字符松框已包含上下伸部。"""
        ranges = []
        for x0, y0, x1, y1 in group:
            if not all(math.isfinite(value) for value in (x0, y0, x1, y1)):
                raise ValueError("Invalid native PDF object geometry")
            if x1 <= 0 or x0 * scale >= width or y1 <= 0 or y0 * scale >= height:
                continue
            a, b = max(0, math.floor(y0 * scale) - guard), min(height, math.ceil(y1 * scale) + guard)
            if a < b:
                ranges.append((a, b))
        return ranges

    hard = _merge_protection(pixel_ranges(char_boxes, 0) + pixel_ranges(boxes, 1))
    if not include_stage_guards:
        return hard
    padded = _merge_protection(pixel_ranges(char_boxes, 1))
    return hard, (padded, ())


def _merge_protection(ranges):
    """只合并相交区间，相接的两个字符框仍可在共用端点切开。"""
    merged: list[tuple[int, int]] = []
    for a, b in sorted(ranges):
        if merged and a < merged[-1][1]:
            merged[-1] = (merged[-1][0], max(b, merged[-1][1]))
        else:
            merged.append((a, b))
    if len(merged) > _MAX_NATIVE_ITEMS:
        raise ImagePaginationLimitError("PDF native protection budget exceeded")
    return tuple(merged)


def _render_rgb_strips(width, height, render_strip):
    """每次最多渲染 4096 行正文和两侧各两行护边，只把正文复制到输出。"""
    import numpy as np

    canvas = np.empty((height, width, 3), dtype=np.uint8)
    for start in range(0, height, 4096):
        stop = min(height, start + 4096)
        top, bottom = max(0, start - 2), min(height, stop + 2)
        with render_strip(top, bottom) as bitmap:
            with bitmap.to_pil() as rendered, rendered.convert("RGB") as image:
                if image.size != (width, bottom - top):
                    raise ValueError("PDF raster geometry differs from preflight")
                canvas[start:stop] = np.asarray(image)[start - top : stop - top]
    return canvas


def _render_rgb_array(page, scale: float, width: int, height: int):
    """按 PDFium 的整页像素网格渲染分析图或可回放的完整源图。"""

    def render_strip(top, bottom):
        """裁剪量向零偏移一浮点步，避免 PDFium 向上取整时多裁一行。"""
        crop = (0, math.nextafter((height - bottom) / scale, 0), 0, math.nextafter(top / scale, 0))
        return closing(page.render(scale=scale, crop=crop, draw_annots=True))

    return _render_rgb_strips(width, height, render_strip)


def _render_rgb_slice(page, scale, width, top_pt, bottom_pt, page_height, *, max_slice_pixels):
    """把切片的精确点区间映射到独立像素网格，避免相邻切点各自取整导致漏行。"""
    import pypdfium2 as pdfium
    import pypdfium2.raw as raw

    height = max(1, round((bottom_pt - top_pt) * scale))
    if width * height > max_slice_pixels or max(width, height) > 2**31 - 1:
        raise ImagePaginationLimitError("PDF raster exceeds max_source_pixels")
    # 矩阵接口使用转正后的可见页；物理页框与 PDFium 渲染尺寸可能有浮点差异。
    sx = width / page.get_width()
    sy = height / (bottom_pt - top_pt)
    device_sy = sy * page_height / page.get_height()

    @contextmanager
    def render_strip(top, bottom):
        """按同一切片矩阵渲染各条带，纵向平移只改变当前条带的原点。"""
        with closing(pdfium.PdfBitmap.new_native(width, bottom - top, raw.FPDFBitmap_BGR)) as bitmap:
            bitmap.fill_rect((255, 255, 255, 255), 0, 0, width, bottom - top)
            matrix = raw.FS_MATRIX(sx, 0, 0, device_sy, 0, -top_pt * sy - top)
            raw.FPDF_RenderPageBitmapWithMatrix(bitmap, page, matrix, raw.FS_RECTF(0, 0, width, bottom - top), raw.FPDF_ANNOT)
            if page.formenv:
                # 矩阵接口只绘制页面；表单控件按相同的设备原点和尺寸叠加。
                raw.FPDF_FFLDraw(
                    page.formenv,
                    bitmap,
                    page,
                    0,
                    round(-top_pt * sy) - top,
                    width,
                    round(page.get_height() * device_sy),
                    0,
                    raw.FPDF_ANNOT,
                )
            yield bitmap

    return _render_rgb_strips(width, height, render_strip)


def _render_page_image(page, scale: float, width: int, height: int) -> bytes:
    """保留栅格路径的无损 PNG，供外部按冻结计划重放。"""
    from PIL import Image

    with Image.fromarray(_render_rgb_array(page, scale, width, height)) as image, BytesIO() as encoded:
        image.save(encoded, format="PNG")
        return encoded.getvalue()


def _point_cuts(plan, height, scale):
    """把分析图半开区间还原为原页视觉点坐标，末端使用精确可见页高。"""
    return (0.0, *(cut / scale for cut in plan.cuts[1:-1]), height)


def _image_protection_height(width_pt, options):
    """按原页宽度和目标高宽比区分普通插图与超长图像。"""
    return width_pt * options.target_aspect_ratio * 1.5


def _plan_rendered_page(document, index, geometry, options, identity, version):
    """在分析分辨率核验原生禁区并规划切点，返回前释放整页像素。"""
    scale, width, height = geometry
    upper = _image_protection_height(document.page_size(index)[0], options)
    protected, stage_guards = _native_protection(document, index, scale, width, height, upper, include_stage_guards=True)
    with document._open_page(index) as page:
        rgb = _render_rgb_array(page, scale, width, height)
    plan = _plan_rgb_array(
        rgb,
        width,
        height,
        options=options,
        protected_ranges=protected,
        stage_guards=stage_guards,
        source_sha256=identity,
        algorithm_version=version,
    )
    del rgb
    return plan, protected


def _stitched_plan(cuts, render_size, max_width, options, identity):
    """按输出分辨率核验每个接缝切片，在预算内的虚拟网格上记录原页边界。"""
    if not cuts:
        return None
    w, h = render_size
    output_scale = options.dpi / 72
    output_width = math.ceil(w * output_scale)
    pixel_budget = min(options.max_source_pixels, _MAX_MONOLITHIC_PIXELS)
    cap = options.max_page_height_px
    for a, b in zip(cuts, cuts[1:]):
        slice_height = math.ceil((b - a) * output_scale)
        if output_width * slice_height > pixel_budget or (cap is not None and slice_height > cap):
            return None
    scale = min(output_scale, min(768, max_width) / w)
    width, height = math.ceil(w * scale), math.ceil(h * scale)
    if width * height > pixel_budget:
        # 先确定整数网格宽度，再按剩余像素限制高度，避免向上取整后超限。
        grid_width = max(64, math.floor(math.sqrt(pixel_budget * (w / h))))
        scale = min(scale, grid_width / w, (pixel_budget // grid_width) / h)
        width, height = math.ceil(w * scale), math.ceil(h * scale)
        if width * height > pixel_budget:
            scale = math.nextafter(scale, 0.0)
            width, height = math.ceil(w * scale), math.ceil(h * scale)
        if width < 64 or height < len(cuts):
            return None
    pixel_cuts = (0, *(round(y * scale) for y in cuts[1:-1]), height)
    if any(a >= b for a, b in zip(pixel_cuts, pixel_cuts[1:])):
        return None
    grid_options = _PdfGridOptions.at_scale(replace(options, encoding="lossless"), scale, output_scale)
    if cap is not None and any(b - a > grid_options.max_page_height_px for a, b in zip(pixel_cuts, pixel_cuts[1:])):
        return None
    return ImagePaginationPlan(
        source_sha256=identity,
        normalized_sha256=identity,
        source_mode="PDF",
        width_px=width,
        height_px=height,
        cuts=pixel_cuts,
        options=grid_options,
        status="partitioned",
        algorithm_version="pdf-vector-pagination-v1",
        diagnostics=(PaginationDiagnostic("stitched_form_pages", "按拼接的原始页面边界分页"),),
    )


def _prepare_long_page(
    reader, document, index, render_size, pdf_bytes, identity, pagination, max_width, native_strategy, *, letterboxed=False
):
    """逐页尝试提图和经自检的矢量切片，按调用方策略处理不适用的矢量内容。"""
    from ._single_image_pdf import _MalformedSingleImagePdf, _NotApplicable, _prepare_page
    from ._vector_pdf import (
        SourceStructureError,
        VectorUnsupported,
        _dict,
        build_slices,
        check_resources,
        check_stream_budgets,
        copy_metadata,
        detect_stitched_form_cuts,
        document_vector_issue,
        verify_slices,
    )

    def finish(strategy, plan, payload, cuts, *, image=None, scale=None, protected=(), fallback=None):
        """把一次单页规划封装为结果，仅为实际拆出的页生成映射。"""
        split = plan.page_count > 1
        mappings = (
            tuple(PagePaginationMapping(i, index, i, (a, b), strategy) for i, (a, b) in enumerate(zip(cuts, cuts[1:])))
            if split
            else ()
        )
        return PreparedLongPagePdf(
            "prepared" if split else "not_applicable",
            payload if split else pdf_bytes,
            identity,
            strategy=strategy,
            plan=plan,
            source_image_bytes=image,
            source_page_size_pt=size,
            render_scale=scale,
            protected_ranges=protected,
            reason=None if split else "no_safe_partition",
            page_mappings=mappings,
            vector_fallback_reason=fallback,
        )

    def vector_source_call(operation, *args):
        """只对矢量内容解释或写入失败回退，严格读取错误和预算错误继续上抛。"""
        try:
            return operation(*args)
        except (VectorUnsupported, _NotApplicable, _UnreadablePdfStructure, ImagePaginationLimitError, MemoryError):
            raise
        except (SourceStructureError, PdfReadError, UnicodeDecodeError) as exc:
            raise _UnreadablePdfStructure from exc
        except Exception as exc:
            raise _NotApplicable(f"vector_processing_error: {exc}") from exc

    with _pypdf_structure():
        source = reader.pages[index]
        probe_image = (
            native_strategy != "raster"
            and document_vector_issue(reader) is None
            and _dict(_dict(source, "/Resources"), "/XObject")
        )
    direct = None
    if probe_image:
        try:
            direct = _prepare_page(
                reader, source, pdf_bytes, identity, pagination, probe_drawing=True, allow_letterboxed=letterboxed
            )
        except (_MalformedSingleImagePdf, PdfReadError, UnicodeDecodeError) as exc:
            raise _UnreadablePdfStructure from exc
    if direct is not None and direct.plan is not None and (not letterboxed or direct.plan.page_count > 1):
        size = document.page_size(index)
        if letterboxed:
            from .pdf.native_coordinates import _transform_drawing_point

            a, _, _, d, e, f = direct.source_matrix
            with _pypdf_structure():
                rotation = _entry(source, "/Rotate", 0)
                box = source.mediabox
            ys = [_transform_drawing_point(point, box, rotation)[1] for point in ((e, f), (e + a, f + d))]
            top, bottom = max(0.0, min(ys)), min(size[1], max(ys))
            cuts = tuple(top + (bottom - top) * y / direct.plan.height_px for y in direct.plan.cuts)
        else:
            cuts = _point_cuts(direct.plan, size[1], direct.plan.height_px / size[1])
        return finish("extract_image", direct.plan, direct.pdf_bytes, cuts, image=direct.source_image_bytes)

    if letterboxed:
        return PreparedLongPagePdf("not_applicable", pdf_bytes, identity, reason="not_long", source_page_size_pt=render_size)

    fallback = None
    try:
        if native_strategy == "raster":
            check_stream_budgets(source)
        else:
            operations = check_resources(source, reader)
    except _PYPDF_STRUCTURE_ERRORS as exc:
        raise _UnreadablePdfStructure from exc
    except _NotApplicable as exc:
        # 无法计量的内容编码保留原页，只有完成流数和字节核验后才可渲染。
        return PreparedLongPagePdf(
            "not_applicable",
            pdf_bytes,
            identity,
            source_page_size_pt=render_size,
            reason="vector_split_unsupported" if native_strategy == "vector" else "content_preflight_unsupported",
            vector_fallback_reason=str(exc),
        )
    except VectorUnsupported as exc:
        fallback = str(exc)
    # 预算核验完成后才打开 PDFium 页面；原页框点坐标和渲染器像素网格分别保留。
    size = document.page_size(index)
    if native_strategy != "raster" and fallback is None:
        try:
            cuts = None
            try:
                cuts = vector_source_call(detect_stitched_form_cuts, source, reader, operations, pagination)
                plan = _stitched_plan(cuts, render_size, max_width, pagination, identity)
                if plan is not None:
                    payload = vector_source_call(build_slices, source, reader, cuts, operations)
                    verify_slices(document, index, payload, cuts, size[0], stitched=True)
                    return finish("vector_split", plan, payload, cuts, scale=plan.options.dpi / 72)
            except VectorUnsupported:
                # 原页边界候选验证失败时，用独立的像素证据重新选择切点。
                pass
            geometry = _render_geometry(render_size, pagination, min(768, max_width))
            scale = geometry[0]
            cap_scale = pagination.dpi / 72 if cuts else scale
            plan, protected = _plan_rendered_page(
                document,
                index,
                geometry,
                _PdfGridOptions.at_scale(replace(pagination, encoding="lossless"), scale, cap_scale),
                identity,
                "pdf-vector-pagination-v1",
            )
            cuts = _point_cuts(plan, size[1], scale)
            payload = pdf_bytes
            if plan.page_count > 1:
                payload = vector_source_call(build_slices, source, reader, cuts, operations)
                verify_slices(document, index, payload, cuts, size[0])
            return finish("vector_split", plan, payload, cuts, scale=scale, protected=protected)
        except (VectorUnsupported, _NotApplicable) as exc:
            fallback = str(exc)
        except pypdfium2.PdfiumError as exc:
            fallback = f"vector_processing_error: {exc}"
    if native_strategy == "vector":
        return PreparedLongPagePdf(
            "not_applicable",
            pdf_bytes,
            identity,
            reason="vector_split_unsupported",
            source_page_size_pt=size,
            vector_fallback_reason=fallback,
        )
    scale, width, height = _render_geometry(render_size, pagination, max_width, whole_page=False)
    pixel_budget = min(pagination.max_source_pixels, _MAX_MONOLITHIC_PIXELS)
    if width * height > pixel_budget:
        geometry = _render_geometry(render_size, pagination, min(768, max_width))
        plan_scale = geometry[0]
        pixel_cap = max(1, pixel_budget // width)
        out_cap = pixel_cap if pagination.max_page_height_px is None else min(pagination.max_page_height_px, pixel_cap)
        output_options = _PdfGridOptions(**(asdict(pagination) | {"max_page_height_px": out_cap}))
        plan, protected = _plan_rendered_page(
            document,
            index,
            geometry,
            _PdfGridOptions.at_scale(output_options, plan_scale, scale),
            identity,
            "pdf-raster-pagination-v1",
        )
        cuts = _point_cuts(plan, size[1], plan_scale)
        payload = pdf_bytes
        if plan.page_count > 1:
            with document._open_page(index) as page, PdfWriter() as writer, BytesIO() as output:
                with _pypdf_structure():
                    copy_metadata(reader, writer)
                for top, bottom in zip(cuts, cuts[1:]):
                    rgb = _render_rgb_slice(
                        page,
                        scale,
                        width,
                        top,
                        bottom,
                        size[1],
                        max_slice_pixels=pixel_budget,
                    )
                    _add_rgb_page(writer, rgb, (width, rgb.shape[0]), (size[0], bottom - top), plan.pixel_encoding)
                    del rgb
                writer.write(output)
                payload = output.getvalue()
        return finish("render_page", plan, payload, cuts, scale=plan_scale, protected=protected, fallback=fallback)

    upper = _image_protection_height(size[0], pagination)
    protected, stage_guards = _native_protection(document, index, scale, width, height, upper, include_stage_guards=True)
    with document._open_page(index) as page:
        image = _render_page_image(page, scale, width, height)
    rendered = _prepare_image_pdf(
        image, pagination=replace(pagination, dpi=scale * 72), protected_ranges=protected, stage_guards=stage_guards
    )
    cuts = _point_cuts(rendered.plan, size[1], scale)
    return finish(
        "render_page", rendered.plan, rendered.pdf_bytes, cuts, image=image, scale=scale, protected=protected, fallback=fallback
    )


@dataclass(frozen=True)
class _PaginationCandidates:
    """保存预检读取的文档与候选页，供分页阶段在同一文档生命周期内使用。"""

    base: PreparedLongPagePdf
    document: PDFDocument
    reader: PdfReader
    sizes: list[tuple[float, float]]
    long_pages: set[int]
    letterboxed: set[int]


def _preflight_long_page_pdf(
    stack: ExitStack,
    pdf_bytes: bytes,
    pagination: ImagePaginationOptions,
    native_strategy: Literal["auto", "vector", "raster"],
    render_max_width: int = 1440,
) -> PreparedLongPagePdf | _PaginationCandidates:
    """检查文档和页树，将可分页原件的打开状态交由调用方管理。"""
    from ._single_image_pdf import _long_image_dimensions
    from ._vector_pdf import SourceStructureError, _dict
    from .pdf import PDFDocument
    from .pdf.pdfium import pdfium_guard

    if not isinstance(pagination, ImagePaginationOptions):
        raise TypeError("pagination must be ImagePaginationOptions")
    if type(render_max_width) is not int or render_max_width < 64:
        raise ValueError("render_max_width must be an integer of at least 64")
    if native_strategy not in ("auto", "vector", "raster"):
        raise ValueError("native_strategy must be auto, vector or raster")
    header_offset = pdf_bytes.find(b"%PDF-", 0, 1024 + len(b"%PDF-")) if isinstance(pdf_bytes, bytes) else -1
    if header_offset < 0:
        raise ValueError("Expected PDF bytes")
    identity = hashlib.sha256(pdf_bytes).hexdigest()
    base = PreparedLongPagePdf("not_applicable", pdf_bytes, identity)
    if pagination.mode == "none":
        return replace(base, reason="disabled")
    document = stack.enter_context(PDFDocument(pdf_bytes))
    try:
        with pdfium_guard():
            count = document.page_count
            sizes = [document._pdf_doc.get_page_size(i) for i in range(count)]
            encrypted = pypdfium2.raw.FPDF_GetSecurityHandlerRevision(document._pdf_doc) >= 0
    except pypdfium2.PdfiumError as exc:
        if exc.err_code == pypdfium2.raw.FPDF_ERR_PASSWORD:
            return replace(base, reason="encrypted_pdf")
        raise ValueError("Malformed long-page PDF input") from exc
    if not all(math.isfinite(v) and v > 0 for size in sizes for v in size):
        raise ValueError("Invalid PDF page dimensions")
    base = replace(base, source_page_count=count, output_page_count=count, source_page_size_pt=sizes[0] if count == 1 else None)
    if encrypted:
        return replace(base, reason="encrypted_pdf")
    long_pages = {i for i, (w, h) in enumerate(sizes) if h > w * pagination.target_aspect_ratio * 1.5}
    if len(pdf_bytes) > _MAX_PDF_BYTES:
        if not long_pages:
            return replace(base, reason="not_long")
        raise ImagePaginationLimitError("PDF input exceeds adaptation byte budget")
    if header_offset > 0:
        if count < 1:
            raise ValueError("Malformed long-page PDF input")
        return replace(base, reason="unreadable_pdf_structure")
    try:
        with _pypdf_structure():
            try:
                stream = stack.enter_context(BytesIO(pdf_bytes))
                reader = stack.enter_context(PdfReader(stream, strict=True))
            except ValueError as exc:
                raise _UnreadablePdfStructure from exc
            reason = _preflight(reader)
            if reason:
                return replace(base, reason=reason)
            if (native_strategy != "raster" or long_pages) and len(reader.pages) != count:
                raise _UnreadablePdfStructure("Page count differs from PDFium")
            # WebUI 预览和选页会重新提交折面 PDF；已按横向切分的页不再进入任何纵向规划。
            long_pages = {i for i in long_pages if _entry(reader.pages[i], _FOLD_PAGE_KEY) != 1}
            letterboxed = set()
            if native_strategy != "raster":
                for i, page in enumerate(reader.pages):
                    if i in long_pages or _entry(page, _FOLD_PAGE_KEY) == 1 or _entry(page, "/UserUnit", 1) != 1:
                        continue
                    objects = _dict(_dict(page, "/Resources"), "/XObject")
                    if len(objects) == 1:
                        obj = next(iter(objects.values())).get_object()
                        if (
                            isinstance(obj, dict)
                            and _entry(obj, "/Subtype") == "/Image"
                            and _long_image_dimensions(obj, _entry(page, "/Rotate", 0), pagination)
                        ):
                            letterboxed.add(i)
            if not long_pages and not letterboxed:
                return replace(base, reason="not_long")
            if any(_entry(reader.pages[i], "/UserUnit", 1) != 1 for i in long_pages):
                return replace(base, reason="unsupported_user_unit")
            for i in long_pages:
                _dict(reader.pages[i], "/Resources")
    except (_UnreadablePdfStructure, SourceStructureError) as exc:
        if count < 1:
            raise ValueError("Malformed long-page PDF input") from exc
        return replace(base, reason="unreadable_pdf_structure")
    return _PaginationCandidates(base, document, reader, sizes, long_pages, letterboxed)


def preflight_long_page_pdf(
    pdf_bytes: bytes,
    *,
    pagination: ImagePaginationOptions,
    native_strategy: Literal["auto", "vector", "raster"] = "auto",
) -> PreparedLongPagePdf | None:
    """仅检查文档和页树；需继续分析候选页时返回 None，否则返回原件及原因。"""
    with ExitStack() as stack:
        result = _preflight_long_page_pdf(stack, pdf_bytes, pagination, native_strategy)
        return result if isinstance(result, PreparedLongPagePdf) else None


def prepare_long_page_pdf(
    pdf_bytes: bytes,
    *,
    pagination: ImagePaginationOptions,
    render_max_width: int = 1440,
    native_strategy: Literal["auto", "vector", "raster"] = "auto",
) -> PreparedLongPagePdf:
    """原位拆分超长页，按输出顺序记录来源；普通文档和严格矢量模式失败时返回原件。"""
    from ._vector_pdf import SourceStructureError, _dict, _is_null, clone_resources, copy_metadata

    with ExitStack() as stack:
        result = _preflight_long_page_pdf(stack, pdf_bytes, pagination, native_strategy, render_max_width)
        if isinstance(result, PreparedLongPagePdf):
            return result
        base, reader, sizes = result.base, result.reader, result.sizes
        count = len(sizes)
        try:
            mappings = []
            strategies = set()
            reasons = []
            with PdfWriter() as writer:
                with _pypdf_structure():
                    writer.pdf_header = max(writer.pdf_header, reader.pdf_header)
                    copy_metadata(reader, writer)
                for i, (_, height) in enumerate(sizes):
                    if i in result.long_pages or i in result.letterboxed:
                        part = _prepare_long_page(
                            reader,
                            result.document,
                            i,
                            sizes[i],
                            pdf_bytes,
                            base.source_pdf_sha256,
                            pagination,
                            render_max_width,
                            native_strategy,
                            letterboxed=i in result.letterboxed,
                        )
                        if count == 1:
                            return replace(part, source_page_count=1, output_page_count=len(part.page_mappings) or 1)
                        if part.vector_fallback_reason:
                            reasons.append(f"page {i}: {part.vector_fallback_reason}")
                        if part.reason in ("vector_split_unsupported", "content_preflight_unsupported"):
                            return replace(base, reason=part.reason, vector_fallback_reason="; ".join(reasons))
                        if part.status == "prepared":
                            if len(mappings) + len(part.page_mappings) + count - i - 1 > pagination.max_pages:
                                raise ImagePaginationLimitError("Combined PDF exceeds max_pages")
                            strategies.add(part.strategy)
                            # 有提升的子 Form 时保留核验过的资源；其余矢量页从原件共用字体和图像。
                            with _pypdf_structure():
                                pages = PdfReader(BytesIO(part.pdf_bytes)).pages
                                resources = None
                                if part.strategy == "vector_split":
                                    original = _dict(reader.pages[i], "/Resources")
                                    generated = _dict(pages[0], "/Resources")
                                    if _dict(original, "/XObject").keys() == _dict(generated, "/XObject").keys():
                                        resources = clone_resources(reader.pages[i], writer)
                                for m, page in zip(part.page_mappings, pages, strict=True):
                                    mappings.append(replace(m, output_page_index=len(mappings)))
                                    if resources is None:
                                        writer.add_page(page)
                                    else:
                                        dest = writer.add_page(page, excluded_keys=("/Resources",))
                                        dest[NameObject("/Resources")] = resources
                            continue
                    with _pypdf_structure():
                        writer.add_page(reader.pages[i])
                        physical_height = height * float(_entry(reader.pages[i], "/UserUnit", 1))
                    mappings.append(PagePaginationMapping(len(mappings), i, 0, (0.0, physical_height), "passthrough"))
                if not strategies:
                    return replace(
                        base,
                        reason="no_safe_partition" if result.long_pages else "not_long",
                        vector_fallback_reason="; ".join(reasons) or None,
                    )
                with BytesIO() as output:
                    with _pypdf_structure():
                        properties = _entry(reader.root_object, "/OCProperties")
                        if not _is_null(properties):
                            writer.root_object[NameObject("/OCProperties")] = properties.clone(writer)
                        writer.write(output)
                    return replace(
                        base,
                        status="prepared",
                        pdf_bytes=output.getvalue(),
                        output_page_count=len(mappings),
                        strategy=strategies.pop() if len(strategies) == 1 else "mixed",
                        page_mappings=tuple(mappings),
                        vector_fallback_reason="; ".join(reasons) or None,
                    )
        except (_UnreadablePdfStructure, SourceStructureError):
            return replace(base, reason="unreadable_pdf_structure")
