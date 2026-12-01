"""按实测慢项和真实 PDF 的进程内缓存安排 loadgroup 工作单元。"""

from collections import Counter, defaultdict
from pathlib import Path

import pytest

CHUNK_SIZE = 120
_ROOT = Path(__file__).resolve().parents[1]
# 单项耗时长的用例独占工作单元，保留声明中的参数顺序。
_HEAVY_TESTS = (
    "tests/unittest/test_native_pdf_table_rotated_headers.py::test_full_catalog_rotated_row_headers_keep_reading_order",
    "tests/test_benchmark_export.py::test_export_benchmark_round_trip_and_baseline",
    "tests/unittest/test_flash_batch1_real_samples.py::test_deep_catalog_with_unreadable_info_keeps_catalog_pages_and_visible_content",
    "tests/unittest/test_flash_batch1_real_samples.py::test_real_deep_structure_catalog_keeps_all_pages_and_visible_content",
    "tests/unittest/test_native_pdf_table_scripts.py::test_real_native_table_scripts_are_precision_gated",
    "tests/unittest/test_pdf_form_containers.py::test_issue23_paper_preserves_body_tables_and_real_figures",
    "tests/unittest/test_native_pdf_table_demo_manifest.py::test_demo_sparse_table_confidence_manifest",
    "tests/unittest/test_flash_pdf_reviewed_history.py::test_reviewed_historical_pages_keep_content_order_types_and_bounds",
    "tests/test_format_matrix.py::test_all_native_formats_render_all_targets",
)
_HEAVY_RANK = {node: rank for rank, node in enumerate(_HEAVY_TESTS)}
_MODEL_RANK = {
    name: rank for rank, name in enumerate(("k2_treap", "nash_review", "nougat", "fornax", "frames_v1", "frames_v2"))
}
_CACHED_MODULES = {
    "test_flash_pdf_samples",
    "test_flash_review_20261011",
    "test_flash_review_20261004",
    "test_flash_review_20261008",
    "test_flash_pdf_scripts",
    "test_flash_pdf_semantics",
    "test_flash_table_grid_repairs",
    "test_flash_pdf_layout_repairs",
}
_REVIEW_MODULE = "tests/unittest/test_flash_review_20261003.py"

