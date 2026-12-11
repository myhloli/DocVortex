"""编排 Flash 原生 PDF 的页面准备、语义处理和输出归一化。"""

from __future__ import annotations

from .typography import _font_family_page_scope

import re
import statistics

from collections import deque
from collections.abc import Collection
from dataclasses import dataclass, field, replace
from typing import Any

from ....document.pdf._document import PDFDocument as PDFDocument
from ....document.pdf._document import PDFDrawingLine, PDFImageInfo, PDFPageTextGeometry
from ....schema import BBox
from .._shared.xycut import DEFAULT_BETA, sort_entries
from ..contracts import NativePdfSource, RawBlock, UnicodeErrorLineRepairer
from .auxiliary_text import (
    _classify_first_page_correspondence_footnotes,
    _classify_image_footnotes,
    _classify_page_footnotes,
    _build_marginal_candidate,
    _classify_deferred_image_footnotes,
    _classify_isolated_first_page_footer,
    _classify_page_auxiliary_text,
    _classify_page_footnote_trailing_footers,
    _classify_page_number_outer_companions,
    _classify_raw_page_marginals,
    _classify_repeated_page_marginals,
    _classify_repeated_visual_headers,
    _classify_rule_delimited_footers,
    _classify_rule_delimited_headers,
    _classify_single_page_compound_headers,
    _classify_split_marginal_row_companions,
    _marginal_geometry_matches,
    _marginal_text_matches,
)
from .char_geometry import DocumentGeometryPlan, apply_line_geometry_repairs, build_document_geometry_plan
from .form_expansion import prepare_form_expansion
from .layout_diagnostics import (
    LayoutDiagnosticPage,
    _marginal_banner_position,
    block_glyphs,
    glyph_ranges,
    retain_glyph_members,
    retain_line_members,
)
from .code_blocks import (
    _build_code_blocks,
    _build_rule_delimited_code_blocks,
    _order_code_marker_companions,
    _split_background_code_markers,
    is_numbered_algorithm_projection,
)
from .line_layout import _line_effective_height
from .text_assembly.footnotes import _has_leading_footnote_superscript
from .text_assembly.continuity import group_native_inline_formula_prose
from .title_analysis.structural import (
    _classify_short_cjk_section_leads,
    _classify_bold_numbered_heading_rows,
    restore_hanging_title_rows,
    _mark_emphasized_quote_prose,
    _classify_native_display_resets,
    _restore_wrapped_bold_title_tails,
    _restore_short_heading_with_image_displaced_prose,
    _freeze_wrapped_bold_title_evidence,
)
from .formulas import (
    _formula_fresh_page_scope,
    classify_repeated_vector_decorations,
    _attach_unmapped_formula_ink,
    _restore_split_calculation_rows,
    _restore_inline_fraction_sentences,
    _build_formula_like_blocks,
    reconcile_display_peers,
    _absorb_nested_equations,
    _formula_members_to_block,
    _capture_formula_crop_ink,
    _piecewise_condition_members,
    _native_math_word_fragments,
    _build_vector_formula_blocks,
    _unmapped_formula_ink_bboxes,
)
from .geometry import (
    _bbox_area,
    _bbox_axis_overlap_ratio,
    _bbox_center_x,
    _bbox_center_y,
    _bbox_overlap_in_smaller,
    _bbox_overlap_in_first,
    _bbox_union_many,
    _clip_bbox,
    _coerce_bbox,
    _normalize_bbox_to_unit,
    _rotate_bbox_from_upright,
    _rotate_bbox_to_upright,
)
from .graphics import (
    _build_caption_graphic_blocks,
    _IMAGE_CONTAINER_OVERLAP_THRESHOLD,
    _build_form_image_blocks,
    _build_graphic_like_blocks,
    _build_raster_image_blocks,
    _detect_strong_graphic_bboxes,
    _form_supersedes_nested_bbox,
    _form_region_allows_line,
    _select_form_image_bboxes,
    _split_parallel_graphic_rule_rows,
)
from .index_blocks import _extract_index_blocks
from .inline.detection import detect_pdf_text_link_lines, detect_pdf_text_style_lines
from .inline.matching import _realign_repaired_text_evidence
from .inline.materialize import (
    apply_pdf_inline_evidence,
)
from .inline.scripts import _prepare_owned_script_evidence, detect_pdf_text_script_lines
from .inline.types import PDFTextLinkLine, PDFTextStyleLine
from .layout_evidence import build_layout_evidence
from .annotation_bands import recover_image_annotation_bands
from .title_analysis.compact_titles import _classify_small_emphasized_titles
from .text_roles import publication_text
from .line_merging import (
    _demote_runin_title_fragments,
    _merge_metric_heading_fragments,
    _merge_overlapping_inline_text_clusters,
    _merge_post_semantic_text_runs,
    _merge_same_baseline_text_lines,
    _merge_title_resolved_visual_rows,
    _restore_dense_split_visual_rows,
    merge_text_line_clusters,
    script_seam_rows,
)
from .raster_repaints import RasterRepaintReader, pure_vector_forms, resolve_raster_insets, resolve_raster_repaints
from .raster_callout_projection import VisibleRasterReader, attach_callout_underlays
from .models import (
    _AxisLine,
    _DocumentBodyProfile,
    _DocumentTitleProfile,
    _LineItem,
    _MarginalCandidate,
    _PageSource,
    _PreparedPage,
)
from .native_text import (
    terminal_triangle_rows,
    replace_terminal_rows,
    _build_native_line_items_from_chars,
    _deduplicate_overprinted_neighbors,
    _build_native_line_items_from_records,
    _coerce_pdf_drawing_lines,
    _extract_decorative_text_rules,
    _median_native_glyph_width,
    _resplit_native_visual_runs,
    _sanitize_pdf_control_text,
)
from .raster_callouts import _recover_placed_repeated_rasters
from .tables import _connected_horizontal_rule_bboxes, _detect_table_candidates, _materialize_table_blocks
from .table_regions import _split_graphic_at_independent_grids
from .table_filled_grid import _native_cjk_metric_scope
from .text_assembly.annotations import (
    _merge_fragmented_header_blocks,
    _merge_front_matter_column_blocks,
    _merge_image_caption_text_blocks,
    _merge_multiline_title_blocks,
    _merge_repeated_compact_title_continuations,
)
from .text_assembly.assembly import _build_text_blocks, _restore_caption_wrap_text
from .text_assembly.annotations import _split_labeled_visual_note_blocks
from .text_assembly.common import _merge_internal_text_block_group
from .text_assembly.continuity import (
    group_front_matter_lines,
    group_reference_lines,
    mark_document_reference_regions,
    merge_overlapping_member_blocks,
    order_body_above_reference_band,
)
from .title_analysis.body_profile import _infer_document_body_profile
from .title_analysis.document_profile import _infer_document_title_profile
from .title_analysis.page_titles import _classify_page_titles
from .title_analysis.structural import (
    _demote_regular_repeated_item_titles,
    _classify_recurrent_unknown_weight_titles,
    _classify_body_height_section_titles,
    _classify_document_structural_titles,
    _classify_explicit_section_titles,
    _classify_inline_typography_reset_titles,
    _promote_noninitial_document_title_band,
)
from .visual_annotations import (
    _classify_and_bind_visual_annotations,
    _is_strong_caption_text,
    materialize_deferred_raster_captions,
)

_TEXT_SEMANTIC_TYPES = {
    "doc_title",
    "paragraph_title",
    "ref_text",
    "header",
    "footer",
    "page_number",
    "caption",
    "footnote",
    "page_footnote",
    "aside_text",
    "index",
}


_OUTPUT_BLOCK_TYPES = {"text", "table", "image", "equation", "code", "list"} | _TEXT_SEMANTIC_TYPES
_LINE_METADATA_OUTPUT_TYPES = {
    "text",
    "ref_text",
    "doc_title",
    "paragraph_title",
    "caption",
    "footnote",
}
_REPEATED_RASTER_IMAGE_MIN_PAGE_AREA_RATIO = 0.08
_REPEATED_RASTER_IMAGE_MIN_DISTINCT_PAGES = 3


def _is_large_raster_image(
    image_info: PDFImageInfo,
    page_size: tuple[float, float],
) -> bool:
    """判断点阵图裁剪后面积是否达到页面面积的 8%。"""

    bbox = _coerce_bbox(image_info.bbox)
    page_area = max(0.0, page_size[0]) * max(0.0, page_size[1])
    return bbox is not None and page_area > 0 and _bbox_area(bbox) / page_area >= _REPEATED_RASTER_IMAGE_MIN_PAGE_AREA_RATIO


def _detect_repeated_raster_watermark_fingerprints(
    page_image_infos: list[list[PDFImageInfo]],
    page_sizes: list[tuple[float, float]],
) -> set[str]:
    """按大图指纹统计不同页号，出现至少三页时判为跨页图片水印。"""

    page_indices_by_fingerprint: dict[str, set[int]] = {}
    for page_idx, (image_infos, page_size) in enumerate(zip(page_image_infos, page_sizes, strict=True)):
        for image_info in image_infos:
            if image_info.fingerprint is None or not _is_large_raster_image(image_info, page_size):
                continue
            page_indices_by_fingerprint.setdefault(image_info.fingerprint, set()).add(page_idx)
    return {
        fingerprint
        for fingerprint, page_indices in page_indices_by_fingerprint.items()
        if len(page_indices) >= _REPEATED_RASTER_IMAGE_MIN_DISTINCT_PAGES
    }


def _filter_repeated_raster_watermark_bboxes(
    image_infos: list[PDFImageInfo],
    page_size: tuple[float, float],
    watermark_fingerprints: set[str],
    confirmed_content: Collection[BBox] = (),
    *,
    discarded_ids: set[int] | None = None,
) -> list[tuple[float, float, float, float]]:
    """删除达标的重复水印，保留小尺寸栅格与有本页内容证据的出现位置。"""

    kept = []
    for info in image_infos:
        if (
            info.bbox not in confirmed_content
            and info.fingerprint in watermark_fingerprints
            and _is_large_raster_image(info, page_size)
        ):
            if discarded_ids is not None and info.form_raster_id is not None:
                discarded_ids.add(info.form_raster_id)
        else:
            kept.append(info.bbox)
    return kept


def _table_detection_drawing_lines(
    source: _PageSource,
    confirmed_header_separators: set[BBox] | None = None,
) -> list[_AxisLine]:
    """从表格候选路径中移除已确认页眉下方的通栏分隔线。"""

    confirmed = confirmed_header_separators or set()
    return [drawing_line for drawing_line in source.drawing_lines if drawing_line.bbox not in confirmed]


def _detect_repeated_header_separator_bboxes(
    sources: list[_PageSource],
) -> list[set[BBox]]:
    """用重复刊头文本和非表格横线共同确认跨页页眉分隔线。"""

    candidates_by_signature: dict[
        tuple[float, float, float],
        list[tuple[int, BBox]],
    ] = {}
    for page_index, source in enumerate(sources):
        page_width, page_height = source.page_size
        if page_width <= 0 or page_height <= 0:
            continue
        connected_table_rules = _connected_horizontal_rule_bboxes(source)
        for drawing_line in source.drawing_lines:
            bbox = drawing_line.bbox
            center_y = _bbox_center_y(bbox)
            if (
                drawing_line.orientation != "horizontal"
                or center_y > 0.15 * page_height
                or bbox[2] - bbox[0] < 0.6 * page_width
                or bbox in connected_table_rules
            ):
                continue
            above = [line.bbox for line in source.lines if not line.angle and line.bbox[3] <= center_y]
            if not above:
                continue
            if len(above) == 1:
                # 靠页边的窄栏目签不能单独证明横线是刊头；它也会重复出现在表格或图栏上方。
                head = above[0]
                span = bbox[2] - bbox[0]
                if head[2] - head[0] < 0.15 * span and abs(_bbox_center_x(head) - _bbox_center_x(bbox)) > 0.35 * span:
                    continue
            signature = (
                round(bbox[0] / page_width, 2),
                round(bbox[2] / page_width, 2),
                round(center_y / page_height, 3),
            )
            candidates_by_signature.setdefault(
                signature,
                [],
            ).append((page_index, bbox))

    output = [set() for _source in sources]
    for members in candidates_by_signature.values():
        if len({page_index for page_index, _bbox in members}) < 3:
            continue
        if len(_repeated_header_evidence_pages(sources, members)) < 2:
            continue
        for page_index, bbox in members:
            output[page_index].add(bbox)
    return output


def _repeated_header_evidence_pages(
    sources: list[_PageSource],
    separator_members: list[tuple[int, BBox]],
) -> set[int]:
    """返回具有已分类或跨页重复刊头文本证据的页号集合。"""

    supported_pages: set[int] = set()
    candidates: list[tuple[int, _MarginalCandidate]] = []
    for page_index, separator_bbox in separator_members:
        center_y = _bbox_center_y(separator_bbox)
        for line in sources[page_index].lines:
            if line.angle != 0 or line.bbox[3] > center_y:
                continue
            if line.semantic_type == "header":
                supported_pages.add(page_index)
                continue
            candidate = _build_marginal_candidate(
                page_index,
                line,
                sources[page_index].page_size,
            )
            if candidate is not None and candidate.region == "header":
                candidates.append((page_index, candidate))

    for left_index, (left_page, left) in enumerate(candidates):
        for right_page, right in candidates[left_index + 1 :]:
            page_delta = right_page - left_page
            if page_delta > 2:
                break
            if (
                page_delta > 0
                and _marginal_geometry_matches(left, right)
                and _marginal_text_matches(left.line.text, right.line.text)
            ):
                supported_pages.update((left_page, right_page))
    return supported_pages


_STANDARD_STYLE_DETECTOR = detect_pdf_text_style_lines


@dataclass(slots=True)
class _DocumentSources:
    """持有跨页校准前的原始页面，以及最终物化仍需的紧凑样式证据。"""

    page_sources: list[_PageSource]
    page_text_geometries: list[PDFPageTextGeometry]
    page_sizes: list[tuple[float, float]]
    page_style_lines: list[list[PDFTextStyleLine]]
    page_link_lines: list[list[PDFTextLinkLine]]
    page_owned_scripts: list[Any] = field(default_factory=list)
    page_geometry_evidence: list[Any] = field(default_factory=list)
    page_spacing_lines: list[list[Any]] = field(default_factory=list)


