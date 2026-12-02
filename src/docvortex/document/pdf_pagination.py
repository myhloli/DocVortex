"""显式拆分 PDF 中的长页并记录各切片的原页坐标，原生解析与 OCR 路由仍由调用方决定。"""

from __future__ import annotations

from bisect import bisect_left, bisect_right
from contextlib import closing
from dataclasses import dataclass, replace
import hashlib
from io import BytesIO
import math
from statistics import median
from typing import Literal

from pypdf import PdfReader, PdfWriter
from pypdf.errors import PdfReadError
from pypdf.generic import NameObject

from ._single_image_pdf import _entry

from .image_pagination import (
    ImagePaginationLimitError,
    ImagePaginationOptions,
    ImagePaginationPlan,
    _prepare_image_pdf,
    _plan_rgb_array,
)

_MAX_PDF_BYTES = 256 * 1024 * 1024
_MAX_NATIVE_ITEMS = 100_000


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
    if reader.is_encrypted:
        return "encrypted_pdf"
    if any(key in reader.trailer["/Root"] for key in ("/AcroForm", "/OCProperties")):
        return "document_layers_or_forms"
    return None


def _render_geometry(size: tuple[float, float], options: ImagePaginationOptions, max_width: int) -> tuple[float, int, int]:
    """按 DPI 和宽度上限确定渲染尺寸，超出像素预算时显式失败，不按长边缩成细条。"""
    width, height = size
    if not all(math.isfinite(value) and value > 0 for value in size):
        raise ValueError("Invalid PDF page dimensions")
    scale = min(options.dpi / 72, max_width / width)
    scaled = width * scale, height * scale
    if not all(math.isfinite(value) for value in scaled):
        raise ImagePaginationLimitError("PDF raster dimensions overflow")
    pixels = math.ceil(scaled[0]), math.ceil(scaled[1])
    if pixels[0] * pixels[1] > options.max_source_pixels or max(pixels) > 2**31 - 1:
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


def _native_protection(document, page_index: int, scale: float, width: int, height: int) -> tuple[tuple[int, int], ...]:
    """使用视觉页坐标保护字符、插图和局部矢量对象，合并为有界的纵向禁切区间。"""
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
    boxes = [geometry.loose_bboxes.get(char["char_idx"], tuple(char["bbox"])) for char in chars if char["char"].strip()]
    char_boxes = sorted(boxes, key=lambda box: box[1])
    char_tops = [box[1] for box in char_boxes]
    boxes.extend(_heading_boxes(chars))
    page_width, page_height = document.page_size(page_index)
    for box in images:
        # 页面级扫描底图由像素算法分析内部内容，局部插图则完整保留其边界及内部留白。
        if box[2] - box[0] >= page_width * 0.95 and box[3] - box[1] >= page_height * 0.95:
            continue
        boxes.append(box)
    for path in document.get_page_path_infos(page_index):
        if not (path.fill_visible or path.stroke_visible):
            continue
        x0, y0, x1, y1 = path.bbox
        # 贯穿页面的背景和细竖装饰不应把整页锁死，字形、公式和局部图形仍受保护。
        if (x1 - x0 >= page_width * 0.95 and y1 - y0 >= page_height * 0.95) or (x1 - x0 <= 2 and y1 - y0 > page_width * 3):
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
    ranges = []
    for x0, y0, x1, y1 in boxes:
        if not all(math.isfinite(value) for value in (x0, y0, x1, y1)):
            raise ValueError("Invalid native PDF object geometry")
        if x1 <= 0 or x0 * scale >= width or y1 <= 0 or y0 * scale >= height:
            continue
        a, b = max(0, math.floor(y0 * scale) - 1), min(height, math.ceil(y1 * scale) + 1)
        if a < b:
            ranges.append((a, b))
    merged: list[tuple[int, int]] = []
    for a, b in sorted(ranges):
        if merged and a < merged[-1][1]:
            merged[-1] = (merged[-1][0], max(b, merged[-1][1]))
        else:
            merged.append((a, b))
    if len(merged) > _MAX_NATIVE_ITEMS:
        raise ImagePaginationLimitError("PDF native protection budget exceeded")
    return tuple(merged)


