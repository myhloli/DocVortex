"""只读记录原生行恢复、图注重分配与行内证据在流水线中的独立效果。"""
from inspect import signature
from functools import wraps
from flash_calls import replace,save,BASE
from flash_scene import record
from flash_pipe import portable


def row_capture(op):
    """保留可重放的完整字符，仅在结果中将字符投影成稳定来源编号。"""
    def hook(f):
        """绑定冻结入口的参数和默认值。"""
        sig=signature(f)
        @wraps(f)
        def inner(*args,**kwargs):
            """把原地变更前后的行分开冻结，避免原版对象引用污染输入。"""
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            p=bound.arguments
            request=record(p)
            if op=='display_math':
                # 两个上游测试显式替换分量检测器。调用前保存其独立的两轮输入，供验证构建注入。
                from docvortex.analyzers.native.pdf import formulas
                detector=formulas._recover_detached_display_components
                if detector.__name__ in ('components','detect') and detector.__module__.split('.')[-1].startswith('test_'):
                    first=detector([],[],p['page_size'])
                    second=detector([],[],p['page_size'],drawing_lines=p['drawing_lines'])
                    request['component_fixtures']=record([first,second])
            if op=='detached_bands' and p['_prose_flags'] is not None:
                # 缓存由对象地址索引，在同一页内按实际调用顺序保存；Rust 独立重算。
                request['_prose_flags']=[p['_prose_flags'][id(l)]for l in p['lines']]
            if op not in ('visual_runs','parallel','resplit','realign','partition'):
                originals={id(c):(1<<64)-1-i for i,c in enumerate(c for l in p['lines'] for c in getattr(l,'chars',[]))}
                for row,orig in zip(request['lines'],p['lines']):
                    for c,raw in zip(row.get('chars',[]),getattr(orig,'chars',[])):
                        if c.get('char_idx')is None:c['char_idx']=originals[id(raw)]
            result=f(*args,**kwargs)
            if op in ('partition','realign') and not p['resplits'] and not p['style_lines'] and not p['link_lines']:return result
            if op=='resplit'and not p['visual_bboxes']:return result
            if op=='parallel'and len(p['image_bboxes'])<2:return result
            if op in ('derived','leading','interior','terminal','seam','eq_spacing','piecewise','crop_ink','compact'):
                if not request['lines']:return result
                value=p['lines'] if op in ('compact','eq_spacing') else result
                if op=='leading'and not any(any('α'<=c<='ω'or'Α'<=c<='Ω'for c in l['text'])for l in request['lines']):return result
                if op=='terminal'and not any('▲'in l['text']for l in request['lines']):return result
                if op=='eq_spacing'and not any(l['text'].endswith((')','）','﹚'))for l in request['lines']):return result
                if op=='derived'and sum('='in l['text']for l in request['lines'])<3:return result
                if op in ('interior','compact','seam','piecewise','crop_ink')and not any(l.get('chars')for l in request['lines']):return result
                if op in ('piecewise','crop_ink'):
                    save(op,request,portable(value))
                    return result
                visible=value[1] if op=='derived'else value.values()if isinstance(value,dict)else value
                from dataclasses import replace as copy
                def indexed(row):
                    """只给模拟行缺失编号的字符副本添加稳定身份，原记录保持不变。"""
                    if all(c.get('char_idx')is not None for c in row.chars):return row
                    return copy(row,chars=[c if c.get('char_idx')is not None else dict(c,char_idx=originals[id(c)])for c in row.chars])
                view={k:indexed(v)for k,v in value.items()} if isinstance(value,dict)else [indexed(row)for row in visible]
                save(op,request,portable([value[0],view]if op=='derived'else view))
                return result
            value=p['lines'] if result is None and 'lines'in p else result
            if op=="calculation_rows":value=[p["formula_blocks"],result]
            try:
                projected=portable(value)
            except (KeyError,ValueError,TypeError):
                projected=record(value)
                request['retain_chars']=True
            save(op,request,projected)
            return result
        return inner
    return hook


def resplit():
    """重放二次分栏、平行图题、链接与字符区间的完整传递。"""
    from docvortex.analyzers.native.pdf import graphics,native_text
    from docvortex.analyzers.native.pdf.inline import matching
    for mod,fn,op in [(native_text,'_split_native_visual_runs','visual_runs'),(native_text,'_resplit_native_visual_runs','resplit'),
        (matching,'_partition_resplit_text_evidence','partition'),(matching,'_realign_repaired_text_evidence','realign'),
        (graphics,'_split_parallel_graphic_rule_rows','parallel')]:
        replace(mod,fn,row_capture(op))
    return ['unittest/test_'+k for k in 'pdf_text_styles flash_pdf_pipeline flash_pdf_graphics flash_pdf_text_blocks flash_pdf_char_geometry'.split()]