# 早期审阅用例将 _pages 的样本名写在断言中；参数化样本由 callspec 直接识别。
_REVIEW_DOCUMENTS = {
    "test_drying_instruction_keeps_its_second_line_in_one_paragraph": "review_121",
    "test_incubation_instruction_and_separate_instructor_note_have_distinct_boundaries": "review_122",
    "test_metric_calibration_preserves_complete_micropipette_instruction_and_number": "review_121",
    "test_metric_calibration_keeps_four_complete_bullet_entries_and_separate_supply_label": "review_122",
    "test_metric_calibration_separates_loading_step_note_and_bullet_introduction": "review_122",
    "test_native_two_column_reagent_table_keeps_physical_cells_and_internal_text_order": "review_121",
    "test_short_rule_real_footnote_keeps_body_outside": "short_separator",
    "test_book_caption_excludes_larger_body_paragraph_after_publication_line": "review_11",
    "test_parallel_book_images_keep_distinct_regions_and_centered_caption_tails": "review_12",
    "test_native_superscript_footnotes_remain_separate": "two_column_retrieval",
    "test_bibliographic_notes_keep_all_continuations_and_unique_numbers": "numbered_bibliographic_notes",
    "test_two_column_footnotes_follow_column_order": "numbered_bibliographic_notes",
    "test_full_width_same_size_footnote_has_number_indent_and_body_clearance": "review_38",
    "test_single_line_note_uses_native_ink_scale_when_line_metrics_are_wrong": "native_bars_39",
    "test_parallel_chart_groups_own_all_native_labels": "review_38",
    "test_wrapped_numbered_heading_keeps_its_unindented_last_line": "native_bars_39",
    "test_plain_marginal_number_and_word_do_not_form_equation": "short_separator",
    "test_explanatory_sentence_stays_outside_display_equation": "two_column_retrieval",
    "test_modeling_body_is_complete_and_following_display_formula_contains_its_number": "display_math_29",
    "test_two_numbered_url_footnotes_remain_complete_unique_entries": "review_142",
    "test_two_difference_and_limit_display_formulas_keep_fraction_extents_outside_prose": "review_143",
    "test_repeated_soil_layer_labels_start_separate_complete_body_paragraphs": "review_164",
    "test_grouped_tables_include_headers_without_overlapping_fragments": "two_column_retrieval",
    "test_sparse_key_value_table_contains_every_group_once": "two_column_retrieval",
    "test_bar_chart_labels_are_owned_once_and_caption_is_outside": "native_bars_39",
    "test_short_ruled_tables_use_caption_and_complete_rows_including_single_column": "review_197",
    "test_body_link_underline_does_not_start_page_footnote": "review_178",
    "test_body_paragraph_below_chart_is_not_page_footnote": "review_100",
    "test_repeated_appendix_table_captions_separate_each_independent_grid": "review_83",
    "test_two_digit_link_notes_are_separate_complete_entries": "review_46",
    "test_poster_contact_instruction_below_decoration_is_body_text": "review_103",
    "test_table_header_recovery_stops_at_previous_caption": "review_190",
    "test_appendix_multiline_heading_remains_one_title": "two_column_retrieval",
    "test_reviewed_retrieval_section_headings_are_complete_separate_titles": "two_column_retrieval",
    "test_three_column_small_labels_keep_equal_heading_status": "review_181",
    "test_metric_value_arrow_and_citation_keep_separate_companion_heading": "review_184",
    "test_same_style_short_heading_before_lettered_item_remains_complete": "review_69",
    "test_regular_material_and_numbered_procedure_items_are_not_headings": "review_169",
    "test_retrieval_italic_method_tail_completes_previous_paragraph_before_emphasized_start": "two_column_retrieval",
    "test_retrieval_caption_does_not_disable_indented_body_paragraph_boundary": "two_column_retrieval",
    "test_added_cation_blank_answer_column_is_preserved_as_complete_table": "review_165",
    "test_unruled_experiment_table_has_complete_four_column_header_and_three_rows": "review_117",
    "test_page_clipped_comparison_form_keeps_three_columns_wrapped_headers_and_blank_answers": "review_119",
    "test_captioned_fish_table_keeps_two_columns_and_spanning_header": "review_132",
    "test_ai_pack_open_table_keeps_headers_and_final_highlight_row_inside": "review_182",
    "test_table_dominated_slide_keeps_native_large_document_title": "review_182",
    "test_document_title_does_not_include_smaller_author_row": "two_column_retrieval",
    "test_multiple_bold_author_rows_are_not_document_title": "review_185",
    "test_shaded_header_tables_retain_sparse_numeric_rows_and_blank_cells": "review_127",
    "test_native_slide_table_takes_priority_over_duplicate_raster_background": "table_slide",
    "test_bold_section_headings_have_complete_members_and_boundaries": "two_column_retrieval",
    "test_index_retains_bold_when_font_weight_metadata_is_missing": "opaque_index_fonts",
    "test_pie_chart_side_caption_keeps_its_complete_explanation": "review_124",
    "test_macrofouler_caption_parenthetical_tail_stays_in_one_caption": "review_63",
    "test_labeled_chart_note_and_source_keep_distinct_semantic_boundaries": "review_56",
    "test_stacked_series_keep_all_native_numeric_labels_inside_the_chart": "review_36",
    "test_compound_header_cells_do_not_turn_known_tables_into_bar_charts": "review_81",
    "test_compound_bar_crop_excludes_complete_two_line_caption": "review_77",
    "test_small_styled_caption_tail_is_not_an_independent_heading": "review_140",
    "test_tiny_logo_caption_retains_last_word_and_precedes_following_heading": "review_151",
    "test_centered_credit_caption_ends_before_justified_body_reset": "review_173",
    "test_small_logo_caption_keeps_complete_publication_reference": "review_177",
    "test_centered_large_display_heading_above_image_remains_section_title": "review_175",
    "test_complete_stacked_chart_and_caption_are_image_members": "review_37",
    "test_large_unnumbered_document_heading_above_rule_is_not_header": "review_180",
    "test_caption_graphic_excludes_unrelated_underline_body_and_display_heading": "review_174",
    "test_caption_graphic_does_not_consume_short_second_heading_line": "review_176",
    "test_outdented_numbered_caption_binds_to_complete_stacked_chart": "review_36",
    "test_parallel_caption_does_not_split_constant_width_unfinished_body": "review_177",
    "test_numerical_chapter_margin_text_and_page_number_are_separate_from_formula": "review_144",
    "test_independent_performance_charts_include_complete_zero_axis_and_labels": "native_bars_183",
    "test_short_version_history_grid_keeps_multiline_dates_and_four_columns": "review_180",
    "test_unnumbered_centered_bold_table_caption_is_not_a_cell_or_heading": "review_180",
    "test_display_roman_chapter_marker_and_wrapped_label_form_one_heading": "review_80",
    "test_numbered_poster_steps_with_spaced_or_compact_dash_keep_equal_heading_status": "review_103",
    "test_drop_cap_word_keeps_body_style_and_real_citation_superscript": "review_80",
    "test_vector_formula_numbers_eight_to_twelve_remain_in_complete_crop": "review_109",
    "test_table_numeric_rows_end_before_two_independent_explanatory_paragraphs": "review_130",
    "test_bold_country_names_continue_the_unfinished_body_enumeration": "review_86",
    "test_regular_multiline_body_after_italic_section_is_not_promoted_to_heading": "review_97",
    "test_closed_grid_table_does_not_claim_prose_above_its_physical_header": "review_120",
    "test_quote_introduction_is_body_before_the_indented_interview_passage": "review_43",
    "test_multiline_figure_reference_prose_cannot_be_promoted_to_caption": "two_column_retrieval",
    "test_long_indented_italic_quotation_in_plastics_report_remains_complete_body": "review_68",
    "test_centered_emphasized_summary_heading_above_grid_is_not_body": "review_88",
    "test_repeated_light_display_style_titles_survive_equal_native_font_boxes": "review_118",
    "test_brochure_multiline_heading_and_colon_subheadings_are_independent_titles": "review_163",
    "test_brochure_resource_heading_is_a_complete_section_title": "review_163",
    "test_chinese_multiline_investment_section_is_one_title_not_equation": "securities_report",
    "test_captioned_photo_cannot_absorb_a_parallel_prose_column": "review_62",
    "test_captioned_raster_table_cannot_absorb_the_previous_paragraph_last_word": "review_110",
    "test_photo_frame_and_contained_photo_are_one_raster_object": "review_118",
    "test_native_blank_photo_margin_cannot_include_resource_title_ink": "review_163",
    "test_restored_light_titles_preserve_two_separate_complete_native_body_paragraphs": "review_118",
    "test_photo_side_recycling_paragraph_preserves_short_final_native_rows": "review_69",
    "test_ruled_contents_keeps_every_entry_page_and_native_bold_style_in_one_index": "review_44",
    "test_directory_continuation_includes_its_first_unpaged_chapter_like_later_chapters": "review_172",
    "test_native_unpaged_contents_is_one_index_below_its_explicit_heading": "review_198",
    "test_securities_report_analysis_keeps_five_native_paragraphs_and_short_advisory_boundaries": "securities_report",
    "test_securities_related_reports_keep_independent_heading_and_five_complete_entries": "securities_report",
    "test_adjustment_section_keeps_native_heading_intro_and_four_numbered_paragraphs": "securities_report",
    "test_securities_six_numbered_panels_follow_visual_rows_and_keep_caption_body_adjacency": "securities_report",
    "test_securities_basic_data_uses_complete_six_row_pair_table_and_keeps_its_heading": "securities_report",
    "test_four_securities_financial_tables_include_each_year_header_and_do_not_merge_stacked_tables": "securities_report",
}