def _prepare_owned_geometry_evidence(owner, chars, identities=None):
    """一次准备全文风险所需的页面级 Rust 几何记录和原字符身份表。"""
    if not hasattr(owner, "prepare_geometry_evidence"):
        return None
    evidence = owner.prepare_geometry_evidence()
    if evidence is None:
        return None
    if identities is None:
        identities = {id(char): index for index, char in enumerate(chars)}
    return evidence, identities


def _collect_document_sources(
    pdf_doc: NativePdfSource,
    *,
    collect_layout_fingerprints: bool = False,
    unicode_error_line_repairer: UnicodeErrorLineRepairer | None = None,
) -> _DocumentSources:
    """逐页收集原生证据，局部快照与字符引用在收集阶段退出时释放。"""

    from .inline.spacing import prepare_spacing_lines
    from .native_text import _filter_native_direction_chars

    page_sizes: list[tuple[float, float]] = []
    page_image_infos: list[list[PDFImageInfo]] = []
    page_sources: list[_PageSource] = []
    page_text_geometries = []
    page_style_lines: list[list[PDFTextStyleLine]] = []
    page_link_lines: list[list[PDFTextLinkLine]] = []
    page_owned_scripts = []
    page_geometry_evidence = []
    page_spacing_lines = []
    trusted_text_bboxes = getattr(pdf_doc, "native_trusted_text_bboxes", None)
    if unicode_error_line_repairer is not None:
        from itertools import count
        from .unicode_error_repair import repair_unicode_error_lines

        candidate_ids = count()
    for page_idx in range(pdf_doc.page_count):
        snapshot = pdf_doc._extract_native_page(page_idx)
        page_size = snapshot.page_size
        page_sizes.append(page_size)
        page_image_infos.append(snapshot.image_infos)
        native_text = getattr(snapshot, "native_text", None)
        if native_text is not None:
            text_geometry, records = native_text.prepare_visual_evidence(page_size, snapshot.rotation, (0.0, 90.0, 270.0))
        else:
            text_geometry = snapshot.text_geometry
        raw_chars = text_geometry.chars
        chars = _filter_native_direction_chars(raw_chars, page_rotation=snapshot.rotation)
        if native_text is not None and chars is raw_chars:
            # 已分段记录只负责物化；方向判定始终使用上方保留的完整原字符流。
            lines = _build_native_line_items_from_records(records, page_size)
        else:
            # 命中斜行时才重建视觉记录，确保文字、框及行内样式不再包含已删除的成员。
            lines = _build_native_line_items_from_chars(
                chars,
                page_size,
                page_rotation=snapshot.rotation,
            )
        clean_chars = _deduplicate_overprinted_neighbors(chars, lines)
        if clean_chars is not chars:
            chars = clean_chars
            lines = _build_native_line_items_from_chars(chars, page_size, page_rotation=snapshot.rotation)
        lines = _split_background_code_markers(lines, snapshot.path_infos, page_size)
        from .local_text import group_hanging_letter_paragraphs, restore_drop_cap_paragraphs

        restore_drop_cap_paragraphs(lines)
        if unicode_error_line_repairer is not None and lines:
            errors = getattr(native_text, "unicode_map_error_indices", None)
            if errors is None and hasattr(type(pdf_doc), "__getitem__"):
                read_errors = getattr(pdf_doc[page_idx], "_get_unicode_map_error_indices", None)
                errors = read_errors(raw_chars) if callable(read_errors) else None
            if errors:
                repaired = repair_unicode_error_lines(
                    lines,
                    chars,
                    text_geometry,
                    page_idx,
                    page_size,
                    errors,
                    candidate_ids,
                    unicode_error_line_repairer,
                )
                if repaired is not None:
                    # 快照持有旧的字符和下标，本页后续证据必须以修复后的字符为准。
                    native_text = None
                    text_geometry = repaired
                    chars = repaired.chars
        group_hanging_letter_paragraphs(lines)
        space_before = set(native_text.tight_space_indices()) if native_text is not None else None
        page_spacing_lines.append(prepare_spacing_lines(lines, space_before))
        # 只保留纯 Rust 脚本/几何记录与本页身份映射，不延长 PDFium 页面或文档句柄生命周期。
        # 过滤视图不压缩 owner 的原始下标；脚本及几何证据仍连接完整原字符序列。
        owned = _prepare_owned_script_evidence(native_text, raw_chars) if native_text is not None else None
        geometry_evidence = (
            _prepare_owned_geometry_evidence(native_text, raw_chars, owned[1] if owned is not None else None)
            if native_text is not None
            else None
        )
        page_owned_scripts.append(owned)
        page_geometry_evidence.append(geometry_evidence)
        drawing_lines = _coerce_pdf_drawing_lines(snapshot.drawing_lines)
        raster_em = sorted(line.em_height for line in lines if line.em_height > 0)
        if raster_em:
            em = raster_em[len(raster_em) // 2]
            # 原生 PDF 可用一像素图片画分隔线；仅转投极薄水平图的几何，不识别其文字。
            drawing_lines.extend(
                _coerce_pdf_drawing_lines(
                    [
                        PDFDrawingLine(
                            (info.bbox[0], (info.bbox[1] + info.bbox[3]) / 2),
                            (info.bbox[2], (info.bbox[1] + info.bbox[3]) / 2),
                            info.bbox,
                            info.bbox[3] - info.bbox[1],
                            "horizontal",
                        )
                        for info in snapshot.image_infos
                        if info.bbox[2] - info.bbox[0] >= 2 * em and 0 < info.bbox[3] - info.bbox[1] <= 0.1 * em
                    ]
                )
            )
        lines, decorative_rules = _extract_decorative_text_rules(
            lines,
            page_size,
        )
        drawing_lines.extend(decorative_rules)
        from .inline.owned_styles import detect_owned_style_lines

        style_lines = (
            detect_owned_style_lines(native_text, lines, drawing_lines, owned[1] if owned is not None else None)
            if detect_pdf_text_style_lines is _STANDARD_STYLE_DETECTOR
            else None
        )
        page_style_lines.append(style_lines if style_lines is not None else detect_pdf_text_style_lines(lines, drawing_lines))
        from .inline.glyph_weight import glyph_weight_style_lines

        render_page = getattr(pdf_doc, "render_page", None)
        page_style_lines[-1].extend(
            glyph_weight_style_lines(
                lines,
                text_geometry,
                (lambda: render_page(page_idx, scale=3.0)) if callable(render_page) else None,
                owner=native_text,
                identities=owned[1] if owned is not None else None,
            )
        )
        page_link_lines.append(
            detect_pdf_text_link_lines(
                lines,
                snapshot.link_annotations,
            )
        )
        source = _PageSource(
            page_size=page_size,
            page_index=page_idx,
            lines=lines,
            chars=chars,
            drawing_lines=drawing_lines,
            signature_bboxes=snapshot.signature_bboxes,
            form_bboxes=snapshot.form_bboxes,
            path_infos=snapshot.path_infos,
            form_infos=getattr(snapshot, "form_infos", ()),
            text_visibility_uncertain=getattr(snapshot, "text_visibility_uncertain", False),
            trusted_text_bboxes=trusted_text_bboxes(page_idx) if trusted_text_bboxes is not None else (),
            raw_vector_summary=(
                len(snapshot.drawing_lines),
                sum(1 for path in snapshot.path_infos if path.fill_visible or path.stroke_visible),
                len(snapshot.path_infos),
            ),
        )
        page_sources.append(source)
        page_text_geometries.append(text_geometry)

    watermark_fingerprints = _detect_repeated_raster_watermark_fingerprints(page_image_infos, page_sizes)
    placed_rasters = _recover_placed_repeated_rasters(
        page_sources,
        page_image_infos,
        watermark_fingerprints,
        _REPEATED_RASTER_IMAGE_MIN_PAGE_AREA_RATIO,
        _REPEATED_RASTER_IMAGE_MIN_DISTINCT_PAGES,
    )
    from .raster_backdrops import filter_panel_backdrops
    from .watermark_forms import discarded_raster_forms

    for source, image_infos, placements, links in zip(
        page_sources, page_image_infos, placed_rasters, page_link_lines, strict=True
    ):
        original_image_infos = image_infos
        if not links:
            image_infos = filter_panel_backdrops(source, image_infos, placements)
        # 只有题名证据的裸位图等正文组装完再插入；已经连成图外侧注的容器照常参与布局。
        source.raster_caption_rows = {
            raster: evidence for raster, evidence in source.raster_caption_rows.items() if placements.get(raster) == raster
        }
        has_independent_text = len(source.lines) >= 3 and sum(len(line.text.strip()) for line in source.lines) >= 60
        smooth_ids = set()
        if has_independent_text:
            # 低纹理整页图只是底色，原生文字和内容图片仍由独立规则处理；无原生文字的图页保留。
            if source.form_infos:
                smooth_ids = {
                    info.form_raster_id for info in image_infos if info.form_raster_id is not None and info.smooth_background
                }
            image_infos = [info for info in image_infos if not info.smooth_background]
        if collect_layout_fingerprints:
            source.layout_raster_fingerprints = {
                info.bbox: info.fingerprint
                for info in image_infos
                if info.fingerprint and _marginal_banner_position(info.bbox, source.page_size)
            }
        repeat_ids = set() if has_independent_text and source.form_infos else None
        source.image_bboxes = _filter_repeated_raster_watermark_bboxes(
            image_infos,
            source.page_size,
            watermark_fingerprints,
            placements.keys() - source.raster_caption_rows.keys() if source.raster_caption_rows else placements,
            discarded_ids=repeat_ids,
        )
        if smooth_ids or repeat_ids:
            source.discarded_raster_forms = discarded_raster_forms(
                source, original_image_infos, smooth_ids, repeat_ids or set()
            )
        # 用原生连线补足位图的图外范围，并保留原位图身份供页面 Form 判断。
        source.raster_callout_bboxes = {raster: box for raster, box in placements.items() if raster != box}
        source.image_bboxes = [source.raster_callout_bboxes.get(box, box) for box in source.image_bboxes]
        source.image_bboxes = _exclude_proven_blank_top_under_display_title(source, image_infos)
        if len(source.image_bboxes) >= 2:
            source.inset_base_bboxes = frozenset(
                info.bbox
                for info in image_infos
                if info.fingerprint
                and not info.smooth_background
                and not info.quiet_band_backdrop
                and _bbox_area(info.bbox) >= 0.5 * source.page_size[0] * source.page_size[1]
            )
        source.raster_composite_infos = tuple(
            info
            for info in image_infos
            if info.composite_inner_bboxes or info.raster_pair or info.occluded_inner_bboxes or info.repainted_inner_bboxes
        )

    from .text_noise import exclude_faint_native_noise
    from .graphics import group_native_raster_chart_descriptions

    paint_reader = getattr(pdf_doc, "_get_page_text_paint", None)
    for source in page_sources:
        # 图形规则只读取原始字符度量；噪声过滤在作用域外替换字符视图。
        with _native_cjk_metric_scope():
            strong_graphic_bboxes = _detect_strong_graphic_bboxes(source)
        exclude_faint_native_noise(
            source,
            (lambda indices, page=source.page_index: paint_reader(page, indices)) if callable(paint_reader) else None,
            strong_graphic_bboxes,
        )
        group_native_raster_chart_descriptions(source)

    return _DocumentSources(
        page_sources,
        page_text_geometries,
        page_sizes,
        page_style_lines,
        page_link_lines,
        page_owned_scripts,
        page_geometry_evidence,
        page_spacing_lines,
    )


def _exclude_proven_blank_top_under_display_title(source, image_infos):
    """仅当大字号文字与图像自身白边相交时裁去空白顶边，保留原生图片内容及标题独立性。"""
    heights = [line.effective_height for line in source.lines if line.angle == 0 and line.effective_height > 0]
    if not heights:
        return source.image_bboxes
    body = statistics.median(heights)
    evidence = {info.bbox: getattr(info, "blank_top_bbox", None) for info in image_infos}
    result = []
    for box in source.image_bboxes:
        trimmed = evidence.get(box)
        if trimmed is not None and any(
            line.angle == 0
            and line.effective_height >= 1.4 * body
            and (line.dominant_font_weight or 400) >= 600
            and _bbox_axis_overlap_ratio(line.bbox, box, axis="x") >= 0.5
            and line.bbox[1] < trimmed[1]
            and box[1] + 0.1 * body < line.bbox[3] <= trimmed[1]
            for line in source.lines
        ):
            result.append(trimmed)
        else:
            result.append(box)
    return result


def _prepare_document_sources(
    sources: _DocumentSources,
    *,
    geometry_diagnostics: list[dict[str, Any]] | None = None,
    layout_pages: list[LayoutDiagnosticPage] | None = None,
    raster_repaint_reader: RasterRepaintReader | None = None,
    visible_raster_reader: VisibleRasterReader | None = None,
) -> list[_PreparedPage]:
    """先完成全文几何和页眉判定，再按顺序消费原始页面并释放已用证据。"""

    geometry_plan = build_document_geometry_plan(
        [source.lines for source in sources.page_sources],
        sources.page_text_geometries,
        sources.page_sizes,
        owned_geometry_inputs=sources.page_geometry_evidence,
    )
    for page_index, source in enumerate(sources.page_sources):
        # 容器认领前只允许 X 修复，表格和图形认领后再启用 Y trim。
        apply_line_geometry_repairs(source.lines, page_index=page_index, plan=geometry_plan, allow_y_trim=False)
    if geometry_diagnostics is not None:
        geometry_diagnostics.append(geometry_plan.to_dict())
    _classify_raw_page_marginals(sources.page_sources)
    from .form_roles import normalize_page_forms

    normalize_page_forms(sources.page_sources)
    separators = _detect_repeated_header_separator_bboxes(sources.page_sources)
    repaired_chars_by_page: dict[int, dict[int, BBox]] = {}
    for (page_index, char_idx), repair in geometry_plan.char_repairs.items():
        repaired_chars_by_page.setdefault(page_index, {})[char_idx] = repair.layout_bbox

    owned_scripts = sources.page_owned_scripts or [None] * len(sources.page_sources)
    pending = deque(zip(sources.page_sources, sources.page_text_geometries, owned_scripts, strict=True))
    sources.page_owned_scripts.clear()
    sources.page_geometry_evidence.clear()
    del owned_scripts
    sources.page_sources.clear()
    sources.page_text_geometries.clear()
    prepared_pages: list[_PreparedPage] = []
    from .table_rules import _trailing_table_continuation_grid

    previous_table_grid = None
    while pending:
        page_index = len(prepared_pages)
        source, geometry, owned_script = pending.popleft()
        source.previous_table_grid = previous_table_grid
        layout_page = None
        if layout_pages is not None:
            source.collect_layout_diagnostics = True
            layout_page = LayoutDiagnosticPage(source.page_size, vector_summary=source.raw_vector_summary)
            layout_pages.append(layout_page)
        prepare_kwargs = dict(
            tight_bboxes=geometry.tight_bboxes,
            origins=geometry.origins,
            geometry_plan=geometry_plan,
            page_index=page_index,
            style_lines=sources.page_style_lines[page_index],
            link_lines=sources.page_link_lines[page_index],
            table_header_separator_bboxes=separators[page_index],
            repaired_char_bboxes=repaired_chars_by_page.pop(page_index, {}),
            _owned_script_inputs=owned_script,
            raster_repaint_reader=raster_repaint_reader,
            visible_raster_reader=visible_raster_reader,
            layout_page=layout_page,
        )
        expansion = prepare_form_expansion(source, prepare_kwargs)
        prepared = _prepare_page_source(source, **prepare_kwargs)
        prepared.form_expansion = expansion
        prepared_pages.append(prepared)
        previous_table_grid = _trailing_table_continuation_grid(source, prepared_pages[-1])
        # 删除对象所有者引用，不清空共享字符容器，公式重建副本仍可安全使用。
        del source, geometry, owned_script
    return prepared_pages


@dataclass(frozen=True, slots=True)
class _DocumentTextProfiles:
    """分别保存原始正文尺度、规范正文尺度及全文标题原型。"""

    body: _DocumentBodyProfile | None
    canonical_body: _DocumentBodyProfile | None
    title: _DocumentTitleProfile | None


def _mark_attested_hyphen_tails(pages: list[_PreparedPage]) -> None:
    """在原文同行拼写中核实歧义的不换行连字符，只给相同词首的行末附加续词证据。"""
    candidates = [line for page in pages for line in page.remaining_lines if line.text.endswith("‑")]
    if not candidates:
        return
    compounds: dict[str, set[str]] = {}
    for page in pages:
        for line in page.remaining_lines:
            if "‑" in line.text:
                for match in re.finditer(r"(?=\b([A-Za-z]+)‑([A-Za-z]+)\b)", line.text):
                    compounds.setdefault(match[1].casefold(), set()).add(match[2].casefold())
    for line in candidates:
        prefix = re.search(r"\b([A-Za-z]+)‑$", line.text)
        if prefix and prefix[1].casefold() in compounds:
            line.attested_hyphen_tails = frozenset(compounds[prefix[1].casefold()])


def _classify_document_text(prepared_pages: list[_PreparedPage]) -> _DocumentTextProfiles:
    """按既有顺序分类跨页辅助文本，再统计正文并确认结构标题。"""

    _classify_repeated_visual_headers(prepared_pages)
    _classify_repeated_page_marginals(prepared_pages)
    _classify_split_marginal_row_companions(prepared_pages)
    _classify_single_page_compound_headers(prepared_pages)
    _classify_rule_delimited_headers(prepared_pages)
    _classify_rule_delimited_footers(prepared_pages)
    _classify_page_number_outer_companions(prepared_pages)
    _classify_page_footnote_trailing_footers(prepared_pages)
    _classify_isolated_first_page_footer(prepared_pages)
    document_body_profile = _infer_document_body_profile(prepared_pages)
    canonical_body_profile = _infer_document_body_profile(
        prepared_pages,
        use_canonical_scale=True,
    )
    if document_body_profile is not None:
        _classify_deferred_image_footnotes(
            prepared_pages,
            document_body_profile.body_height,
        )
    document_title_profile = _infer_document_title_profile(
        prepared_pages,
        document_body_profile,
    )
    _classify_document_structural_titles(
        prepared_pages,
        canonical_body_profile,
        legacy_body_profile=document_body_profile,
        document_title_profile=document_title_profile,
    )
    _classify_recurrent_unknown_weight_titles(prepared_pages)
    return _DocumentTextProfiles(document_body_profile, canonical_body_profile, document_title_profile)


def _materialize_document_inline(
    finalized_pages: list[list[dict[str, Any]]],
    prepared_pages: list[_PreparedPage],
    sources: _DocumentSources,
    script_diagnostics: list[dict[str, Any]] | None,
) -> None:
    """在页面归一化后按链接、样式、上下标顺序物化最终行内语义。"""

    from .inline.spacing import apply_spacing_lines

    for page_index, (page_blocks, prepared, style_lines, link_lines, page_size) in enumerate(
        zip(
            finalized_pages,
            prepared_pages,
            sources.page_style_lines,
            sources.page_link_lines,
            sources.page_sizes,
            strict=True,
        )
    ):
        materialized_diagnostics = None
        if script_diagnostics is not None:
            materialized_diagnostics = []
            script_diagnostics[page_index]["materialized_ranges"] = materialized_diagnostics
        if sources.page_spacing_lines:
            apply_spacing_lines(page_blocks, sources.page_spacing_lines[page_index], page_size)
        apply_pdf_inline_evidence(
            page_blocks,
            link_lines,
            style_lines,
            prepared.script_lines,
            page_size,
            materialized_diagnostics=materialized_diagnostics,
        )


def _analyze_native_document(
    pdf_doc: NativePdfSource,
    *,
    script_diagnostics: list[dict[str, Any]] | None = None,
    geometry_diagnostics: list[dict[str, Any]] | None = None,
    layout_pages: list[LayoutDiagnosticPage] | None = None,
    unicode_error_line_repairer: UnicodeErrorLineRepairer | None = None,
) -> list[list[dict[str, Any]]]:
    """逐页读取数字 PDF，并在轻量页面上完成跨页文本类型判定。"""

    sources = _collect_document_sources(
        pdf_doc,
        unicode_error_line_repairer=unicode_error_line_repairer,
        **({"collect_layout_fingerprints": True} if layout_pages is not None and pdf_doc.page_count >= 3 else {}),
    )
    prepared_pages = _prepare_document_sources(
        sources,
        geometry_diagnostics=geometry_diagnostics,
        layout_pages=layout_pages,
        raster_repaint_reader=getattr(pdf_doc, "_verify_raster_repaint", None),
        visible_raster_reader=getattr(pdf_doc, "_visible_callout_underlay", None),
    )
    if script_diagnostics is not None:
        script_diagnostics.extend(
            {
                "page_index": page_index,
                "page_size": prepared.page_size,
                "script_lines": list(prepared.script_lines),
                "lines": [
                    {
                        "source_index": line.source_index,
                        "text": line.text,
                        "bbox": line.bbox,
                        "angle": line.angle,
                    }
                    for line in prepared.remaining_lines
                ],
            }
            for page_index, prepared in enumerate(prepared_pages)
        )

    classify_repeated_vector_decorations(prepared_pages)
    _mark_attested_hyphen_tails(prepared_pages)
    profiles = _classify_document_text(prepared_pages)
    for page_idx in getattr(pdf_doc, "reference_header_pages", ()):
        prepared_pages[page_idx].reference_running_heading = True
    mark_document_reference_regions(prepared_pages)
    for page_index, prepared in enumerate(prepared_pages):
        if prepared.numbered_references:
            group_reference_lines(prepared.remaining_lines, prepared)
        _classify_small_emphasized_titles(prepared, page_index)
    for page_index, prepared in enumerate(prepared_pages):
        expansion, prepared.form_expansion = prepared.form_expansion, None
        if expansion is None:
            continue
        prepared_pages[page_index] = expansion.prepared
        sources.page_style_lines[page_index] = expansion.style_lines
        sources.page_link_lines[page_index] = expansion.link_lines
        if layout_pages is not None:
            layout_pages[page_index] = expansion.evidence
        if script_diagnostics is not None:
            script_diagnostics[page_index]["script_lines"] = list(expansion.prepared.script_lines)
            script_diagnostics[page_index]["lines"] = [
                {"source_index": line.source_index, "text": line.text, "bbox": line.bbox, "angle": line.angle}
                for line in expansion.prepared.remaining_lines
            ]
    finalized_pages = [
        _finalize_prepared_page(
            prepared,
            page_index,
            **({"paint_reader": pdf_doc._get_page_text_paint} if hasattr(pdf_doc, "_get_page_text_paint") else {}),
            canonical_body_profile=profiles.canonical_body,
            document_body_profile=profiles.body,
            document_title_profile=profiles.title,
            layout_page=layout_pages[page_index] if layout_pages is not None else None,
        )
        for page_index, prepared in enumerate(prepared_pages)
    ]
    _materialize_document_inline(finalized_pages, prepared_pages, sources, script_diagnostics)
    return finalized_pages


def _build_caption_supported_graphics(source: _PageSource) -> tuple[list[dict[str, Any]], set[int]]:
    """在流水线汇总图题、表格和真实代码屏障，图形领域不反向依赖其他领域分类器。"""
    from .table_detection import _detect_table_candidates, has_native_closed_grid

    caption_indices = {line.source_index for line in source.lines if _is_strong_caption_text(line.text)}
    if not any(
        line.source_index in caption_indices and re.match(r"^\s*(?:figure|fig\.)", line.text, re.IGNORECASE)
        for line in source.lines
    ):
        return [], set()
    table_captions = [line for line in source.lines if re.match(r"^\s*(?:table|tab\.?|表)\s*\d", line.text, re.IGNORECASE)]
    table_bboxes = []
    verified_tables = None
    for candidate in _detect_table_candidates(source):
        box = candidate.core_bbox or candidate.bbox
        if (table_captions and candidate.annotations) or has_native_closed_grid(source, candidate):
            table_bboxes.append(box)
        elif not candidate.angle and any(
            label.source_index in caption_indices
            and label.source_index not in candidate.line_indices
            and 0 <= max(label.bbox[1] - box[3], box[1] - label.bbox[3]) <= 1.5 * _line_effective_height(label, label.bbox)
            and _bbox_axis_overlap_ratio(label.bbox, box, axis="x") >= 0.8
            for label in table_captions
        ):
            # 稀疏表的外置题注和原生数据列共同证明表体，图题扩张须在该屏障停止。
            if verified_tables is None:
                from .layout_visual_role_risk import collect_visual_tables

                verified_tables = collect_visual_tables(source.lines, source.drawing_lines, source.path_infos, source.page_size)
            if any(
                min(_bbox_overlap_in_first(box, r.bbox), _bbox_overlap_in_first(r.bbox, box)) >= 0.9 for r in verified_tables
            ):
                table_bboxes.append(box)
    code_bboxes = [block["bbox"] for block in _build_code_blocks(source, [], set())[0]]
    code_bboxes.extend(
        block["bbox"]
        for block in _build_rule_delimited_code_blocks(source, [], set())[0]
        if len(
            re.findall(r"(?im)^\s*(?:\d+\s*[:.]?\s*)?(?:int|float|void|class|def|for|while|if|return|else)\b", block["content"])
        )
        >= 2
    )
    return _build_caption_graphic_blocks(
        source, caption_line_indices=caption_indices, table_bboxes=table_bboxes, code_bboxes=code_bboxes
    )


def _build_detached_equations(groups: list[list[_LineItem]], source: _PageSource):
    """将图核外已核实的分式行交给公式组装器，成功物化后再认领其字形。"""
    blocks, claimed = [], set()
    for group in groups:
        indices = {line.source_index for line in group}
        if indices & claimed:
            continue
        block = _formula_members_to_block(
            [(line, line.ink_bbox or line.bbox) for line in group],
            source.page_size,
            0,
            anchor_source_index=group[0].source_index,
        )
        if block is not None:
            retain_line_members(block, group, enabled=source.collect_layout_diagnostics)
            blocks.append(block)
            claimed.update(indices)
    return blocks, claimed


def _mark_native_caption_starts(lines: list[_LineItem]) -> None:
    """保存图题首行身份以阻止向左吞并邻栏正文，完整图题仍由后续绑定流程分类。"""
    for line in lines:
        if line.angle == 0 and _is_strong_caption_text(line.text):
            line.caption_start = True


@_font_family_page_scope
@_native_cjk_metric_scope()
def _prepare_page_source(
    source: _PageSource,
    *,
    tight_bboxes: dict[int, BBox] | None = None,
    origins: dict[int, tuple[float, float]] | None = None,
    geometry_plan: DocumentGeometryPlan | None = None,
    page_index: int = 0,
    style_lines: list[PDFTextStyleLine] | None = None,
    link_lines: list[PDFTextLinkLine] | None = None,
    table_header_separator_bboxes: set[BBox] | None = None,
    repaired_char_bboxes: dict[int, BBox] | None = None,
    _owned_script_inputs=None,
    raster_repaint_reader: RasterRepaintReader | None = None,
    visible_raster_reader: VisibleRasterReader | None = None,
    layout_page: LayoutDiagnosticPage | None = None,
    _expanded_form_bboxes: tuple[BBox, ...] = (),
) -> _PreparedPage:
    """先认领视觉容器，再标注辅助文本并留下可跨页比较的轻量文本行。"""

    # 本阶段几何校准只修改行或构造字符副本；原始字符字典不变，过滤视图分别计算。

    if page_index == 0:
        _classify_first_page_correspondence_footnotes(source)
    if layout_page is not None:
        layout_page.record_rows([line for line in source.lines if not _is_strong_caption_text(line.text)])
        layout_page.record_visual_tables(source.lines, source.drawing_lines, source.path_infos)
    # 在表格认领前保留有明确目录题名的稳定页码列，避免目录横线被误当数据网格。
    early_index_blocks, _ = _extract_index_blocks(
        source.lines,
        source.page_size,
        source.image_bboxes + source.signature_bboxes,
        require_heading=True,
        require_explicit_heading=True,
        collect_layout_diagnostics=source.collect_layout_diagnostics,
    )
    early_index_indices = {line.source_index for line in source.lines if line.semantic_type == "index"}
    caption_graphics, caption_graphic_claims = _build_caption_supported_graphics(source)
    caption_graphic_bboxes = [block["bbox"] for block in caption_graphics]
    # 有物理边界的图例先确立图体所有权，避免旧局部图和新图例竞争同一批字行。
    from .graphic_partitions import build_native_graphic_partitions

    original_graphic_cores = _detect_strong_graphic_bboxes(source)
    # 早期目录框也使用绝对页面坐标，已认领条目不能进入新图的裁片。
    partition_graphics, partition_claims = build_native_graphic_partitions(
        source, original_graphic_cores, caption_graphic_bboxes + [block["bbox"] for block in early_index_blocks]
    )
    caption_graphics.extend(partition_graphics)
    caption_graphic_bboxes.extend(block["bbox"] for block in partition_graphics)
    caption_graphic_claims.update(partition_claims)
    # 已有独立题注图会先淘汰包含它的整页 Form；这类页面原本不依赖整页屏障。
    preserve_non_title_roles = (
        bool(source.discarded_raster_forms)
        and len(source.drawing_lines) >= 4
        and any(
            form.instance_id in source.discarded_raster_forms
            and not any(_bbox_overlap_in_smaller(form.bbox, graphic) >= 0.8 for graphic in caption_graphic_bboxes)
            for form in source.form_infos
        )
    )
    if preserve_non_title_roles:
        from .watermark_forms import protect_native_non_titles

        protect_native_non_titles(source)
    _classify_bold_numbered_heading_rows(
        source.lines,
        source.page_size,
        source.image_bboxes + caption_graphic_bboxes + original_graphic_cores,
        appendix_only=True,
        **({"respect_protected_roles": True} if preserve_non_title_roles else {}),
    )
    protected_line_indices = {line.source_index for line in source.lines if line.semantic_type is not None}
    analysis_source = replace(
        source,
        lines=[line for line in source.lines if line.source_index not in protected_line_indices | caption_graphic_claims],
        publication_bboxes=[line.bbox for line in source.lines if publication_text(line.text)],
    )
    form_bboxes = [
        bbox
        for bbox in _select_form_image_bboxes(source)
        if not any(
            _bbox_overlap_in_first(bbox, expanded) >= 0.8 and _bbox_overlap_in_first(expanded, bbox) >= 0.8
            for expanded in _expanded_form_bboxes
        )
        and not any(_bbox_overlap_in_smaller(bbox, graphic) >= 0.8 for graphic in caption_graphic_bboxes)
    ]
    strong_graphic_bboxes = _detect_strong_graphic_bboxes(analysis_source) + caption_graphic_bboxes
    raster_callout_bboxes = list(source.raster_callout_bboxes.values())
    if raster_callout_bboxes:
        strong_graphic_bboxes = [
            box
            for box in strong_graphic_bboxes
            if not any(_bbox_overlap_in_first(box, callout) >= 0.85 for callout in raster_callout_bboxes)
        ]
    if strong_graphic_bboxes:
        # 原生数值表的多列表头与重复金额列共同证明容器，不能被轴线外观抢先认领为图形。
        from .table_detection import _detect_aligned_numeric_tables

        numeric_table_evidence = _detect_aligned_numeric_tables(analysis_source, list(source.image_bboxes))
        strong_graphic_bboxes = [
            box
            for box in strong_graphic_bboxes
            if not any(
                _bbox_overlap_in_smaller(box, candidate.bbox) >= 0.5 and _bbox_area(box) >= 0.25 * _bbox_area(candidate.bbox)
                for candidate in numeric_table_evidence
            )
        ]
    rule_code_blocks, claimed_rule_code_line_indices = _build_rule_delimited_code_blocks(
        analysis_source,
        form_bboxes + strong_graphic_bboxes + list(source.image_bboxes) + list(source.signature_bboxes),
    )
    rule_code_bboxes = [block["bbox"] for block in rule_code_blocks]
    table_analysis_source = replace(
        analysis_source,
        drawing_lines=_table_detection_drawing_lines(
            source,
            table_header_separator_bboxes,
        ),
    )
    # 在同一次页准备中按存活候选身份向物化器传递题注证据，不写入普通候选的值表示。
    caption_owners = {}
    # 图题已认领的图和代码仍是硬障碍；只允许结构验证后的表覆盖推断图形。
    overridable_graphics = [box for box in strong_graphic_bboxes if box not in caption_graphic_bboxes]
    candidates = [
        candidate
        for candidate in _detect_table_candidates(
            table_analysis_source,
            caption_owners=caption_owners,
            excluded_bboxes=strong_graphic_bboxes + rule_code_bboxes,
            **({"vector_graphics": overridable_graphics} if overridable_graphics else {}),
        )
        if not any(_form_supersedes_nested_bbox(form_bbox, candidate.bbox) for form_bbox in form_bboxes)
    ]
    # 候选检测仍避开预分类边缘文本；已确认表格物化时回到原始行，
    # 让 core_bbox 内的误标页脚可被重新认领，表格外边缘文本不会被矩形扩张带入。
    independent_grid_bboxes = []
    materialized_tables, table_annotation_blocks, claimed_line_indices = _materialize_table_blocks(
        source,
        candidates,
        caption_owners=caption_owners,
        tight_bboxes=tight_bboxes,
        origins=origins,
        calibrated_char_bboxes={
            char_idx: repair.layout_bbox
            for (repair_page, char_idx), repair in geometry_plan.char_repairs.items()
            if repair_page == page_index and repair.y_state == "abnormal"
        }
        if geometry_plan is not None and geometry_plan.local_metric_repair_sources
        else None,
        _owned_script_inputs=_owned_script_inputs,
        independent_grid_bboxes=independent_grid_bboxes,
    )
    strong_graphic_bboxes = _split_graphic_at_independent_grids(strong_graphic_bboxes, independent_grid_bboxes)
    if layout_page is not None:
        layout_page.record_vector_visuals(strong_graphic_bboxes)
        if source.layout_raster_fingerprints is not None:
            layout_page.record_marginal_vectors(source.path_infos, caption_graphic_bboxes)
    from .graphics import _graphic_members_are_numeric_grid

    table_blocks = []
    for block in materialized_tables:
        if not block.get("_confirmed_table_caption_rows") and is_numbered_algorithm_projection(block["content"]):
            block["type"] = "code"
            block["guess_lang"] = "txt"  # 编号伪代码保留缩进，无需按某一门编程语言高亮。
            rule_code_blocks.append(block)
            rule_code_bboxes.append(block["bbox"])
            continue
        table_blocks.append(block)
        members = [line for line in source.lines if _bbox_overlap_in_first(line.bbox, block["bbox"]) >= 0.95]
        block["_native_numeric_grid"] = _graphic_members_are_numeric_grid(members)
    claimed_line_indices.update(caption_graphic_claims)
    claimed_line_indices.update(early_index_indices)
    claimed_line_indices.update(claimed_rule_code_line_indices)
    table_bboxes = [block["bbox"] for block in table_blocks]
    active_form_bboxes = [
        form_bbox
        for form_bbox in form_bboxes
        if not any(
            _bbox_overlap_in_smaller(form_bbox, table_bbox) >= _IMAGE_CONTAINER_OVERLAP_THRESHOLD for table_bbox in table_bboxes
        )
    ]
    code_blocks, claimed_code_line_indices = _build_code_blocks(
        analysis_source,
        table_bboxes + active_form_bboxes + strong_graphic_bboxes + list(source.image_bboxes) + list(source.signature_bboxes),
        claimed_line_indices,
        marginal_lines=(line for line in source.lines if line.semantic_type in {"header", "footer"}),
    )
    code_bboxes = [block["bbox"] for block in code_blocks]
    form_image_blocks, claimed_form_line_indices = _build_form_image_blocks(
        analysis_source,
        active_form_bboxes,
        claimed_line_indices | claimed_code_line_indices,
    )
    deferred_filled_regions = []
    fully_linked_line_indices = frozenset(
        link.source_index
        for link in link_lines or ()
        if len(link.link_ranges) == 1 and link.link_ranges[0].start == 0 and link.link_ranges[0].end == len(link.text)
    )
    detached_groups = []
    graphic_members: dict[int, set[int]] = {}
    graphic_blocks, claimed_graphic_line_indices = _build_graphic_like_blocks(
        analysis_source,
        table_bboxes + active_form_bboxes + rule_code_bboxes + code_bboxes + caption_graphic_bboxes + raster_callout_bboxes,
        claimed_line_indices | claimed_code_line_indices | claimed_form_line_indices,
        strong_graphic_bboxes,
        deferred=deferred_filled_regions,
        all_lines=source.lines,
        fully_linked_line_indices=fully_linked_line_indices,
        members_by_block=graphic_members,
        detached_groups=detached_groups,
    )
    detached_equations, equation_claims = _build_detached_equations(detached_groups, analysis_source)
    claimed_line_indices.update(equation_claims)
    fixed_raster_containers = table_blocks + rule_code_blocks + code_blocks + caption_graphics
    raster_source = analysis_source
    confirmed_raster_bboxes = []
    if raster_repaint_reader is not None and len(source.image_bboxes) >= 2 and (graphic_blocks or form_image_blocks):
        vector_forms = pure_vector_forms(source, form_image_blocks)
        fixed_forms = [block for block in form_image_blocks if block not in vector_forms]
        raster_bboxes, confirmed_raster_bboxes, consumed = resolve_raster_repaints(
            source,
            graphic_blocks + vector_forms,
            fixed_raster_containers + fixed_forms,
            fully_linked_line_indices,
            raster_repaint_reader,
        )
        if consumed:
            # 释放被接管矢量块的原生行，由最终位图裁片重新认领并投影。
            for key in consumed:
                claimed_graphic_line_indices.difference_update(graphic_members.get(key, ()))
            graphic_blocks = [block for block in graphic_blocks if id(block) not in consumed]
            form_image_blocks = [block for block in form_image_blocks if id(block) not in consumed]
            raster_source = replace(analysis_source, image_bboxes=raster_bboxes)
    if source.inset_base_bboxes and graphic_blocks:
        protected = [block["bbox"] for block in fixed_raster_containers + form_image_blocks]
        layers, insets = resolve_raster_insets(
            source,
            raster_source.image_bboxes,
            graphic_blocks,
            graphic_members,
            [*protected, *confirmed_raster_bboxes, *source.trusted_text_bboxes, *source.signature_bboxes],
        )
        if insets:
            for key in insets:
                claimed_graphic_line_indices.difference_update(graphic_members[key])
            graphic_blocks = [block for block in graphic_blocks if id(block) not in insets]
            raster_source = replace(
                raster_source, image_bboxes=[box for box in raster_source.image_bboxes if box not in layers]
            )
    raster_image_blocks, claimed_raster_line_indices = _build_raster_image_blocks(
        raster_source,
        table_blocks + rule_code_blocks + code_blocks + form_image_blocks + graphic_blocks + caption_graphics,
        claimed_line_indices | claimed_code_line_indices | claimed_form_line_indices | claimed_graphic_line_indices,
        **({"confirmed_bboxes": confirmed_raster_bboxes} if confirmed_raster_bboxes else {}),
    )
    if layout_page is not None:
        from .graphics import _raster_is_native_text_background
        from .raster_composites import occluded_raster_boxes

        original_raster_boxes = {projected: original for original, projected in source.raster_callout_bboxes.items()}
        raster_boxes = [
            original_raster_boxes.get(box, box)
            for box in raster_source.image_bboxes
            if not _raster_is_native_text_background(source, box)
        ]
        hidden = occluded_raster_boxes(source, set(raster_boxes)) if source.raster_composite_infos else set()
        layout_page.record_visuals("位图", (box for box in raster_boxes if box not in hidden))
        if source.layout_raster_fingerprints:
            layout_page.record_marginal_rasters(
                source.layout_raster_fingerprints,
                (*source.raster_callout_bboxes, *source.raster_caption_rows, *caption_graphic_bboxes),
            )
    if visible_raster_reader is not None and raster_source.image_bboxes and form_image_blocks:
        attach_callout_underlays(
            raster_source,
            form_image_blocks,
            fixed_raster_containers + graphic_blocks + raster_image_blocks,
            visible_raster_reader,
        )
    if any(
        info.raster_pair is not None and info.raster_pair[1] != info.bbox for info in analysis_source.raster_composite_infos
    ):
        from .raster_composites import prepare_backdrop_titles

        prepare_backdrop_titles(analysis_source, raster_image_blocks)
    if source.discarded_raster_forms:
        from .watermark_forms import outlined_grid_crops

        local_grid_crops = outlined_grid_crops(
            source,
            [
                block["bbox"]
                for block in table_blocks + form_image_blocks + graphic_blocks + raster_image_blocks + caption_graphics
            ],
        )
        graphic_blocks.extend(local_grid_crops)
        if layout_page is not None:
            layout_page.record_vector_visuals(block["bbox"] for block in local_grid_crops)
    vector_formula_blocks, claimed_vector_number_indices = _build_vector_formula_blocks(
        analysis_source,
        table_blocks
        + rule_code_blocks
        + code_blocks
        + form_image_blocks
        + graphic_blocks
        + raster_image_blocks
        + caption_graphics,
        claimed_line_indices
        | claimed_code_line_indices
        | claimed_form_line_indices
        | claimed_graphic_line_indices
        | claimed_raster_line_indices,
    )
    claimed_line_indices = (
        claimed_line_indices
        | claimed_code_line_indices
        | claimed_form_line_indices
        | claimed_graphic_line_indices
        | claimed_raster_line_indices
        | claimed_vector_number_indices
    )
    unclaimed_lines = [line for line in source.lines if line.source_index not in claimed_line_indices]
    if geometry_plan is not None:
        apply_line_geometry_repairs(
            unclaimed_lines,
            page_index=page_index,
            plan=geometry_plan,
            allow_y_trim=True,
        )
    next_source_index = (
        max(
            (line.source_index for line in source.lines),
            default=-1,
        )
        + 1
    )
    if geometry_plan is not None:
        repaired_line_bboxes = {line.source_index: line.bbox for line in source.lines}
        if repaired_char_bboxes is None:
            # 单页内部入口保留独立调用能力；文档主链路已提前按页建立索引。
            repaired_char_bboxes = {
                char_idx: repair.layout_bbox
                for (repair_page_index, char_idx), repair in geometry_plan.char_repairs.items()
                if repair_page_index == page_index
            }
        unclaimed_lines, resplits = _resplit_native_visual_runs(
            unclaimed_lines,
            source.page_size,
            repaired_char_bboxes,
            source_index_start=next_source_index,
        )
        aligned_styles, aligned_links = _realign_repaired_text_evidence(
            style_lines or [],
            link_lines or [],
            repaired_line_bboxes,
            resplits,
        )
        if style_lines is not None and aligned_styles is not style_lines:
            style_lines[:] = aligned_styles
        if link_lines is not None and aligned_links is not link_lines:
            link_lines[:] = aligned_links
        next_source_index = max(
            next_source_index,
            max(
                (line.source_index for line in unclaimed_lines),
                default=-1,
            )
            + 1,
        )
    remaining_lines = _split_parallel_graphic_rule_rows(
        unclaimed_lines,
        source.drawing_lines,
        [block["bbox"] for block in (form_image_blocks + graphic_blocks + raster_image_blocks)],
        table_bboxes,
        source.page_size,
        source_index_start=next_source_index,
    )
    # 跨栏原生 run 在 X 校准后才能正确拆开，补认领这时才暴露出的图内标签。
    # 所有已确认内容图共享成员补认领：几何校准后才进入点阵图/矢量图的原生标签也不能重复输出。
    image_containers = caption_graphics + form_image_blocks + graphic_blocks + raster_image_blocks
    reclaimed = set()
    reclaimed_by_owner: dict[int, list[_LineItem]] = {}
    for line in remaining_lines:
        if line.semantic_type is not None or _is_strong_caption_text(line.text):
            continue
        ink = line.ink_bbox or line.bbox
        matches = [
            block
            for block in image_containers
            if _bbox_overlap_in_first(ink, block["bbox"]) >= 0.98
            and (
                _form_region_allows_line(source, line, block["bbox"])
                # 柱图等强绘图证据确认整体容器，允许由外部文本对象叠加的刻度/图例归入该图。
                or sum(
                    _bbox_area(core) for core in strong_graphic_bboxes if _bbox_overlap_in_first(core, block["bbox"]) >= 0.95
                )
                >= 0.25 * _bbox_area(block["bbox"])
            )
        ]
        if matches:
            owner = min(matches, key=lambda block: _bbox_area(block["bbox"]))
            reclaimed_by_owner.setdefault(id(owner), []).append(line)
            reclaimed.add(line.source_index)
    from .graphics import _image_members_to_content

    for owner in image_containers:
        members = reclaimed_by_owner.get(id(owner), [])
        if members:
            # 整批补认领的图内标签须按原生位置投影，不能沿 PDF 对象序逐条追加。
            projected = _image_members_to_content(members, source.page_size, spatial=True)
            owner["content"] = "\n".join(filter(None, [owner["content"], projected]))
            retain_line_members(owner, members, enabled=source.collect_layout_diagnostics)
    remaining_lines = [line for line in remaining_lines if line.source_index not in reclaimed]
    from .formulas import recover_aligned_derivation_rows, restore_equation_number_spacing, restore_leading_inline_fractions

    restore_equation_number_spacing(remaining_lines)

    derivation_blocks, remaining_lines = recover_aligned_derivation_rows(
        remaining_lines,
        source.drawing_lines,
        table_bboxes + [block["bbox"] for block in image_containers],
        source.page_size,
        diagnostics=layout_page is not None,
    )
    terminal_rows = terminal_triangle_rows(
        remaining_lines, table_bboxes + [block["bbox"] for block in image_containers], source.page_size, source.drawing_lines
    )
    # 断在公式上标或标点处的印刷行须在原生字形被压缩前整体拼回。
    inline_rows = {ids: row for ids, row in terminal_rows.items() if len(ids) > 2 or row.text.startswith((")", "]", "!"))}
    if inline_rows:
        remaining_lines = replace_terminal_rows(remaining_lines, inline_rows)
        terminal_rows = {ids: row for ids, row in terminal_rows.items() if ids not in inline_rows}
    _compact_prepared_lines(list(terminal_rows.values()), source.page_size, collect_layout_diagnostics=layout_page is not None)
    remaining_lines = restore_leading_inline_fractions(remaining_lines, source.drawing_lines, source.page_size)
    canonical_formula_source_lines = (
        [
            replace(
                line,
                chars=list(line.chars),
                inline_math_regions=list(line.inline_math_regions),
                layout_glyph_ranges=glyph_ranges(line.chars) if layout_page is not None else b"",
            )
            for line in remaining_lines
        ]
        if geometry_plan is not None and geometry_plan.document_style_anomaly
        else []
    )
    early_visual_bboxes = [
        block["bbox"] for block in caption_graphics + form_image_blocks + graphic_blocks + raster_image_blocks
    ]
    _mark_native_caption_starts(remaining_lines)
    from .title_analysis.native_boundaries import classify_bilingual_term_bands, classify_appendix_title_bands

    classify_bilingual_term_bands(remaining_lines)
    classify_appendix_title_bands(remaining_lines, source.page_size)
    _mark_emphasized_quote_prose(remaining_lines)
    group_native_inline_formula_prose(
        remaining_lines,
        [
            (block["bbox"], block["_inline_formula_prose_sources"])
            for block in vector_formula_blocks
            if block.get("_inline_formula_prose_sources")
        ],
    )
    _classify_native_display_resets(
        remaining_lines,
        source.page_size,
        early_visual_bboxes,
        table_bboxes,
        page_index=page_index,
        reference_lines=source.lines,
    )
    from .native_cjk_bands import restore_native_cjk_bands

    restore_native_cjk_bands(remaining_lines, source.page_size, early_visual_bboxes + table_bboxes, page_index)
    _classify_image_footnotes(remaining_lines, early_visual_bboxes, table_bboxes, source.drawing_lines, source.page_size)
    from .title_analysis.native_boundaries import protect_parallel_table_end_fields

    protect_parallel_table_end_fields(remaining_lines, table_bboxes)
    early_footnote_groups = _classify_page_footnotes(
        remaining_lines,
        table_bboxes,
        source.drawing_lines,
        source.page_size,
        visual_bboxes=early_visual_bboxes,
        reference_lines=source.lines,
    )
    remaining_lines = merge_text_line_clusters(remaining_lines, source.page_size, table_bboxes)
    from .native_text import attach_interior_scripts

    remaining_lines = attach_interior_scripts(remaining_lines, source.page_size)
    seam_rows = script_seam_rows(remaining_lines, source.page_size)
    _compact_prepared_lines(list(seam_rows.values()), source.page_size, collect_layout_diagnostics=layout_page is not None)
    formula_candidate_lines = [line for line in remaining_lines if line.formula_candidate_only]
    remaining_lines = [line for line in remaining_lines if not line.formula_candidate_only]
    script_lines = detect_pdf_text_script_lines(
        remaining_lines,
        source.page_size,
        tight_bboxes or {},
        origins or {},
        all_chars=source.chars,
        drawing_lines=source.drawing_lines,
        _owned_inputs=_owned_script_inputs,
    )
    formula_lines = remaining_lines + formula_candidate_lines
    piecewise_conditions = _piecewise_condition_members(formula_lines)
    formula_crop_ink = _capture_formula_crop_ink(formula_lines)
    _compact_prepared_lines(remaining_lines, source.page_size, collect_layout_diagnostics=layout_page is not None)
    _compact_prepared_lines(formula_candidate_lines, source.page_size, collect_layout_diagnostics=layout_page is not None)
    prepared = _PreparedPage(
        page_size=source.page_size,
        remaining_lines=remaining_lines,
        table_bboxes=table_bboxes,
        drawing_lines=source.drawing_lines,
        fixed_blocks=(
            rule_code_blocks
            + table_annotation_blocks
            + table_blocks
            + code_blocks
            + form_image_blocks
            + graphic_blocks
            + raster_image_blocks
            + vector_formula_blocks
            + derivation_blocks
            + detached_equations
            + caption_graphics
            + early_index_blocks
        ),
        terminal_rows=terminal_rows,
        preserve_non_title_roles=preserve_non_title_roles,
        canonical_formula_source_lines=canonical_formula_source_lines,
        script_lines=script_lines,
        formula_candidate_lines=formula_candidate_lines,
        formula_ink_bboxes=_unmapped_formula_ink_bboxes(source.chars),
        formula_crop_ink=formula_crop_ink,
        script_seams=seam_rows,
        piecewise_conditions=piecewise_conditions,
        table_body_profile_lines=(
            [
                replace(line, chars=[], inline_math_regions=[])
                for line in source.lines
                if any(_bbox_overlap_in_first(line.bbox, bounds) >= 0.9 for bounds in table_bboxes)
            ]
            if len(remaining_lines) <= 6 and table_bboxes
            else []
        ),
        page_footnote_groups=early_footnote_groups,
        deferred_filled_regions=deferred_filled_regions,
        deferred_raster_captions=source.raster_caption_rows,
        bullet_paths=tuple(
            info
            for info in source.path_infos
            if info.fill_visible and not info.stroke_visible and not info.rectangle_bboxes and 8 <= info.segment_count <= 100
        ),
    )
    _classify_page_auxiliary_text(prepared)
    return prepared


def _restore_closed_seam_paragraphs(blocks, seams, build_text):
    """两段每一行的源编号和文本均配对时才重建，保留其他块及原有阅读序。"""
    for left in blocks.copy():
        left_rows = left.get("_text_lines", [])
        if left["type"] != "text" or len(left_rows) < 2 or left not in blocks:
            continue
        for right in blocks:
            right_rows = right.get("_text_lines", [])
            if right is left or right["type"] != "text" or len(right_rows) != len(left_rows):
                continue
            joined = [seams.get((a.source_index, a.text, b.source_index, b.text)) for a, b in zip(left_rows, right_rows)]
            if any(row is None for row in joined):
                continue
            if any(abs(row.bbox[0] - joined[0].bbox[0]) > 0.5 * row.effective_height for row in joined):
                continue
            replacement = build_text(joined)
            if len(replacement) == 1 and replacement[0]["type"] == "text":
                blocks[blocks.index(left)] = replacement[0]
                blocks.remove(right)
                break


_NUMBERED_RUN_IN = re.compile(r"^(?:Theorem|Example|Lemma|Definition|Remark)\s+(?:[A-Z]\.)?\d+(?:\.\d+)*\.\s+(?=\S)", re.I)


def _compact_prepared_lines(
    lines: list[_LineItem],
    page_size: tuple[float, float],
    *,
    collect_layout_diagnostics: bool = False,
) -> None:
    """缓存后续仍需的字符尺度并释放字符字典，限制跨页阶段内存占用。"""

    by_source = None
    for line in lines:
        cjk = [char for char in line.chars or [] if re.fullmatch(r"[\u4e00-\u9fff]", char.get("char", ""))]
        if cjk:
            font = cjk[0].get("font") or {}
            line.native_cjk_style = (
                str(font.get("name", "")),
                int(font.get("flags") or 0),
                float(font.get("weight") or 0),
                statistics.median(char["bbox"][3] - char["bbox"][1] for char in cjk),
            )
        if line.median_glyph_width is None:
            line.median_glyph_width = _median_native_glyph_width(line, page_size)
        line.starts_lowercase = line.text.lstrip()[:1].islower()
        visible = [
            c["char_idx"]
            for c in line.chars
            if c.get("char_idx") is not None and c.get("char", "").strip() and not c.get("is_generated")
        ]
        if visible:
            line.paint_samples = tuple(visible[i] for i in (0, len(visible) // 2, len(visible) - 1))
        # 释放字符前冻结脚注首标的几何证据，供后续分项使用。
        line.footnote_marker_start = line.footnote_marker_start or _has_leading_footnote_superscript(line)
        line.native_math_words = _native_math_word_fragments(line)
        if collect_layout_diagnostics:
            line.layout_glyph_ranges = glyph_ranges(line.chars)
        if line.chars and line.angle == 0:
            first = next((c for c in line.chars if c.get("char", "").strip()), {})
            last = next((c for c in reversed(line.chars) if c.get("char", "").strip()), {})
            first_font, last_font = first.get("font") or {}, last.get("font") or {}
            line.edge_fonts = (
                (first_font["name"], first_font.get("flags", 0)) if first_font.get("name") else None,
                (last_font["name"], last_font.get("flags", 0)) if last_font.get("name") else None,
            )
        prefix = _NUMBERED_RUN_IN.match(line.text)
        line.numbered_run_in_lead = bool(prefix)
        if prefix:
            if by_source is None:
                by_source = {item.source_index: item for item in lines}
            following = by_source.get(line.source_index + 1)
            line.two_line_run_in_candidate = (
                following is not None
                and following.text[:1].islower()
                and not line.text.rstrip().endswith((".", "!", "?", ":", ";"))
                and len(re.findall(r"\b[A-Za-z]{2,}\b", line.text[prefix.end() :])) >= 4
            )
        _freeze_wrapped_bold_title_evidence(line, page_size)
        line.chars.clear()


def _rebuild_canonical_formula_blocks(
    prepared: _PreparedPage,
    excluded_source_indices: set[int],
) -> list[dict[str, Any]]:
    """从容器认领后的未合并行重放 canonical 公式路径，避免 loose 行高改变公式成员顺序。"""

    replay_lines = [
        replace(
            line,
            chars=list(line.chars),
            style_scale_repaired=True,
            inline_math_regions=list(line.inline_math_regions),
        )
        for line in prepared.canonical_formula_source_lines
        if line.source_index not in excluded_source_indices
    ]
    replay_lines = _merge_same_baseline_text_lines(
        replay_lines,
        prepared.page_size,
        prepared.table_bboxes,
    )
    replay_lines = _merge_overlapping_inline_text_clusters(
        replay_lines,
        prepared.page_size,
        prepared.table_bboxes,
    )
    replay_lines = _merge_same_baseline_text_lines(
        replay_lines,
        prepared.page_size,
        prepared.table_bboxes,
    )
    formula_candidate_lines = [line for line in replay_lines if line.formula_candidate_only]
    replay_lines = [line for line in replay_lines if not line.formula_candidate_only]
    formula_input = _restore_dense_split_visual_rows(
        replay_lines + formula_candidate_lines,
        prepared.page_size,
        prepared.table_bboxes,
    )
    formula_input = _merge_same_baseline_text_lines(
        formula_input,
        prepared.page_size,
        prepared.table_bboxes,
    )
    blocks, _remaining_lines = _build_formula_like_blocks(
        formula_input,
        prepared.table_bboxes,
        prepared.page_size,
        drawing_lines=prepared.drawing_lines,
        crop_ink=prepared.formula_crop_ink,
        piecewise_conditions=prepared.piecewise_conditions,
        terminal_rows=prepared.terminal_rows,
        visual_bboxes=[b["bbox"] for b in prepared.fixed_blocks if b["type"] == "image"],
    )
    return blocks


def _formula_block_inventory(
    blocks: list[dict[str, Any]],
) -> list[tuple[float, float, float, float]]:
    """返回公式重放与正常路径可比较的稳定 bbox 库存。"""

    return sorted(
        tuple(float(value) for value in block["bbox"])
        for block in blocks
        if block.get("type") == "equation" and isinstance(block.get("bbox"), (list, tuple)) and len(block["bbox"]) == 4
    )


def _apply_post_aggregation_tight_bboxes(
    blocks: list[dict[str, Any]],
    page_size: tuple[float, float],
) -> None:
    """在 block 聚合完成后应用 tight+1pt 框，并同步最终公开行框。"""

    for block in blocks:
        candidate_bbox = _coerce_bbox(
            block.pop("_tight_output_bbox", None),
        )
        output_line_bboxes = block.pop(
            "_local_output_line_bboxes",
            None,
        )
        output_bbox_repaired = block.pop(
            "_output_bbox_repaired",
            False,
        )
        if output_bbox_repaired is True and isinstance(output_line_bboxes, list) and output_line_bboxes:
            local_bboxes = [_coerce_bbox(value) for value in output_line_bboxes]
            if all(value is not None for value in local_bboxes):
                resolved_local_bboxes = [value for value in local_bboxes if value is not None]
                block["_local_line_bboxes"] = resolved_local_bboxes
                angle = int(block.get("angle", 0) or 0) % 360
                candidate_bbox = _bbox_union_many(
                    [
                        _rotate_bbox_from_upright(
                            value,
                            page_size,
                            angle,
                        )
                        for value in resolved_local_bboxes
                    ]
                )
        clipped_bbox = _clip_bbox(candidate_bbox, page_size)
        if clipped_bbox is not None:
            block["bbox"] = clipped_bbox


@_font_family_page_scope
@_formula_fresh_page_scope
def _terminal_sentence_predecessor(blocks, touched, sources, host):
    """被误升为标题的齐栏小写续句，须与未完段落源序紧邻且具有正常基线间距。"""
    if host.baseline is None or not host.text[:1].islower() or not any(blocks[i]["type"] == "paragraph_title" for i in touched):
        return None
    if any(line.source_index not in sources for i in touched for line in blocks[i]["_text_lines"]):
        return None
    em = host.effective_height
    for i, block in enumerate(blocks):
        if block["type"] != "text" or not (lines := block.get("_text_lines")):
            continue
        last = max(lines, key=lambda line: line.source_index)
        if (
            last.source_index + 1 == min(sources)
            and last.baseline is not None
            and 0.8 * em <= host.baseline - last.baseline <= 1.9 * em
            and abs(block["bbox"][0] - host.bbox[0]) <= 0.5 * em
            and abs(last.bbox[2] - host.bbox[2]) <= em
            and str(block.get("content", "")).rstrip()[-1:].isalpha()
        ):
            return i
    return None


def _join_terminal_text_blocks(blocks, rows):
    """结束符与句尾均在正文时，只在已有段内重排；独立结束符不参与重新分栏。"""
    from .text_assembly.continuity import _reassemble_member_lines

    for sources, host in rows.items():
        touched = [
            i
            for i, block in enumerate(blocks)
            if block["type"] in {"text", "paragraph_title"}
            and any(line.source_index in sources for line in block.get("_text_lines", ()))
        ]
        members = [line for i in touched for line in blocks[i]["_text_lines"]]
        if not sources <= {line.source_index for line in members} or not any(line.text.strip() == "▲" for line in members):
            continue
        if any(line.source_index > max(sources) for line in members):
            continue
        previous = _terminal_sentence_predecessor(blocks, touched, sources, host)
        if previous is not None:
            touched = sorted([previous, *touched])
            members = [line for i in touched for line in blocks[i]["_text_lines"]]
        merged = _merge_internal_text_block_group(blocks, touched)
        # 扩宽末行不应使外接矩形吞进上一行其他独立块。
        if any(
            _bbox_overlap_in_first(other["bbox"], merged["bbox"]) >= 0.9
            and all(_bbox_overlap_in_first(other["bbox"], blocks[i]["bbox"]) < 0.85 for i in touched)
            for j, other in enumerate(blocks)
            if j not in touched
        ):
            continue
        merged["type"] = "text"
        retained = [line for line in members if line.source_index not in sources]
        retained.append(host)
        merged["_text_lines"] = retained
        merged["content"] = _reassemble_member_lines(retained)
        for key in ("_local_line_bboxes", "_local_output_line_bboxes"):
            geometry = []
            for i in touched:
                lines = blocks[i]["_text_lines"]
                boxes = blocks[i].get(key, ())
                if len(lines) != len(boxes):
                    break
                geometry.extend(box for line, box in zip(lines, boxes) if line.source_index not in sources)
            else:
                owned = [
                    box
                    for i in touched
                    for line, box in zip(blocks[i]["_text_lines"], blocks[i][key])
                    if line.source_index in sources
                ]
                merged[key] = geometry + [_bbox_union_many(owned)]
        blocks[touched[0]] = merged
        for i in reversed(touched[1:]):
            blocks.pop(i)


def _finalize_prepared_page(
    prepared: _PreparedPage,
    page_index: int,
    *,
    paint_reader=None,
    canonical_body_profile: _DocumentBodyProfile | None = None,
    document_body_profile: _DocumentBodyProfile | None = None,
    document_title_profile: _DocumentTitleProfile | None = None,
    layout_page: LayoutDiagnosticPage | None = None,
) -> list[dict[str, Any]]:
    """按预分类语义、公式、标题、正文的优先级完成单页文本并排序。"""

    semantic_lines = [line for line in prepared.remaining_lines if line.semantic_type is not None]
    unresolved_lines = [line for line in prepared.remaining_lines if line.semantic_type is None]
    container_bboxes = [block["bbox"] for block in prepared.fixed_blocks]
    index_blocks, unresolved_lines = _extract_index_blocks(
        unresolved_lines,
        prepared.page_size,
        container_bboxes,
        require_heading=True,
        collect_layout_diagnostics=layout_page is not None,
    )
    semantic_lines.extend(line for line in unresolved_lines if line.semantic_type is not None)
    formula_input = [
        *(line for line in unresolved_lines if line.semantic_type is None),
        *prepared.formula_candidate_lines,
    ]
    from .title_analysis.page_titles import _caption_continuation_sources

    prose_sources = _caption_continuation_sources(
        unresolved_lines, [block["bbox"] for block in prepared.fixed_blocks if block.get("type") in {"image", "table"}]
    )
    original_style_scale_state = {line.source_index: line.style_scale_repaired for line in formula_input}
    if prepared.canonical_formula_geometry:
        for line in formula_input:
            line.style_scale_repaired = True
    formula_input = _restore_dense_split_visual_rows(
        formula_input,
        prepared.page_size,
        prepared.table_bboxes,
    )
    formula_input = _merge_same_baseline_text_lines(
        formula_input,
        prepared.page_size,
        prepared.table_bboxes,
    )
    formula_blocks, remaining_lines = _build_formula_like_blocks(
        formula_input,
        prepared.table_bboxes,
        prepared.page_size,
        drawing_lines=prepared.drawing_lines,
        crop_ink=prepared.formula_crop_ink,
        piecewise_conditions=prepared.piecewise_conditions,
        terminal_rows=prepared.terminal_rows,
        visual_bboxes=[b["bbox"] for b in prepared.fixed_blocks if b["type"] == "image"],
    )
    if prepared.canonical_formula_geometry and prepared.canonical_formula_source_lines:
        canonical_formula_blocks = _rebuild_canonical_formula_blocks(
            prepared,
            {line.source_index for line in semantic_lines},
        )
        if _formula_block_inventory(
            canonical_formula_blocks,
        ) == _formula_block_inventory(formula_blocks):
            formula_blocks = canonical_formula_blocks
    prepared.canonical_formula_source_lines.clear()
    prepared.formula_crop_ink = None
    _attach_unmapped_formula_ink(formula_blocks, prepared.formula_ink_bboxes)
    if prepared.canonical_formula_geometry:
        for line in remaining_lines:
            line.style_scale_repaired = original_style_scale_state.get(
                line.source_index,
                line.style_scale_repaired,
            )
    fallback_index_blocks, remaining_lines = _extract_index_blocks(
        remaining_lines,
        prepared.page_size,
        container_bboxes,
        collect_layout_diagnostics=layout_page is not None,
    )
    index_blocks.extend(fallback_index_blocks)
    semantic_lines.extend(line for line in remaining_lines if line.semantic_type is not None)
    remaining_lines = [line for line in remaining_lines if line.semantic_type is None]
    if prepared.preserve_non_title_roles:
        from .watermark_forms import protect_equation_fragments

        protect_equation_fragments(
            semantic_lines + remaining_lines,
            [block["bbox"] for block in formula_blocks],
            source_lines=prepared.remaining_lines,
        )
    title_container_bboxes = [
        block["bbox"] for block in prepared.fixed_blocks if not isinstance(block.get("_inline_visual_row_id"), int)
    ]
    if page_index == 0:
        group_front_matter_lines(remaining_lines, prepared.page_size)
    caption_container_bboxes = [block["bbox"] for block in prepared.fixed_blocks if block.get("type") in {"image", "code"}]
    remaining_lines = _restore_inline_fraction_sentences(remaining_lines, prepared.drawing_lines, prepared.page_size)
    remaining_lines = _restore_split_calculation_rows(
        remaining_lines,
        prepared.page_size,
        prepared.formula_ink_bboxes,
        formula_blocks,
        title_container_bboxes,
    )
    _classify_explicit_section_titles(
        remaining_lines,
        prepared.page_size,
        container_bboxes=title_container_bboxes,
        document_body_profile=document_body_profile,
    )
    _classify_inline_typography_reset_titles(
        remaining_lines,
        prepared.page_size,
        container_bboxes=title_container_bboxes,
        document_body_profile=document_body_profile,
    )
    _classify_body_height_section_titles(
        remaining_lines,
        prepared.page_size,
        container_bboxes=title_container_bboxes,
        document_body_profile=document_body_profile,
        page_index=page_index,
    )
    prose_sources.update(line.source_index for line in remaining_lines if line.paragraph_terminal and line.text.endswith("▲"))
    _classify_page_titles(
        remaining_lines,
        prepared.page_size,
        page_index=page_index,
        container_bboxes=title_container_bboxes,
        caption_container_bboxes=caption_container_bboxes,
        prose_sources=prose_sources,
        document_body_profile=document_body_profile,
        document_title_profile=document_title_profile,
    )
    from .title_analysis.native_boundaries import suppress_continuous_sentence_titles

    suppress_continuous_sentence_titles(remaining_lines)
    _promote_noninitial_document_title_band(
        remaining_lines,
        prepared.page_size,
        page_index=page_index,
        container_bboxes=title_container_bboxes,
        document_body_profile=(canonical_body_profile or document_body_profile),
        title_candidate_source_indices={
            line.source_index for line in remaining_lines if line.semantic_type == "paragraph_title"
        },
    )
    remaining_lines = semantic_lines + remaining_lines
    semantic_lines = []
    if page_index == 0:
        for line in remaining_lines:
            if line.text.strip().casefold() in {"abstract", "摘要"}:
                line.semantic_type = "paragraph_title"
    _demote_runin_title_fragments(remaining_lines, prepared.page_size)
    _demote_regular_repeated_item_titles(remaining_lines, document_body_profile)
    from .title_analysis.panels import classify_panel_titles

    classify_panel_titles(remaining_lines, caption_container_bboxes, prepared.page_size[0])
    _classify_bold_numbered_heading_rows(
        remaining_lines,
        prepared.page_size,
        title_container_bboxes,
        **({"respect_protected_roles": True} if prepared.preserve_non_title_roles else {}),
    )
    restore_hanging_title_rows(remaining_lines)
    remaining_lines = _restore_wrapped_bold_title_tails(remaining_lines, prepared.page_size)
    _restore_short_heading_with_image_displaced_prose(
        remaining_lines, [block["bbox"] for block in prepared.fixed_blocks if block.get("type") == "image"]
    )
    _classify_short_cjk_section_leads(remaining_lines)
    remaining_lines = _merge_metric_heading_fragments(remaining_lines, prepared.page_size)
    if paint_reader:
        # 只为可能被连接的语义行批读颜色，三处可见墨迹一致才使用颜色边界。
        semantic = [
            line
            for line in semantic_lines + remaining_lines
            if line.semantic_type in {"paragraph_title", "doc_title"} and line.paint_samples
        ]
        if len(semantic) > 1:
            colors = paint_reader(page_index, [i for line in semantic for i in line.paint_samples])
            for line in semantic:
                samples = [colors.get(i) for i in line.paint_samples]
                if samples[0] and samples[0][3] and len(set(samples)) == 1:
                    line.dominant_rgb = samples[0][:3]
    remaining_lines = _merge_title_resolved_visual_rows(
        remaining_lines,
        prepared.page_size,
    )
    remaining_lines = _merge_post_semantic_text_runs(
        remaining_lines,
        prepared.page_size,
        prepared.table_bboxes,
    )
    group_reference_lines(remaining_lines, prepared)
    if page_index == 0:
        group_front_matter_lines(remaining_lines, prepared.page_size)

    def build_text(lines):
        """按相同的页面障碍与样式配置组装正文及已证明的续行。"""
        return _build_text_blocks(
            lines,
            prepared.table_bboxes,
            prepared.page_size,
            prepared.drawing_lines,
            equation_bboxes=[b.get("_tight_output_bbox", b["bbox"]) for b in formula_blocks],
            page_footnote_groups=prepared.page_footnote_groups,
            page_index=page_index,
            visual_bboxes=[block["bbox"] for block in prepared.fixed_blocks if block.get("type") == "image"],
            layout_page=layout_page,
        )

    text_blocks = build_text(semantic_lines + remaining_lines)
    if prepared.script_seams:
        _restore_closed_seam_paragraphs(text_blocks, prepared.script_seams, build_text)
    text_blocks = merge_overlapping_member_blocks(text_blocks, prepared.page_size)
    if prepared.terminal_rows:
        _join_terminal_text_blocks(text_blocks, prepared.terminal_rows)
    text_blocks = _merge_multiline_title_blocks(text_blocks)
    text_blocks = _merge_front_matter_column_blocks(
        text_blocks,
        prepared.page_size,
        page_index=page_index,
    )
    text_blocks = _merge_image_caption_text_blocks(
        text_blocks,
        [block["bbox"] for block in prepared.fixed_blocks if block.get("type") == "image"],
        [
            block["bbox"]
            for block in prepared.fixed_blocks
            if block.get("type") == "table" and block.get("_native_numeric_grid")
        ],
    )
    text_blocks = _merge_fragmented_header_blocks(text_blocks)
    text_blocks = _restore_caption_wrap_text(
        text_blocks,
        [block["bbox"] for block in prepared.fixed_blocks if block.get("type") == "image"],
        prepared.page_size,
    )
    text_blocks = _merge_repeated_compact_title_continuations(
        text_blocks,
        prepared.page_size,
    )
    text_blocks = _split_labeled_visual_note_blocks(
        text_blocks, [block["bbox"] for block in prepared.fixed_blocks if block.get("type") == "image"]
    )
    from .local_lists import split_local_list_blocks

    text_blocks = split_local_list_blocks(text_blocks, prepared.bullet_paths)
    absolute_blocks = prepared.fixed_blocks + formula_blocks + index_blocks + text_blocks
    if prepared.deferred_filled_regions:
        from .graphics import materialize_deferred_filled_regions

        materialize_deferred_filled_regions(
            absolute_blocks,
            prepared.deferred_filled_regions,
            prepared.page_size,
            collect_layout_diagnostics=layout_page is not None,
        )
    recover_image_annotation_bands(absolute_blocks, prepared.page_size, prepared.drawing_lines)
    reconcile_display_peers(
        absolute_blocks, formula_blocks, prepared.page_size, prepared.drawing_lines, prepared.formula_ink_bboxes
    )
    _absorb_nested_equations(absolute_blocks)
    _apply_post_aggregation_tight_bboxes(
        absolute_blocks,
        prepared.page_size,
    )
    if prepared.deferred_raster_captions:
        materialize_deferred_raster_captions(absolute_blocks, prepared.page_size, prepared.deferred_raster_captions)
    visual_annotation_regions = _classify_and_bind_visual_annotations(
        absolute_blocks,
        prepared.page_size,
        merge_text_block_group=_merge_internal_text_block_group,
    )
    sorted_blocks = _sort_blocks_with_visual_row_groups(
        absolute_blocks,
        prepared.page_size,
        visual_annotation_regions=visual_annotation_regions,
    )
    sorted_blocks = _preserve_narrow_graphic_column_order(sorted_blocks, prepared.page_size)
    sorted_blocks = order_body_above_reference_band(sorted_blocks, prepared)
    # 首页机构编号按物理行排列，避免长机构行使 XY-cut 将短机构先后顺序交错。
    front_matter = iter(
        sorted(
            (block for block in sorted_blocks if (block.get("_reference_group") or 0) < 0),
            key=lambda block: block["bbox"][1],
        )
    )
    sorted_blocks = [next(front_matter) if (block.get("_reference_group") or 0) < 0 else block for block in sorted_blocks]
    if any("_callout_underlay" in block for block in sorted_blocks):
        # 正文排段及卡片阅读序已经完毕，底图紧靠原来的独立说明图入列。
        sorted_blocks = [item for block in sorted_blocks for item in (block.pop("_callout_underlay", None), block) if item]
    if any(block.get("_deferred_backdrop_titles") is not None for block in sorted_blocks):
        from .raster_composites import materialize_backdrop_titles

        sorted_blocks = materialize_backdrop_titles(sorted_blocks)
    sorted_blocks = _order_code_marker_companions(sorted_blocks)
    output = []
    for block in sorted_blocks:
        if (normalized := _normalize_output_block(block, prepared.page_size)) is not None:
            if layout_page is not None:
                retain_glyph_members(normalized, block_glyphs(block))
            output.append(normalized)
    return output


def _preserve_narrow_graphic_column_order(blocks: list[dict[str, Any]], page_size: tuple[float, float]) -> list[dict[str, Any]]:
    """同栏子图合并不应把另一栏的图表插进连续正文；跨栏页面继续使用原排序。"""
    if not any(block.get("_caption_graphic") for block in blocks):
        return blocks
    width = page_size[0]
    marginals = {"header", "footer", "page_number", "aside_text"}
    content = [block for block in blocks if block["type"] not in marginals]
    body = [block for block in content if block["type"] == "text" and len(block.get("_text_lines", [])) >= 2]
    layout = build_layout_evidence([line for block in body for line in block["_text_lines"]], page_size)
    if len(layout.lanes) < 2 or len(body) < 3:
        return blocks
    corridors = {id(block): layout.corridor(block["bbox"]) for block in content}
    if any(c is None or c == (0.0, width) for c in corridors.values()):
        return blocks
    ordered = iter(sorted(content, key=lambda block: (corridors[id(block)][0], block["bbox"][1], block["bbox"][0])))
    return [block if block["type"] in marginals else next(ordered) for block in blocks]


def _analyze_page_source(source: _PageSource) -> list[dict[str, Any]]:
    """兼容单页测试入口；单页不凭边缘位置猜测页眉、页脚或页码。"""

    if not source.lines and not source.image_bboxes and not source.signature_bboxes:
        return []
    return _finalize_prepared_page(_prepare_page_source(source), page_index=0)


def _numbered_panel_row_regions(
    regions: list[list[dict[str, Any]]], body_blocks: list[dict[str, Any]]
) -> list[list[dict[str, Any]]]:
    """连续图号及重复行列位置共同证明逐行面板网格；夹有正文或编号按栏排列时保留原栏序。"""
    panels = []
    for region in regions:
        captions = [member for member in region if member.get("type") == "caption"]
        bodies = [member for member in region if member.get("type") == "image"]
        if len(captions) != 1 or len(bodies) != 1:
            continue
        caption = captions[0]
        match = re.match(r"^\s*(?:图|Figure\s*|Fig\.?\s*)(\d+)(?:\s|[:：.])", str(caption.get("content", "")), re.I)
        if match is None or caption["bbox"][1] > bodies[0]["bbox"][1]:
            continue
        panels.append((region, caption, int(match.group(1))))
    if len(panels) < 4:
        return regions
    em = statistics.median(panel[1]["bbox"][3] - panel[1]["bbox"][1] for panel in panels)
    if em <= 0:
        return regions
    rows = []
    for panel in sorted(panels, key=lambda item: (item[1]["bbox"][1], item[1]["bbox"][0])):
        if not rows or abs(panel[1]["bbox"][1] - rows[-1][0][1]["bbox"][1]) > 0.75 * em:
            rows.append([])
        rows[-1].append(panel)
    if len(rows) < 2 or not all(2 <= len(row) == len(rows[0]) <= 3 for row in rows):
        return regions
    rows = [sorted(row, key=lambda item: item[1]["bbox"][0]) for row in rows]
    ordered = [panel for row in rows for panel in row]
    if [panel[2] for panel in ordered] != list(range(ordered[0][2], ordered[0][2] + len(ordered))):
        return regions
    if any(
        abs(panel[1]["bbox"][0] - rows[0][column][1]["bbox"][0]) > 0.75 * em
        for row in rows[1:]
        for column, panel in enumerate(row)
    ):
        return regions
    members = [member for panel in panels for member in panel[0]]
    member_ids = {id(member) for member in members}
    bounds = _bbox_union_many([member["bbox"] for member in members])
    if any(
        id(block) not in member_ids
        and block.get("type") in {"text", "paragraph_title", "doc_title", "table", "equation", "code"}
        and _bbox_axis_overlap_ratio(block["bbox"], bounds, axis="x") >= 0.1
        and _bbox_axis_overlap_ratio(block["bbox"], bounds, axis="y") >= 0.1
        for block in body_blocks
    ):
        return regions
    selected = {id(panel[0]) for panel in panels}
    return [
        *[region for region in regions if id(region) not in selected],
        *[[member for panel in row for member in panel[0]] for row in rows],
    ]


def _period_table_side_number(block: dict, bounds: BBox, last_y: float, page_size: tuple[float, float]) -> bool:
    """金额表页的独立页脚数码留在正文之后，保留其原文字块和字串。"""
    if block.get("type") != "text" or block.get("angle", 0) != 0:
        return False
    bbox = _coerce_bbox(block.get("bbox"))
    width, height = page_size
    if bbox is None or bbox[1] < max(0.92 * height, last_y) or bbox[2] - bbox[0] > 0.025 * width:
        return False
    if not (bbox[2] < min(0.1 * width, bounds[0] - 0.02 * width) or bbox[0] > max(0.9 * width, bounds[2] + 0.02 * width)):
        return False
    number = "".join(block.get("content", "").split())
    return len(number) <= 4 and number.isdecimal()


def _run_in_layout_median_width(blocks: list[dict[str, Any]]) -> float | None:
    """编号引导行和后续正文各贡献一个排版宽度，使语义并段不改变远处的跨栏判定。"""
    widths = []
    for block in blocks:
        lines = block.get("_text_lines")
        if lines and len(lines) > 1 and lines[0].numbered_run_in_start and not block.get("angle"):
            lead = lines[0].bbox
            body = _bbox_union_many([line.bbox for line in lines[1:]])
            widths.extend((lead[2] - lead[0], body[2] - body[0]))
        else:
            widths.append(block["bbox"][2] - block["bbox"][0])
    if len(widths) == len(blocks):
        return None
    # 只有段首合并使同行分式越过跨栏阈值时才校正，孤立的显示公式仍按其真实宽度排序。
    median_width = statistics.median(widths)
    lower = DEFAULT_BETA * statistics.median(block["bbox"][2] - block["bbox"][0] for block in blocks)
    upper = DEFAULT_BETA * median_width
    equations = [block["bbox"] for block in blocks if block["type"] == "equation"]
    for box in equations:
        if lower <= box[2] - box[0] < upper and any(
            0 <= box[0] - left[2] <= min(box[3] - box[1], left[3] - left[1])
            and _bbox_axis_overlap_ratio(box, left, axis="y") >= 0.75
            for left in equations
        ):
            return median_width
    return None


def _sort_blocks_with_visual_row_groups(
    blocks: list[dict[str, Any]],
    page_size: tuple[float, float],
    *,
    visual_annotation_regions: list[list[dict[str, Any]]] | None = None,
) -> list[dict[str, Any]]:
    """把视觉注释区域和拆分粗行包装成虚拟项排序，再按各自局部顺序展开。"""

    top_marginals: list[dict[str, Any]] = []
    bottom_marginals: list[dict[str, Any]] = []
    body_blocks: list[dict[str, Any]] = []
    local_page_height = page_size[1]
    period_tables = [block["bbox"] for block in blocks if block.get("_verified_period_table")]
    period_bounds = _bbox_union_many(period_tables) if period_tables else None
    last_y = (
        max(
            (
                block["bbox"][1]
                for block in blocks
                if block.get("bbox") and block.get("type") not in {"header", "footer", "page_footnote", "page_number"}
            ),
            default=0.0,
        )
        if period_bounds
        else 0.0
    )
    for block in blocks:
        block_type = block.get("type")
        bbox = block.get("bbox")
        if block_type == "header" or (
            block_type == "page_number" and isinstance(bbox, (list, tuple)) and _bbox_center_y(bbox) <= 0.5 * local_page_height
        ):
            top_marginals.append(block)
        elif block_type in {"footer", "page_footnote", "page_number"} or (
            period_bounds is not None and _period_table_side_number(block, period_bounds, last_y, page_size)
        ):
            bottom_marginals.append(block)
        else:
            body_blocks.append(block)

    body_index_by_identity = {id(block): index for index, block in enumerate(body_blocks)}
    region_groups: list[list[dict[str, Any]]] = []
    region_consumed_indices: set[int] = set()
    for region in visual_annotation_regions or []:
        indices = [body_index_by_identity[id(member)] for member in region if id(member) in body_index_by_identity]
        if len(indices) < 2 or any(index in region_consumed_indices for index in indices):
            continue
        members = [body_blocks[index] for index in indices]
        for member in members:
            member["_visual_annotation_region_member"] = True
        region_groups.append(members)
        region_consumed_indices.update(indices)

    region_groups = _numbered_panel_row_regions(region_groups, body_blocks)
    from .panel_order import numbered_step_member_groups, parallel_heading_panel_groups

    for group in parallel_heading_panel_groups(body_blocks, region_consumed_indices):
        region_groups.append([member for _, member in group])
        region_consumed_indices.update(index for index, _ in group)
    for group in numbered_step_member_groups(body_blocks, region_consumed_indices):
        region_groups.append([member for _, member in group])
        region_consumed_indices.update(index for index, _ in group)

    if any(block.get("_raster_card_label_bbox") is not None for block in body_blocks):
        from .raster_composites import card_row_groups

        for group in card_row_groups(body_blocks, region_consumed_indices):
            region_groups.append([member for _, member in group])
            region_consumed_indices.update(index for index, _ in group)

    inline_grouped_indices = _collect_inline_image_text_groups(
        body_blocks,
        excluded_indices=region_consumed_indices,
    )
    inline_consumed_indices = {index for indices in inline_grouped_indices.values() for index in indices}
    grouped_indices: dict[int, list[int]] = {}
    for index, block in enumerate(body_blocks):
        if index in region_consumed_indices or index in inline_consumed_indices:
            continue
        row_id = block.get("_single_run_row_id")
        if isinstance(row_id, int):
            grouped_indices.setdefault(row_id, []).append(index)

    virtual_groups: list[dict[str, Any]] = []
    consumed_indices: set[int] = set(region_consumed_indices | inline_consumed_indices)
    body_layout = build_layout_evidence(
        [
            line
            for block in body_blocks
            if block.get("type") == "text" and len(block.get("_text_lines", [])) >= 3
            for line in block["_text_lines"]
        ],
        page_size,
    )
    for members in region_groups:
        region_bbox = _bbox_union_many([member["bbox"] for member in members])
        sorting_bbox = region_bbox
        if len(body_layout.lanes) == 1:
            lane = body_layout.lanes[0]
            # 单栏独立小图占据整段阅读流；只扩展排序投影，真实裁图及成员边界不变。
            # 同高度仍有环绕正文时继续按局部几何切栏。
            if lane.left <= region_bbox[0] < region_bbox[2] <= lane.right and not any(
                other not in members
                and other.get("type") in {"text", "paragraph_title", "image", "table", "code"}
                and _bbox_axis_overlap_ratio(other["bbox"], region_bbox, axis="y") >= 0.1
                for other in body_blocks
            ):
                sorting_bbox = (lane.left, region_bbox[1], lane.right, region_bbox[3])
        virtual_groups.append(
            {
                "type": "_xycut_visual_annotation_region",
                "bbox": sorting_bbox,
                "angle": members[0].get("angle", 0),
                "content": "",
                "_members": members,
                "_visual_annotation_region": True,
            }
        )
    for row_id, indices in inline_grouped_indices.items():
        members = [body_blocks[index] for index in indices]
        virtual_groups.append(
            {
                "type": "_xycut_visual_row_group",
                "bbox": _bbox_union_many([member["bbox"] for member in members]),
                "angle": members[0].get("angle", 0),
                "content": "",
                "_members": members,
                "_inline_visual_row_id": row_id,
            }
        )
    for row_id, indices in grouped_indices.items():
        if len(indices) < 2:
            continue
        members = [body_blocks[index] for index in indices]
        virtual_group = {
            "type": "_xycut_visual_row_group",
            "bbox": _bbox_union_many([member["bbox"] for member in members]),
            "angle": members[0].get("angle", 0),
            "content": "",
            "_members": members,
        }
        virtual_groups.append(virtual_group)
        consumed_indices.update(indices)

    sortable_blocks = [block for index, block in enumerate(body_blocks) if index not in consumed_indices]
    sortable_blocks.extend(virtual_groups)
    sorted_payloads = sort_entries(sortable_blocks, root_median_width=_run_in_layout_median_width(sortable_blocks))
    output: list[dict[str, Any]] = []
    for payload in sorted_payloads:
        members = payload.get("_members")
        if not isinstance(members, list):
            output.append(payload)
            continue
        if payload.get("_visual_annotation_region") is True:
            output.extend(members)
            continue
        if isinstance(payload.get("_inline_visual_row_id"), int):
            members.sort(
                key=lambda member: _inline_visual_group_member_sort_key(
                    member,
                    page_size,
                )
            )
            output.extend(members)
            continue
        angle = int(payload.get("angle", 0) or 0) % 360
        members.sort(
            key=lambda member: (
                _rotate_bbox_to_upright(member["bbox"], page_size, angle)[0],
                _rotate_bbox_to_upright(member["bbox"], page_size, angle)[1],
            )
        )
        output.extend(members)
    output = _stabilize_overlapping_lane_order(output, page_size)
    from .title_analysis.native_boundaries import order_leading_title_bands

    output = order_leading_title_bands(output, page_size)
    from .formulas import order_equation_markers

    output = order_equation_markers(output)
    return [
        *_sort_marginal_blocks(top_marginals, page_size),
        *output,
        *_sort_marginal_blocks(bottom_marginals, page_size),
    ]


def _collect_inline_image_text_groups(
    body_blocks: list[dict[str, Any]],
    *,
    excluded_indices: set[int] | None = None,
) -> dict[int, list[int]]:
    """把复合图片与包含同一首行的正文块组成专用排序组。"""

    excluded_indices = excluded_indices or set()
    image_indices_by_row: dict[int, list[int]] = {}
    for index, block in enumerate(body_blocks):
        if index in excluded_indices:
            continue
        row_id = block.get("_inline_visual_row_id")
        if block.get("type") == "image" and isinstance(row_id, int):
            image_indices_by_row.setdefault(row_id, []).append(index)

    output: dict[int, list[int]] = {}
    consumed_text_indices: set[int] = set()
    for row_id, image_indices in sorted(image_indices_by_row.items()):
        text_indices = [
            index
            for index, block in enumerate(body_blocks)
            if index not in excluded_indices
            and index not in consumed_text_indices
            and block.get("type") == "text"
            and isinstance(block.get("_visual_row_ids"), set)
            and row_id in block["_visual_row_ids"]
        ]
        if not text_indices:
            continue
        output[row_id] = [*image_indices, *text_indices]
        consumed_text_indices.update(text_indices)
    return output


def _inline_visual_group_member_sort_key(
    block: dict[str, Any],
    page_size: tuple[float, float],
) -> tuple[float, float, int]:
    """按图片位置或正文首个局部行位置确定复合视觉行的组内顺序。"""

    local_line_bboxes = block.get("_local_line_bboxes")
    if block.get("type") == "text" and isinstance(local_line_bboxes, list) and local_line_bboxes:
        local_bbox = local_line_bboxes[0]
    else:
        angle = int(block.get("angle", 0) or 0) % 360
        local_bbox = _rotate_bbox_to_upright(
            block["bbox"],
            page_size,
            angle,
        )
    return (
        float(local_bbox[0]),
        float(local_bbox[1]),
        0 if block.get("type") == "image" else 1,
    )


def _sort_marginal_blocks(
    blocks: list[dict[str, Any]],
    page_size: tuple[float, float],
) -> list[dict[str, Any]]:
    """先按视觉中心聚合边缘同排块，再按行内 x 排序以消除字体框顶边抖动。"""

    notes = [block for block in blocks if block.get("type") == "page_footnote"]
    if len(notes) >= 2 and len(notes) == len(blocks):
        # 脚注是连续条目，沿不相交栏带读完一栏再换栏；页眉/页脚仍保持同排从左到右。
        return sort_entries(notes)
    if notes and len(notes) < len(blocks):
        ordered_notes = iter(_sort_marginal_blocks(notes, page_size))
        ordinary = _sort_marginal_blocks([block for block in blocks if block.get("type") != "page_footnote"], page_size)
        return [*ordered_notes, *ordinary]
    if len(blocks) < 2:
        return list(blocks)
    geometry = [
        (
            block,
            _rotate_bbox_to_upright(
                block["bbox"],
                page_size,
                int(block.get("angle", 0) or 0) % 360,
            ),
        )
        for block in blocks
    ]
    heights = [
        float(height)
        for block in blocks
        for height in block.get("_line_heights", [])
        if isinstance(height, (int, float)) and height > 0
    ]
    median_height = sorted(heights)[len(heights) // 2] if heights else 1.0
    rows: list[list[tuple[dict[str, Any], tuple[float, float, float, float]]]] = []
    for item in sorted(geometry, key=lambda value: _bbox_center_y(value[1])):
        target = next(
            (
                row
                for row in rows
                if abs(_bbox_center_y(item[1]) - sum(_bbox_center_y(member[1]) for member in row) / len(row))
                <= 0.75 * median_height
            ),
            None,
        )
        if target is None:
            rows.append([item])
        else:
            target.append(item)
    rows.sort(key=lambda row: sum(_bbox_center_y(member[1]) for member in row) / len(row))
    return [block for row in rows for block, _bbox in sorted(row, key=lambda member: member[1][0])]


def _stabilize_overlapping_lane_order(
    blocks: list[dict[str, Any]],
    page_size: tuple[float, float],
) -> list[dict[str, Any]]:
    """对同栏轻微重叠块按视觉中心纠正局部逆序，不改变跨栏主阅读顺序。"""

    output = list(blocks)
    for _pass_index in range(len(output)):
        changed = False
        for index in range(len(output) - 1):
            first = output[index]
            second = output[index + 1]
            if not _overlapping_lane_pair_is_inverted(first, second, page_size):
                continue
            output[index], output[index + 1] = second, first
            changed = True
        if not changed:
            break
    return output


def _overlapping_lane_pair_is_inverted(
    first: dict[str, Any],
    second: dict[str, Any],
    page_size: tuple[float, float],
) -> bool:
    """判断相邻块是否属于同一内部栏带且视觉中心顺序与当前结果相反。"""

    if first.get("_visual_annotation_region_member") or second.get("_visual_annotation_region_member"):
        return False
    first_interval = first.get("_lane_interval")
    second_interval = second.get("_lane_interval")
    if (
        not isinstance(first_interval, (list, tuple))
        or not isinstance(second_interval, (list, tuple))
        or len(first_interval) != 2
        or len(second_interval) != 2
        or first.get("_lane_is_span") != second.get("_lane_is_span")
        or int(first.get("angle", 0) or 0) % 360 != int(second.get("angle", 0) or 0) % 360
    ):
        return False
    first_bbox = _rotate_bbox_to_upright(
        first["bbox"],
        page_size,
        int(first.get("angle", 0) or 0) % 360,
    )
    second_bbox = _rotate_bbox_to_upright(
        second["bbox"],
        page_size,
        int(second.get("angle", 0) or 0) % 360,
    )
    line_heights = [
        float(height)
        for block in (first, second)
        for height in block.get("_line_heights", [])
        if isinstance(height, (int, float)) and height > 0
    ]
    tolerance = 0.75 * (min(line_heights) if line_heights else 1.0)
    same_lane = (
        abs(float(first_interval[0]) - float(second_interval[0])) <= tolerance
        and abs(float(first_interval[1]) - float(second_interval[1])) <= tolerance
    )
    vertical_overlap = min(first_bbox[3], second_bbox[3]) - max(
        first_bbox[1],
        second_bbox[1],
    )
    return (
        same_lane
        and _bbox_center_y(first_bbox) > _bbox_center_y(second_bbox) + 0.1 * tolerance
        and _bbox_axis_overlap_ratio(first_bbox, second_bbox, axis="x") >= 0.35
        and vertical_overlap >= 0.0
    )


def _normalize_output_block(
    block: dict[str, Any],
    page_size: tuple[float, float],
) -> dict[str, Any] | None:
    """在排序完成后将绝对 bbox 裁剪并归一化为 model_list 坐标。"""

    page_width, page_height = page_size
    bbox = _clip_bbox(_coerce_bbox(block.get("bbox")), page_size)
    if bbox is None or page_width <= 0 or page_height <= 0:
        return None
    content = block.get("content")
    if not isinstance(content, str):
        return None
    content = _sanitize_pdf_control_text(content, preserve_newlines=True)
    block_type = block.get("type")
    normalized_type = block_type if block_type in _OUTPUT_BLOCK_TYPES else "text"
    if normalized_type not in {"image", "equation", "header", "footer", "list"} and not content.strip():
        return None
    normalized_bbox = _normalize_bbox_to_unit(bbox, page_size)
    output_block: RawBlock = {
        "type": normalized_type,
        "bbox": normalized_bbox,
        "angle": 0 if normalized_type == "image" else int(block.get("angle", 0) or 0) % 360,
        "content": "" if normalized_type == "equation" else content,
    }
    if normalized_type == "code" and (language := block.get("guess_lang")):
        output_block["guess_lang"] = language
    if payload := block.get("_visible_raster_payload"):
        output_block["image_base64"] = payload
        output_block["_native_image_ready"] = True
    inline_math_regions = []
    for value in block.get("_inline_math_regions", []):
        raw_region = _coerce_bbox(value)
        if raw_region is None:
            continue
        region = _clip_bbox(raw_region, page_size)
        if region is not None:
            inline_math_regions.append(_normalize_bbox_to_unit(region, page_size))
    if inline_math_regions:
        output_block["_inline_math_regions"] = inline_math_regions
    if normalized_type in _LINE_METADATA_OUTPUT_TYPES:
        output_block["lines"] = _normalize_output_line_items(block, page_size)
    members = block.get("_text_lines", [])
    if members and members[0].reference_start is not None:
        output_block["_reference_start"] = members[0].reference_start
    if block.get("_protected_hard_break_before"):
        output_block["_paragraph_boundary"] = True
    parent_bbox = _coerce_bbox(block.get("_native_annotation_parent_bbox"))
    if parent_bbox is not None:
        output_block["_native_annotation_parent_bbox"] = _normalize_bbox_to_unit(parent_bbox, page_size)
    return output_block


def _normalize_output_line_items(
    block: dict[str, Any],
    page_size: tuple[float, float],
) -> list[dict[str, list[float]]]:
    """将 Flash 正向局部行框逆变换为页面坐标并归一化输出。"""

    local_line_bboxes = block.get("_local_line_bboxes")
    if not isinstance(local_line_bboxes, list):
        return []

    angle = int(block.get("angle", 0) or 0) % 360
    line_items: list[dict[str, list[float]]] = []
    for local_line_bbox in local_line_bboxes:
        try:
            raw_bbox = tuple(float(value) for value in local_line_bbox)
        except (TypeError, ValueError):
            return []
        coerced_bbox = _coerce_bbox(raw_bbox)
        if len(raw_bbox) != 4 or coerced_bbox is None or raw_bbox[2] <= raw_bbox[0] or raw_bbox[3] <= raw_bbox[1]:
            return []
        page_bbox = _clip_bbox(
            _rotate_bbox_from_upright(coerced_bbox, page_size, angle),
            page_size,
        )
        if page_bbox is None:
            return []
        line_items.append({"bbox": _normalize_bbox_to_unit(page_bbox, page_size)})
    return line_items