def early_math():
    """覆盖连等式、行内分式、三角句尾、上下标和字形释放前的特征。"""
    from docvortex.analyzers.native.pdf import line_merging,native_text,formulas,pipeline
    for mod,fn,op in [
        (formulas,'restore_equation_number_spacing','eq_spacing'),
        (formulas,'recover_aligned_derivation_rows','derived'),
        (formulas,'restore_leading_inline_fractions','leading'),
        (native_text,'terminal_triangle_rows','terminal'),
        (native_text,'attach_interior_scripts','interior'),
        (line_merging,'script_seam_rows','seam'),
        (formulas,'_piecewise_condition_members','piecewise'),
        (formulas,'_capture_formula_crop_ink','crop_ink'),
        (pipeline,'_compact_prepared_lines','compact')]:
        replace(mod,fn,row_capture(op))
    return ['test_pdf_'+f for f in 'batch2_boundaries batch3_boundaries batch4_equations phase1_layout nested_fragment_ownership source_row_merging'.split()]+[
        'unittest/test_'+f for f in 'flash_pdf_text_blocks flash_review_paragraph_grounding flash_pdf_formulas flash_pdf_scripts pdf_formula_layout flash_pdf_pipeline'.split()]


def roles(lines):
    """结构角色的变化独立于真实字符，逐行核对全部保护标记和分组。"""
    keys='source_index semantic_type title_suppressed paragraph_group paragraph_terminal title_band_id structural_title explicit_section_title caption_start'
    return [[getattr(line,k)for k in keys.split()]for line in lines]


def role_capture(op):
    """记录原始结构角色判定与必要的参照行身份。"""
    def hook(f):
        """只观察原地变更，不替换判定过程。"""
        sig=signature(f)
        @wraps(f)
        def inner(*args,**kwargs):
            """保留同一源行在参照视图和可用行中的共享关系。"""
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            params=bound.arguments
            lines=params['lines']
            if not lines:return f(*args,**kwargs)
            if op=='table_fields'and not params['table_bboxes']:return f(*args,**kwargs)
            if op=='inline_prose'and not params['regions']:return f(*args,**kwargs)
            if op=='appendix'and not any('附'in l.text for l in lines):return f(*args,**kwargs)
            if op=='bilingual'and not any('.'in l.text for l in lines):return f(*args,**kwargs)
            if op=='cjk_metrics'and any(not hasattr(l,'text')for l in lines):
                return f(*args,**kwargs)
            if op=='cjk_metrics'and not any(any('\u4e00'<=c<='\u9fff'for c in l.text)for l in lines):return f(*args,**kwargs)
            old=roles(lines)
            from dataclasses import replace as copy
            slim={k:[copy(l,chars=[]) for l in v] if k in ('lines','reference_lines')and op!='cjk_metrics' else v for k,v in params.items()}
            request=record(slim)
            if 'reference_lines'in params:
                mapping={id(l):i for i,l in enumerate(lines)}
                request['shared']=[mapping.get(id(l)) for l in params['reference_lines']]
            result=f(*args,**kwargs)
            output=roles(lines)
            save(op,request,dict(roles=output,changed=old!=output))
            return result
        return inner
    return hook


def native_prose():
    """核对术语、引文、显示标题、图件后的正文以及异常中文字体恢复。"""
    from docvortex.analyzers.native.pdf.title_analysis import native_boundaries as bands,structural
    from docvortex.analyzers.native.pdf.text_assembly import continuity
    from docvortex.analyzers.native.pdf import native_cjk_bands
    for mod,fn,op in [
        (bands,'classify_bilingual_term_bands','bilingual'),(bands,'classify_appendix_title_bands','appendix'),
        (bands,'protect_parallel_table_end_fields','table_fields'),(structural,'_mark_emphasized_quote_prose','quote'),
        (structural,'_classify_native_display_resets','display'),(continuity,'group_native_inline_formula_prose','inline_prose'),
        (native_cjk_bands,'restore_native_cjk_bands','cjk_metrics')]:
        replace(mod,fn,role_capture(op))
    return ['test_native_cjk_metrics','test_pdf_batch2_boundaries','test_pdf_batch3_boundaries',
        *['unittest/test_'+f for f in 'flash_review_20261003 flash_review_20261008_generalization flash_review_vector_prose_grounding flash_review_paragraph_grounding flash_pdf_pipeline flash_pdf_text_blocks flash_pdf_auxiliary_text'.split()]]


def notes_capture(op):
    """保留标题分类后的信息，确认线段归属、分组、顺序和原行语义。"""
    def hook(f):
        """对显式接口和准备页缓存路径使用同一份输入几何。"""
        sig=signature(f)
        @wraps(f)
        def inner(*args,**kwargs):
            """不复制页面缓存，只记录已经解析的图元与文字。"""
            bound=sig.bind(*args,**kwargs)
            bound.apply_defaults()
            p=bound.arguments
            selected={k:v for k,v in p.items()if k!='prepared'}
            if op=='note_lane':
                lane=selected.pop('lane')
                selected.update(bounds=(lane.left,lane.right),span=lane.is_span,lines=[l for l,b in lane.lines],local=[b for l,b in lane.lines])
            if not selected.get('lines'):return f(*args,**kwargs)
            if op=='image_notes'and (not selected['drawing_lines']or not selected['image_bboxes']):return f(*args,**kwargs)
            request=record(selected)
            result=f(*args,**kwargs)
            if op=='note_lane':value=portable(result)
            else:value=dict(groups=portable(result),roles=[l.semantic_type for l in p['lines']])
            save(op,request,value)
            return result
        return inner
    return hook