def ungrouped_nodeid(nodeid: str) -> str:
    """还原冻结真值使用的测试标识，保留参数内容里的 @ 字符。"""
    if nodeid.rfind("@") > nodeid.rfind("]"):
        return nodeid.rsplit("@", 1)[0]
    return nodeid


def _review_document(function: str, params: dict) -> str | None:
    """只把真实原件放入样本组，区分文档编号、表格编号和公式样本编号。"""
    if "name" in params:
        return params["name"]
    if function == "test_parallel_table_panel_notes_bind_own_body_and_shared_caption_is_unique":
        return "two_column_retrieval"
    if "number" in params:
        prefix = "display_math" if function == "test_prologue_margin_and_roman_page_number_do_not_become_equation" else "review"
        return f"{prefix}_{params['number']}"
    return _REVIEW_DOCUMENTS.get(function)


def _cached_scope(path: str, function: str, params: dict) -> tuple[int, str] | None:
    """共享模型按文档归组，模块私有缓存按模块归组。"""
    if not path.startswith("tests/unittest/"):
        return None
    stem = path.removeprefix("tests/unittest/").removesuffix(".py")
    if stem in {"test_flash_manual_annotations", "test_flash_round2_annotations"}:
        doc = params["document"]["name"] if "document" in params else params.get("name")
        if doc:
            return _MODEL_RANK.get(doc, len(_MODEL_RANK)), f"flash-model-{doc}"
    if stem == "test_flash_round3_annotations" and "name" in params:
        return len(_MODEL_RANK), f"flash-round3-{params['name']}"
    if path == _REVIEW_MODULE:
        doc = _review_document(function, params)
        # 一项跨两份原件断言；把两份原件的其他调用也交给同一 worker。
        if doc in {"review_78", "review_81"}:
            doc = "review_78-review_81"
        if doc:
            return len(_MODEL_RANK), f"flash-20261003-{doc}"
    if stem in _CACHED_MODULES:
        return len(_MODEL_RANK), f"mod-{stem}"
    return None


