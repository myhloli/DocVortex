"""重放未经过全文入口的 PDF 专项样本。只记录测试直接调用的检测器，避免混入嵌套页内调用。"""
from functools import wraps
from inspect import signature
import sys

from flash_calls import replace,save
from flash_document import lane_input
from flash_regions import GROUPS
from flash_scene import record


def capture(op,kind):
    """绑定真实参数并保留默认选项。所有请求在函数执行前取样，表区候选来自随后执行的固定版本。"""
    def make(fn):
        """为不同签名的专项入口共享同一观察逻辑。"""
        sig=signature(fn)
        @wraps(fn)
        def observe(*args,**kwargs):
            """通过调用模块识别夹具的直接调用，完整保留每个正负输入及其返回顺序。"""
            caller=sys._getframe(1).f_globals.get('__name__','').split('.')[-1]
            if not caller.startswith('test_'):
                return fn(*args,**kwargs)
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            params=bound.arguments
            if kind=='region':
                source,excluded=params.values()
                request=dict(source=record(source),excluded=record(excluded),detector=op)
            elif kind=='lane':
                lane=params['lane']
                request=dict(lane_input(lane),metrics=[params.get('regular_gap',0.),params.get('gap_mad',0.)],
                             page_height=params.get('page_height'),detector=op)
            else:
                request=record(params)
            value=fn(*args,**kwargs)
            if kind=='region':
                save('table_boundary',request,{op:record(value)})
            elif kind=='lane':
                save('lane_boundary',request,sorted(value))
            else:
                save(op,request,record(value))
            return value
        return observe
    return make


def hooks():
    """按原测试模块安装表格、栏内断点、题注和公式编号观察器；不导入开发树。"""
    from docvortex.analyzers.native.pdf import annotation_text,formulas,table_detection
    from docvortex.analyzers.native.pdf.text_assembly import rows,annotations
    for name,op in GROUPS.items():
        if op in ('open','metric','mixed','blank','pair','clipped','unruled','year','numeric'):
            replace(table_detection,'_detect_'+name,capture(op,'region'))
    for name in ('top_marginal_text','italic_quote_to_body','caption_to_body','leading_typography_reset','prose_paragraph'):
        replace(rows,'_'+name+'_break_sources',capture(name,'lane'))
    for module,name,op in [
            (annotation_text,'_is_strong_caption_text','caption_marker'),
            (annotations,'_caption_tail_matches_seed','caption_tail'),
            (formulas,'_standalone_formula_number_marker','equation_marker'),
            (formulas,'_split_trailing_formula_number','equation_suffix')]:
        replace(module,name,capture(op,'direct'))
    return ['test_pdf_batch2_boundaries','test_pdf_batch3_boundaries','test_pdf_batch4_equations',
            *['unittest/test_'+name for name in ('flash_review_20261003','flash_review_20261004',
            'flash_review_20261008_generalization','flash_review_mixed_tables_grounding',
            'flash_review_paragraph_grounding','flash_table_caption_barriers')]]