def _render_rgb_array(page, scale: float, width: int, height: int):
    """以带两像素护边的短条带渲染，规避超长设备坐标导致字形漏画，再无缝拼回整页。"""
    import numpy as np

    canvas = np.empty((height, width, 3), dtype=np.uint8)
    for start in range(0, height, 4096):
        stop = min(height, start + 4096)
        top, bottom = max(0, start - 2), min(height, stop + 2)
        # PDFium 对裁剪值向上取整；向零偏移一浮点步，避免精确像素边界多裁一行。
        crop = (0, math.nextafter((height - bottom) / scale, 0), 0, math.nextafter(top / scale, 0))
        with closing(page.render(scale=scale, crop=crop, draw_annots=True)) as bitmap:
            with bitmap.to_pil() as rendered, rendered.convert("RGB") as image:
                if image.size != (width, bottom - top):
                    raise ValueError("PDF raster geometry differs from preflight")
                canvas[start:stop] = np.asarray(image)[start - top : stop - top]
    return canvas


def _render_page_image(page, scale: float, width: int, height: int) -> bytes:
    """保留栅格路径的无损 PNG，供外部按冻结计划重放。"""
    from PIL import Image

    with Image.fromarray(_render_rgb_array(page, scale, width, height)) as image, BytesIO() as encoded:
        image.save(encoded, format="PNG")
        return encoded.getvalue()


def _point_cuts(plan, height, scale):
    """把分析图半开区间还原为原页视觉点坐标，末端使用精确可见页高。"""
    return (0.0, *(cut / scale for cut in plan.cuts[1:-1]), height)


def _prepare_long_page(reader, document, index, render_size, pdf_bytes, identity, pagination, max_width, native_strategy):
    """逐页尝试提图和经自检的矢量切片，按调用方策略处理不适用的矢量内容。"""
    from ._single_image_pdf import _NotApplicable, _prepare_page
    from ._vector_pdf import VectorUnsupported, build_slices, check_resources, verify_slices

    source = reader.pages[index]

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

    direct = _prepare_page(reader, source, pdf_bytes, identity, pagination, probe_drawing=True)
    if direct.plan is not None:
        size = document.page_size(index)
        cuts = _point_cuts(direct.plan, size[1], direct.plan.height_px / size[1])
        return finish("extract_image", direct.plan, direct.pdf_bytes, cuts, image=direct.source_image_bytes)

    fallback = None
    try:
        operations = check_resources(source, reader)
    except _NotApplicable as exc:
        # 无法计量的内容编码保留原页。只有完成字节及操作预算核验后才可渲染。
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
            scale, width, height = _render_geometry(render_size, pagination, min(768, max_width))
            protected = _native_protection(document, index, scale, width, height)
            with document._open_page(index) as page:
                rgb = _render_rgb_array(page, scale, width, height)
            plan = _plan_rgb_array(
                rgb,
                width,
                height,
                options=replace(pagination, dpi=scale * 72, encoding="lossless"),
                protected_ranges=protected,
                source_sha256=identity,
                algorithm_version="pdf-vector-pagination-v1",
            )
            del rgb
            cuts = _point_cuts(plan, size[1], scale)
            payload = pdf_bytes
            if plan.page_count > 1:
                payload = build_slices(source, reader, cuts, operations)
                verify_slices(document, index, payload, cuts, size[0])
            return finish("vector_split", plan, payload, cuts, scale=scale, protected=protected)
        except (VectorUnsupported, _NotApplicable) as exc:
            fallback = str(exc)
        except (ImagePaginationLimitError, MemoryError):
            raise
        except Exception as exc:
            # 第三方解析、写入或验证失败只否决矢量候选；栅格路径独立核对自身预算。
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
    if native_strategy == "raster":
        fallback = None

    scale, width, height = _render_geometry(render_size, pagination, max_width)
    protected = _native_protection(document, index, scale, width, height)
    with document._open_page(index) as page:
        image = _render_page_image(page, scale, width, height)
    rendered = _prepare_image_pdf(image, pagination=replace(pagination, dpi=scale * 72), protected_ranges=protected)
    cuts = _point_cuts(rendered.plan, size[1], scale)
    return finish(
        "render_page", rendered.plan, rendered.pdf_bytes, cuts, image=image, scale=scale, protected=protected, fallback=fallback
    )


