"""整页表格识别差分，观察每种提名、冲突处理和最终归属的变化。"""
import json
from contextvars import ContextVar
from functools import wraps
from hashlib import sha256
from docvortex.analyzers.native.pdf import table_detection as td,pipeline
from docvortex.document.pdf import PDFDocument
from flash_calls import save,replace,BASE,P
from flash_scene import record
from pdf_native_reference import ROOT
ACTIVE=ContextVar('active',default=None)
GROUPS={
 'filled_grid_table_candidates':'nested','tiled_fill_table_candidates':'tiled','shaded_header_tables':'shaded',
 'open_vertical_tables':'open','year_header_numeric_tables':'year','aligned_numeric_tables':'numeric',
 'ruled_metric_pair_tables':'metric','short_caption_ruled_tables':'short','captioned_blank_answer_tables':'blank',
 'unruled_numeric_column_tables':'unruled','captioned_mixed_numeric_tables':'mixed','captioned_pair_text_tables':'pair',
 'page_clipped_blank_form_tables':'clipped','repeated_fill_table_regions':'stripes','unruled_label_value_regions':'labels',
 'independent_closed_grid_regions':'independent','period_amount_tables':'period'
}


def simplified(d):
    """延后物化的草稿仅描述计算分数所用的边界和核心行，保留行原始序号。"""
    if not isinstance(d,td._RuleCandidateDraft):return record(d)
    return dict(angle=d.context.angle,boundaries=[list(map(float,a.bbox))for a in d.boundaries],
        rows=[[f.line_index for f in r.fragments]for r in d.rows],
        caption=None if d.caption is None else d.caption.source_index,has_notes=d.has_notes,score=float(d.score))


def observe(key):
    """在同一个输入下记录各提名的原始内容，避免将中间参考候选馈给 Rust。"""
    def make(f):
        """仅替换当前分析模块中的目标引用。"""
        @wraps(f)
        def call(*args,**kw):
            """返回值和行身份不变，记录后续可能被原地修改的字段。"""
            result=f(*args,**kw)
            sink=ACTIVE.get()
            if sink is not None:
                if key=='captions':
                    sink[key].append([args[2],[v.source_index for v,_ in result]])
                elif key=='drafts':
                    sink[key].extend(simplified(v)for v in result)
                elif key=='kept':
                    sink[key]=[simplified(v)for v in result]
                elif key=='closed':sink[key].extend(record(result))
                else:sink[key]=record(result)
            return result
        return call
    return make


def observe_all(f):
    """独立冻结输入和所有阶段，捕获嵌套页面识别时分别保存。"""
    @wraps(f)
    def run(source,excluded_bboxes=None,*,caption_owners=None,vector_graphics=None):
        """先快照所有原始来源，确认除约定的认领字典之外没有顺序依赖。"""
        sink={k:[]for k in [*GROUPS.values(),'drafts','closed','kept','merged','joined','captions']}
        token=ACTIVE.set(sink)
        try:
            q=dict(source=record(source),excluded=record(excluded_bboxes or []),owners=record(caption_owners),graphics=record(vector_graphics or []))
            result=f(source,excluded_bboxes,caption_owners=caption_owners,vector_graphics=vector_graphics)
            # 引用对象地址只用于进程内查找，冻结为最终排序后的下标，核对归属及题名的坐标与方向。
            if caption_owners is not None:
                assert not q['owners']
                assert set(caption_owners).issubset({id(c)for c in result})
                owners={str(i):record(caption_owners[id(c)])for i,c in enumerate(result)if id(c)in caption_owners}
            else:owners=None
            sink.update(result=record(result),owners=owners)
            save('regions',q,sink)
            return result
        finally:ACTIVE.reset(token)
    return run


def regions():
    """重复真实文档和规则专项，记录未命中的分支以检查误报。"""
    for name,key in GROUPS.items():
        attr='_detect_'+name
        setattr(td,attr,observe(key)(getattr(td,attr)))
    for name,key in [('_build_rule_table_candidates','drafts'),('_build_closed_rule_grid_candidates','closed'),
                     ('_exclude_prose_spanning_rule_drafts','kept'),('_merge_owned_table_candidates','merged'),
                     ('_join_caption_supported_table_groups','joined'),('_table_caption_candidates','captions')]:
        setattr(td,name,observe(key)(getattr(td,name)))
    replace(td,'_detect_table_candidates',observe_all)
    for item in json.loads((P/'pipe/index.json').read_text()):
        if item['key'] in ['scene-00120','scene-00121']:
            print(item['key'],flush=True)
            buf=(ROOT/item['path']).read_bytes()
            assert sha256(buf).hexdigest()==item['sha']
            with PDFDocument(buf) as doc:pipeline._analyze_native_document(doc)
    return region_cases()


def region_cases(extra=()):
    """复用表区定位与实际物化两个阶段共同需要的定向语料。"""
    files=[*extra,'flash_narrow_closed_grid','flash_pdf_layout_repairs','flash_pdf_pipeline','flash_pdf_samples',
           'flash_pdf_tables','flash_pdf_visual_annotations','flash_review_20261003','flash_review_20261011',
           'flash_table_caption_barriers','flash_table_containment','flash_table_grid_repairs','flash_table_prose_gap',
           'native_annotation_geometry','native_candidate_boundaries','native_cjk_metrics','native_pdf_table',
           'native_pdf_table_period_amounts','native_pdf_table_demo_manifest','native_pdf_table_preceding_headers','native_pdf_table_regions','native_pdf_table_scripts',
           'native_round3','native_round4','native_round5','native_round6','native_table_candidates','pdf_cpu_evidence',
           'rule_fill_bands_acceleration','rule_layout_batch_acceleration','flash_review_20261008_generalization','flash_review_composite_grounding']
    return sorted(str(p.relative_to(BASE/'tests').with_suffix(''))for p in (BASE/'tests').rglob('test_*.py') if p.stem[5:] in files)
