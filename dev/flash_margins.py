"""只采集原始单测直接传入的版面边界值，覆盖多倍率、字体和上下文的正负对照。"""
from functools import wraps
from inspect import signature
import sys
from flash_calls import replace, save
from flash_scene import record


def observe(op):
    """原地修改的行及块在调用前后分开记录，避免用结束状态初始化回放。"""
    def install(fn):
        """保持测试调用时的签名、默认值和对象身份。"""
        sig = signature(fn)
        @wraps(fn)
        def capture(*args, **kwargs):
            """记录完整几何输入。可变操作严格核对实际受影响的字段。"""
            if not sys._getframe(1).f_globals.get('__name__','').split('.')[-1].startswith('test_'):
                return fn(*args, **kwargs)
            bound = sig.bind(*args, **kwargs)
            bound.apply_defaults()
            params = bound.arguments
            before = record(params)
            value = fn(*args, **kwargs)
            if op in ('drop_letter','hanging_letter','repaired_title','numbered_title'):
                expected = [[l.text,l.source_index,l.paragraph_group,l.semantic_type,l.structural_title,
                             l.title_band_id,l.explicit_section_title] for l in params['lines']]
            elif op == 'bar_axis':
                boxes = [params['bounds'], *value]
                expected = [float(f(b[i]for b in boxes)) for i,f in enumerate([min,min,max,max])]
            elif op == 'domain_suffix':
                expected = dict(blocks=record(params['blocks']),claimed=record(params['claimed']))
            else:
                expected = record(value)
            save(op,before,expected)
            return value
        return capture
    return install


def hooks():
    """只有开发采集器导入固定参照并安装观察器。"""
    from docvortex.analyzers.native.pdf import local_text, graphics, panel_order, pipeline, formulas, table_detection
    from docvortex.analyzers.native.pdf.inline import scripts
    from docvortex.analyzers.native.pdf.title_analysis import structural, page_titles
    for mod, name, op in [
        (structural, '_classify_headings_after_extreme_local_metric_repair','repaired_title'),
        (structural, '_classify_bold_numbered_heading_rows','numbered_title'),
        (local_text, 'group_hanging_letter_paragraphs','hanging_letter'),
        (local_text, 'restore_drop_cap_paragraphs','drop_letter'),
        (page_titles, '_caption_continuation_sources','short_caption'),
        (scripts, '_drop_cap_body_indices','drop_cap_word'),
        (graphics, '_bar_zero_axis_bboxes','bar_axis'),
        (graphics, '_raster_outside_prose_sources','outside_prose'),
        (table_detection, 'has_native_closed_grid','closed_grid'),
        (panel_order,'parallel_heading_panel_groups','heading_panels'),
        (pipeline,'_terminal_sentence_predecessor','sentence_predecessor'),
        (formulas,'_keep_enclosing_formula','keep_formula'),
        (formulas,'_attach_formula_domain_suffixes','domain_suffix')]:
        replace(mod,name,observe(op))
    return ['test_pdf_batch3_boundaries','test_pdf_batch4_equations','unittest/test_flash_review_20261003',
            'unittest/test_flash_review_20261004','unittest/test_flash_review_20261008_generalization']