def prepare_long_page_pdf(
    pdf_bytes: bytes,
    *,
    pagination: ImagePaginationOptions,
    render_max_width: int = 1440,
    native_strategy: Literal["auto", "vector", "raster"] = "auto",
) -> PreparedLongPagePdf:
    """原位拆分超长页，按输出顺序记录来源；普通文档和严格矢量模式失败时返回原件。"""
    from ._vector_pdf import clone_resources, copy_metadata
    from .pdf import PDFDocument
    from .pdf.pdfium import pdfium_guard

    if not isinstance(pagination, ImagePaginationOptions):
        raise TypeError("pagination must be ImagePaginationOptions")
    if type(render_max_width) is not int or render_max_width < 64:
        raise ValueError("render_max_width must be an integer of at least 64")
    if native_strategy not in ("auto", "vector", "raster"):
        raise ValueError("native_strategy must be auto, vector or raster")
    if not isinstance(pdf_bytes, bytes) or not pdf_bytes.startswith(b"%PDF-"):
        raise ValueError("Expected PDF bytes")
    identity = hashlib.sha256(pdf_bytes).hexdigest()
    base = PreparedLongPagePdf("not_applicable", pdf_bytes, identity)
    if pagination.mode == "none":
        return replace(base, reason="disabled")
    oversized = len(pdf_bytes) > _MAX_PDF_BYTES
    if not oversized:
        try:
            reader = PdfReader(BytesIO(pdf_bytes), strict=True)
            reason = _preflight(reader)
        except (PdfReadError, KeyError, IndexError, TypeError, AttributeError) as exc:
            raise ValueError("Malformed long-page PDF input") from exc
        if reason:
            return replace(base, reason=reason)
    with PDFDocument(pdf_bytes) as document:
        count = document.page_count
        with pdfium_guard():
            sizes = [document._pdf_doc.get_page_size(i) for i in range(count)]
        if not all(math.isfinite(v) and v > 0 for size in sizes for v in size):
            raise ValueError("Invalid PDF page dimensions")
        base = replace(
            base, source_page_count=count, output_page_count=count, source_page_size_pt=sizes[0] if count == 1 else None
        )
        long_pages = {i for i, (w, h) in enumerate(sizes) if h > w * pagination.target_aspect_ratio * 1.5}
        if not long_pages:
            return replace(base, reason="not_long")
        if oversized:
            raise ImagePaginationLimitError("PDF input exceeds adaptation byte budget")
        if any(_entry(reader.pages[i], "/UserUnit", 1) != 1 for i in long_pages):
            return replace(base, reason="unsupported_user_unit")
        mappings = []
        strategies = set()
        reasons = []
        with PdfWriter() as writer:
            writer.pdf_header = max(writer.pdf_header, reader.pdf_header)
            copy_metadata(reader, writer)
            for i, (_, height) in enumerate(sizes):
                if i in long_pages:
                    part = _prepare_long_page(
                        reader, document, i, sizes[i], pdf_bytes, identity, pagination, render_max_width, native_strategy
                    )
                    if count == 1:
                        return replace(part, source_page_count=1, output_page_count=len(part.page_mappings) or 1)
                    if part.vector_fallback_reason:
                        reasons.append(f"page {i}: {part.vector_fallback_reason}")
                    if part.reason == "vector_split_unsupported":
                        return replace(base, reason=part.reason, vector_fallback_reason="; ".join(reasons))
                    if part.status == "prepared":
                        if len(mappings) + len(part.page_mappings) + count - i - 1 > pagination.max_pages:
                            raise ImagePaginationLimitError("Combined PDF exceeds max_pages")
                        strategies.add(part.strategy)
                        # 临时文档用于逐页验证；最终资源直接从同一原件克隆，跨原页复用对象编号。
                        resources = clone_resources(reader.pages[i], writer) if part.strategy == "vector_split" else None
                        for m, page in zip(part.page_mappings, PdfReader(BytesIO(part.pdf_bytes)).pages, strict=True):
                            mappings.append(replace(m, output_page_index=len(mappings)))
                            if resources is None:
                                writer.add_page(page)
                            else:
                                dest = writer.add_page(page, excluded_keys=("/Resources",))
                                dest[NameObject("/Resources")] = resources
                        continue
                writer.add_page(reader.pages[i])
                physical_height = height * float(_entry(reader.pages[i], "/UserUnit", 1))
                mappings.append(PagePaginationMapping(len(mappings), i, 0, (0.0, physical_height), "passthrough"))
            if not strategies:
                return replace(base, reason="no_safe_partition", vector_fallback_reason="; ".join(reasons) or None)
            with BytesIO() as output:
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
