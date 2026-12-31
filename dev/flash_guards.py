"""冻结上游单独构造的中文段落边界、标题和组图排序用例。"""
from functools import wraps
from flash_document import lane_input,structural_trace
from flash_calls import save,replace
from flash_scene import record


def lane_trace(op):
    """记录原始栏宽、局部几何、字形、间距和实际返回的全部来源编号。"""
    def make(fn):
        """按原有位置参数传入同一栏对象。"""
        @wraps(fn)
        def wrapped(lane,*args):
            """把集合显式转换成有序数组，读取顺序保持原始输入。"""
            q=dict(lane_input(lane),metrics=args or [0.,0.])
            v=fn(lane,*args)
            save(op,q,sorted(v))
            return v
        return wrapped
    return make


def panels_trace(fn):
    """用输入块下标表示对象身份，保留每组内部次序。"""
    @wraps(fn)
    def wrapped(regions,blocks):
        """保留正文屏障等未归入区域的成员，全量验证分组。"""
        ids={id(b):i for i,b in enumerate(blocks)}
        request=dict(blocks=record(blocks),groups=[[ids[id(b)]for b in g]for g in regions])
        result=fn(regions,blocks)
        save('numbered_panels',request,[[ids[id(b)]for b in g]for g in result])
        return result
    return wrapped


def hooks():
    """仅用历史专项的原始断言触发四类场景，不加载额外金标。"""
    from docvortex.analyzers.native.pdf import pipeline
    from docvortex.analyzers.native.pdf.text_assembly import rows
    from docvortex.analyzers.native.pdf.title_analysis import structural
    replace(structural,'_classify_short_cjk_section_leads',structural_trace('short_cjk'))
    replace(rows,'_cjk_prose_break_sources',lane_trace('cjk_prose'))
    replace(rows,'_cjk_entry_break_sources',lane_trace('cjk_entries'))
    replace(pipeline,'_numbered_panel_row_regions',panels_trace)
    return ['unittest/test_flash_review_cjk_order_grounding']
