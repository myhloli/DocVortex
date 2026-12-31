"""在固定版本真实正文测试中采集栏内判定及源行归属，不加载工作树代码。"""
from functools import wraps
from inspect import signature
import sys
from flash_calls import save,replace
from flash_document import lane_input
from flash_rows import finish_tests
from flash_scene import record
from flash_pipe import portable


def observe_breaks(fn):
    """在栏内各规则已执行且分组尚未覆写时取一份完整输入。"""
    @wraps(fn)
    def wrapped(lane,table_bboxes,axis_lines):
        """记录分段集合以及保留对象同一性的局部栏。"""
        p=sys._getframe(1).f_locals
        groups=fn(lane,table_bboxes,axis_lines)
        if 'structured_break_sources' in p:
            request=dict(lane=lane_input(lane),tables=table_bboxes,axes=record(axis_lines),angle=p['angle'],
                size=p['page_size'],visuals=p['local_visual_bboxes'],height=p['local_page_height'],
                index=p['page_index'],bullets=sorted(p['bullet_break_sources']))
            target={k:p[k+'_break_sources'] for k in ('structured','protected','explicit','rule')}
            target['hanging']=groups
            target['lanes']={str(k):[v.left,v.right,[l.source_index for l,b in v.lines]]for k,v in p['local_lane_by_source'].items()}
            save('breaks',request,portable(target))
        return groups
    return wrapped


def breaks():
    """同时检查先于分栏的同列项目符号识别。"""
    from docvortex.analyzers.native.pdf.text_assembly import rows
    def bullets(fn):
        """按本次旋转后的行记录候选。"""
        @wraps(fn)
        def wrapped(line_geometry):
            """仅保存实际有多条行的输入。"""
            result=fn(line_geometry)
            if len(line_geometry)>1:
                save('bullets',dict(lines=record([l for l,b in line_geometry]),local=[b for l,b in line_geometry]),sorted(result))
            return result
        return wrapped
    replace(rows,'_repeated_bullet_break_sources',bullets)
    replace(rows,'_build_hanging_indent_group_map',observe_breaks)
    return finish_tests()


def component_call(op):
    """记录组段前独立输入，合成字形缺失编号时只在采样副本上赋稳定编号。"""
    def watch(fn):
        """冻结上游对外的函数签名。"""
        sig=signature(fn)
        @wraps(fn)
        def wrapped(*args,**kwargs):
            """记录正文输出时核对完整来源行，忽略诊断对象之前的历史。"""
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            p=bound.arguments
            if op=='footnote_groups'and not p['source_groups']:return fn(*args,**kwargs)
            request=record({k:v for k,v in p.items()if k!='layout_page'})
            ids={}
            for row,orig in zip(request.get('lines',[]),p.get('lines',[])):
                for c,raw in zip(row.get('chars',[]),getattr(orig,'chars',[])):
                    if raw.get('char_idx')is None:
                        ids[id(raw)]=c['char_idx']=(1<<64)-1-len(ids)
            value=fn(*args,**kwargs)
            if ids:
                from dataclasses import replace as copy
                def indexed(row):
                    """以入口同一组字形编号投影模拟来源。"""
                    return copy(row,chars=[c if c.get('char_idx')is not None else dict(c,char_idx=ids[id(c)])for c in row.chars])
                value_for_test=[dict(b,_text_lines=[indexed(l)for l in b['_text_lines']])if '_text_lines'in b else b for b in value]if op=='assemble'else value
            else:value_for_test=value
            save(op,request,portable(value_for_test))
            return value
        return wrapped
    return watch


def assemble():
    """独立覆盖页脚归组和七轮块级合并后的完整文本。"""
    from docvortex.analyzers.native.pdf.text_assembly import assembly,footnotes
    replace(assembly,'_build_text_blocks',component_call('assemble'))
    replace(footnotes,'_build_grouped_page_footnote_blocks',component_call('footnote_groups'))
    return finish_tests()


def paragraph_call(op):
    """块中实际成员在输入保留完整记录，输出只投影字符序号。"""
    def watch(fn):
        """保持方法参数默认值与上游完全一致。"""
        sig=signature(fn)
        @wraps(fn)
        def wrapped(*args,**kwargs):
            """对有候选材料的调用单独记录，以免空调用干扰覆盖计数。"""
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            p=bound.arguments
            if (not p['blocks']or(op in ('caption_join','split_notes','wrap')and not p['image_bboxes'])
                or op=='columns'and p['page_index']!=0
                or op=='local_lists'and not any(len(v.get('_text_lines',[]))>=3 for v in p['blocks'])
                or op in ('titles_join','repeat')and not any(v.get('type')in ('paragraph_title','doc_title')for v in p['blocks'])
                or op=='headers_join'and not any(v.get('type')=='header'for v in p['blocks'])):return fn(*args,**kwargs)
            request=record(p)
            values=fn(*args,**kwargs)
            try:result=portable(values)
            except KeyError:
                # 仅模拟字形可能没有源编号。这里对照完整字形记录，避免忽略变化。
                request['raw_members']=True
                result=record(values)
            save(op,request,result)
            return values
        return wrapped
    return watch