def schedule_items(items: list[pytest.Item]) -> None:
    """先派发独立慢项，再派发共享缓存的项，最后把其余用例按文件分块。"""
    heavy = defaultdict(list)
    cached = defaultdict(list)
    remaining = []
    file_sizes = Counter()
    for item in items:
        path, _, test = item.nodeid.partition("::")
        if item.path.is_relative_to(_ROOT):
            path = item.path.relative_to(_ROOT).as_posix()
        function = test.partition("[")[0]
        rank = _HEAVY_RANK.get(f"{path}::{function}")
        if rank is not None:
            heavy[rank].append(item)
            continue
        callspec = getattr(item, "callspec", None)
        scope = _cached_scope(path, function, callspec.params if callspec else {})
        if scope:
            priority, group = scope
            item.add_marker(pytest.mark.xdist_group(group))
            cached[priority].append(item)
        else:
            remaining.append((path, item))
            file_sizes[path] += 1

    # 单独指定参数用例（例如先 off 后 auto）时也按同一优先级派发。
    heavy[0].sort(key=lambda item: item.nodeid)
    ordered = [item for rank in sorted(heavy) for item in heavy[rank]]
    ordered.extend(item for priority in sorted(cached) for item in cached[priority])
    indices = Counter()
    for path, item in remaining:
        chunk = indices[path] // CHUNK_SIZE
        if path == _REVIEW_MODULE:
            group = f"chunk-{path}-{chunk}"
        elif file_sizes[path] > CHUNK_SIZE:
            group = f"file-{path}-c{chunk}"
        else:
            group = f"file-{path}"
        item.add_marker(pytest.mark.xdist_group(group))
        ordered.append(item)
        indices[path] += 1
    items[:] = ordered