def page_notes():
    """按方向、图表、正文及脚注分隔线分别回放直接判定。"""
    from docvortex.analyzers.native.pdf import auxiliary_text as notes
    for fn,op in [('_classify_image_footnotes','image_notes'),('_classify_aside_text','aside'),('_classify_page_footnotes','page_notes'),('_footnote_lane_members','note_lane')]:
        replace(notes,fn,notes_capture(op))
    return ['test_rule_text_acceleration','test_pdf_batch2_boundaries','test_pdf_batch3_boundaries',
        *['unittest/test_'+f for f in 'flash_review_20261003 flash_review_composite_grounding flash_pdf_auxiliary_text flash_pdf_pipeline flash_pdf_layout_repairs'.split()]]


def finish_tests():
    """记录实际公式、跨栏与正文片段问题，包含随机扰动和保护反例。"""
    return ['test_pdf_'+f for f in 'batch2_boundaries batch3_boundaries batch4_equations phase1_layout nested_fragment_ownership source_row_merging'.split()]+[
        'unittest/test_'+f for f in 'flash_pdf_text_blocks flash_review_paragraph_grounding flash_pdf_formulas flash_pdf_scripts pdf_formula_layout flash_pdf_pipeline flash_pdf_titles flash_pdf_layout_repairs flash_review_20261003 flash_review_20261011 flash_rule_generalization flash_spatial_evidence flash_formula_crop_ink flash_pdf_equation_images'.split()]


def closing():
    """独立回放三次连接步骤以区分原始分段、标题裁决和段落排版的影响。"""
    from docvortex.analyzers.native.pdf import line_merging
    for name,op in [('_restore_dense_split_visual_rows','dense_rows'),('_merge_title_resolved_visual_rows','resolved_rows'),
                    ('_merge_post_semantic_text_runs','post_runs')]:
        replace(line_merging,name,row_capture(op))
    return finish_tests()


def display_math():
    """强制保留完整公式输入，二维分式、编号及正文退让分别取证。"""
    from docvortex.analyzers.native.pdf import formulas
    for name,op in [('_build_formula_like_blocks','display_math'),('_build_split_visual_row_formula_blocks','split_math'),
                    ('_build_spatial_numbered_bands','numbered_bands'),('_recover_detached_display_components','detached_bands'),
                    ('_build_mixed_body_display_formulas','mixed_math'),('_recover_number_anchored_inline_display','anchored_math'),
                    ('_restore_inline_fraction_sentences','fraction_sentences'),('_restore_split_calculation_rows','calculation_rows')]:
        replace(formulas,name,row_capture(op))
    from docvortex.analyzers.native.pdf.models import _LineItem
    for text in ['a=b+c','a=b','value=b+c','半径=x+1']:
        for table in [[],[(264.,290.,354.,311.)]]:
            rows=[_LineItem(text=text,angle=0,bbox=(260.,295.,340.,305.),source_index=20,effective_height=10.),
                  _LineItem(text='… (2)',angle=0,bbox=(390.,295.,403.,305.),source_index=21,effective_height=10.)]
            formulas._recover_number_anchored_inline_display(rows,table,(600.,800.))
    return finish_tests()


def spatial_math():
    """在锁定版的首轮空间连接后独立检查成员、行回退与字号状态。"""
    import inspect
    import sys
    from docvortex.analyzers.native.pdf import formulas
    api=sys.monitoring
    tool=api.PROFILER_ID
    api.use_tool_id(tool,'locked formula geometry')
    inputs={}
    target=inspect.unwrap(formulas._build_formula_like_blocks)

    def at(code,line):
        """不修改上游行对象，仅在入口及连接后提取调用形状与结果。"""
        if line not in (1026,1271):return api.DISABLE
        frame=sys._getframe(1)
        loc=frame.f_locals
        if line==1026:
            inputs[id(frame)]=record({k:loc[k]for k in ('lines','page_size','table_bboxes','drawing_lines','crop_ink')})
        elif id(frame) in inputs:
            save('spatial_math',inputs.pop(id(frame)),portable([loc['blocks'],loc['claimed_source_indices'],loc['paragraph_lines'],[l.paragraph_formula_context for l in loc['lines']]]))
    api.register_callback(tool,api.events.LINE,at)
    api.set_local_events(tool,target.__code__,api.events.LINE)
    return finish_tests()