def paragraphs():
    """逐一捕获段内成员归并、页眉、图注、换行和局部列表。"""
    from docvortex.analyzers.native.pdf.text_assembly import assembly,annotations,continuity
    from docvortex.analyzers.native.pdf import local_lists
    for mod,fn,op in [(continuity,'merge_overlapping_member_blocks','members_join'),(assembly,'_restore_caption_wrap_text','wrap'),
            (annotations,'_merge_multiline_title_blocks','titles_join'),(annotations,'_merge_front_matter_column_blocks','columns'),
            (annotations,'_merge_image_caption_text_blocks','caption_join'),(annotations,'_merge_fragmented_header_blocks','headers_join'),
            (annotations,'_merge_repeated_compact_title_continuations','repeat'),(annotations,'_split_labeled_visual_note_blocks','split_notes'),
            (local_lists,'split_local_list_blocks','local_lists')]:
        replace(mod,fn,paragraph_call(op))
    return finish_tests()


def parents(blocks):
    """将图带归属保存为图像相对序号，避免比较字典相等时丢失同框身份。"""
    images={id(b):i for i,b in enumerate(b for b in blocks if b.get('type')=='image')}
    material=record(blocks)
    for b,v in zip(blocks,material):
        if b.get('_annotation_band_parent')is not None:
            v['_annotation_band_parent']=images[id(b['_annotation_band_parent'])]
    return material


def reference_indices(owners,groups):
    """相同内容的视觉块仍用实际位置区分。"""
    order={id(b):i for i,b in enumerate(owners)}
    return [[order[id(x)]for x in g]for g in groups]


def observe_blocks(op):
    """记录会修改块属性或原地删除成员的操作，单独保存输入身份。"""
    def watch(fn):
        """保持签名和原生调用顺序。"""
        sig=signature(fn)
        @wraps(fn)
        def wrapped(*args,**kwargs):
            """仅排除不可能触发该操作的空输入。"""
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            p=bound.arguments
            blocks=p['blocks']
            if (not blocks or op=='peers'and not p['formula_blocks']
                or op=='nested_display'and not any(b.get('type')=='equation'for b in blocks)
                or op=='image_bands'and not any(b.get('type')=='image'for b in blocks)):
                return fn(*args,**kwargs)
            request=record({k:v for k,v in p.items()if k not in {'blocks','formula_blocks','visual_annotation_regions','merge_text_block_group'}})
            request['blocks']=parents(blocks)
            if op=='peers':request['equations']=reference_indices(blocks,[p['formula_blocks']])[0]
            if op=='bind':request['merge']=p['merge_text_block_group']is not None
            if op=='reading':request['regions']=reference_indices(blocks,p['visual_annotation_regions']or[])
            result=fn(*args,**kwargs)
            if op=='bind':
                expected=dict(blocks=portable(blocks),regions=reference_indices(blocks,result))
            elif op=='reading':
                expected=portable(result)
            else:expected=portable(blocks)
            save(op,request,expected)
            return result
        return wrapped
    return watch


def association():
    """逐一核验绝对块之间的公式、图带、注释和排序，包含边界反例。"""
    from docvortex.analyzers.native.pdf import formulas,pipeline,annotation_bands,visual_annotations
    for mod,fn,op in [(annotation_bands,'recover_image_annotation_bands','image_bands'),(formulas,'reconcile_display_peers','peers'),
        (formulas,'_absorb_nested_equations','nested_display'),(pipeline,'_apply_post_aggregation_tight_bboxes','tighten'),
        (visual_annotations,'_classify_and_bind_visual_annotations','bind'),(pipeline,'_sort_blocks_with_visual_row_groups','reading')]:
        replace(mod,fn,observe_blocks(op))
    return finish_tests()+['unittest/test_'+k for k in 'flash_pdf_visual_annotations flash_round2_annotations flash_round3_annotations flash_review_caption_grounding flash_review_cjk_order_grounding flash_pdf_short_tails flash_pdf_line_metadata flash_pdf_semantics flash_pdf_auxiliary_text flash_pdf_index_blocks flash_pdf_code_blocks table_continuation_captions flash_table_caption_barriers deferred_caption_title_boundary'.split()]
