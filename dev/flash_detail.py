"""只观察原测试直接构造的局部输入。保持生产逻辑、记录的行顺序及多次调用的边界。"""

from functools import wraps
from importlib import import_module
from inspect import signature
import sys

from flash_calls import replace, save
from flash_scene import record

TEXT = {
    "formulas": "display_math_has_prose substantial_formula_prose formula_prefix_has_prose has_sentence_words formula_component_has_left_prose has_nearby_punctuated_formula_number_anchor",
    "index_blocks": "index_row_ends_in_page_number",
    "_table_recovery.text": "cell_row_separator connector_reading_glyphs",
    "line_layout": "font_signatures_share_emphasis_family",
    "auxiliary_text": "marginal_text_matches",
    "table_headers": "is_structured_measure_value",
    "table_annotations": "extract_auxiliary_table_note_marker is_table_note_text",
    "table_text_styles": "char_inline_font_styles",
}
CONTEXT = {
    "char_geometry": "repair_extreme_local_font_metrics",
    "table_rules": "numbered_rule_captions separate_captioned_rule_groups",
    "graphics": "connected_drawing_line_components",
    "_table_recovery.vector": "physical_row_dense_baseline_pairs",
    "formulas": "attach_vector_formula_text_numbers inline_vector_formula_prose_sources join_open_vector_equation_rows",
    "pipeline": "exclude_proven_blank_top_under_display_title compact_prepared_lines sort_marginal_blocks",
    "table_detection": "native_header_word_parts near_native_table_note bounded_table_caption_annotations exclude_prose_spanning_rule_drafts",
    "title_analysis.lane_titles": "two_line_numbered_lead is_full_width_sentence_body_run",
    "line_layout": "local_inflated_pitch inflated_lane_pitch",
    "auxiliary_text": "unruled_numbered_footnote_groups",
    "index_blocks": "include_repeated_leading_index_section unpaged_numbered_index_bands",
}


def observe(name):
    """保留调用前的条件，并额外记录原地变化结果。"""

    def install(fn):
        """采集前绑定本次调用的实参和默认参数。"""
        sig = signature(fn)

        @wraps(fn)
        def call(*args, **kwargs):
            """只记录测试直接调用，避免内部调用与该用例无关的运行时状态污染数据。"""
            if not sys._getframe(1).f_globals.get("__name__", "").split(".")[-1].startswith("test_"):
                return fn(*args, **kwargs)
            bound = sig.bind(*args, **kwargs)
            bound.apply_defaults()
            q = bound.arguments
            before = record(q)
            if name == "local_inflated_pitch":
                # 按对象身份定位上、下行，防止文字与外框重复时指向错误的行。
                positions = {id(row): i for i, (row, _) in enumerate(q["lane"].lines)}
                before["local_indices"] = [positions[id(q[k])] for k in ("previous", "current")]
            if name in ("include_repeated_leading_index_section", "unpaged_numbered_index_bands"):
                # 目录判据返回原行或原行的子序列，逐项比较对象在输入里的真实位置。
                items = q.get("all_rows", q.get("rows"))
                positions = {id(row): i for i, row in enumerate(items)}
                before = {"rows": record(items)}
                if "candidate" in q:
                    before["candidate"] = [positions[id(row)] for row in q["candidate"]]
            if name == "numbered_rule_captions":
                # 记录已在图注中的同一实例，正文列表可能有与它内容相同的另一行。
                known = {id(row): i for i, row in enumerate(q["lines"])}
                before["caption_positions"] = [known.get(id(row)) for row, _ in q["captions"]]
            result = fn(*args, **kwargs)
            if name == "include_repeated_leading_index_section":
                after = [positions[id(row)] for row in result]
            elif name == "unpaged_numbered_index_bands":
                after = [
                    [positions[id(heading)], [positions[id(row)] for row in group]] for heading, group in result
                ]
            elif name == "native_header_word_parts":
                # 对齐混合表检测器实际读取的字框，包含无法拆解、沿用原行的分支。
                after = record([r.bbox for r in result])
            elif name == "repair_extreme_local_font_metrics":
                after = record(q["plan"])
            elif name == "compact_prepared_lines":
                after = record(q["lines"])
            elif name in (
                "attach_vector_formula_text_numbers",
                "join_open_vector_equation_rows",
                "exclude_prose_spanning_rule_drafts",
            ):
                after = dict(value=record(result), candidates=record(q["candidates"]))
            else:
                after = record(result)
            save(name, before, after)
            return result

        return call

    return install


def hooks(group):
    """依照模块注册观察器。测试文件列表只决定独立运行所需的采集范围。"""
    for mod, names in (TEXT if group == "text_rules" else CONTEXT).items():
        obj = import_module("docvortex.analyzers.native.pdf." + mod)
        for name in names.split():
            replace(obj, "_" + name, observe(name))
    if group == "text_rules":
        suites = """flash_pdf_formulas flash_pdf_index_blocks flash_pdf_layout_repairs flash_pdf_tables
        flash_review_20261003 flash_review_20261008_generalization flash_review_paragraph_grounding
        flash_rule_generalization native_pdf_table_connector_marks native_pdf_table_preceding_headers
        native_pdf_table_semantic_styles"""
        return ["unittest/test_" + x for x in suites.split()]
    suites = """flash_pdf_text_blocks flash_review_20261003 flash_review_mixed_tables_grounding
    flash_review_paragraph_grounding flash_review_vector_prose_grounding flash_table_caption_barriers
    native_pdf_table_baige native_pdf_table_preceding_headers"""
    return [
        "test_pdf_batch3_boundaries",
        "test_pdf_native_graphics_components",
        "test_pdf_phase1_layout",
        *["unittest/test_" + x for x in suites.split()],
    ]
