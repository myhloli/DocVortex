"""逐项冻结跨页辅助语义、正文统计和文档标题判断，保证按真实文档顺序重放。"""
from functools import wraps
from inspect import signature
from flash_calls import replace,save
from flash_scene import record
from flash_pipe import portable


def material(page):
    """只采集判定实际读取的页面字段，保留原始字符、表格线与已认领块。"""
    names='page_size remaining_lines table_bboxes drawing_lines fixed_blocks page_footnote_groups'
    return {k:record(getattr(page,k,[]))for k in names.split()}


def status(page):
    """逐行投影所有允许页边判定修改的角色，图形类型另行核对。"""
    return dict(roles=[[l.semantic_type,l.structural_title,l.explicit_section_title,sorted(l.attested_hyphen_tails)]for l in page.remaining_lines],
                types=[b.get('type')for b in page.fixed_blocks])


def trace(op):
    """在函数本身的输入处冻结页组，避免依赖前一个分类器的正确性。"""
    def hook(f):
        """保留公开参数名和测试调用。"""
        sig=signature(f)
        @wraps(f)
        def inner(*args,**kwargs):
            """读取修改前的完整组件以及修改后的逐页轻量角色投影。"""
            bound=sig.bind(*args,**kwargs)
            pages=next(iter(bound.arguments.values()))
            if not pages or not any(p.remaining_lines or p.fixed_blocks for p in pages):return f(*args,**kwargs)
            inputs=[material(p) for p in pages]
            value=f(*args,**kwargs)
            save(op,dict(pages=inputs),[status(p) for p in pages])
            return value
        return inner
    return hook


def doc_notes():
    """覆盖跨页、单页、横向装订及页码竞争，空判定也保留为负例。"""
    from docvortex.analyzers.native.pdf import auxiliary_text as aux, formulas, pipeline
    for name in ('repeated_visual_headers','repeated_page_marginals','split_marginal_row_companions',
            'single_page_compound_headers','rule_delimited_headers','rule_delimited_footers',
            'page_number_outer_companions','page_footnote_trailing_footers','isolated_first_page_footer'):
        replace(aux,'_classify_'+name,trace(name))
    replace(formulas,'classify_repeated_vector_decorations',trace('decorations'))
    replace(pipeline,'_mark_attested_hyphen_tails',trace('hyphens'))
    return ['test_pdf_batch4_equations',*['unittest/test_'+f for f in
            'flash_review_20261003 flash_pdf_auxiliary_text flash_rule_generalization flash_review_20261011 flash_pdf_pipeline flash_pdf_document_profile'.split()]]


def lane_input(lane):
    """保持栏的成员顺序及局部坐标，原行和转正行共享来源编号。"""
    return dict(bounds=[lane.left,lane.right],span=lane.is_span,lines=record([l for l,b in lane.lines]),local=record([b for l,b in lane.lines]))


def profile_trace(op):
    """捕获标题原型拟合、正文基线和单独的页内标题重判。"""
    def wrap(f):
        """在替换前固定签名以补齐默认参数。"""
        from flash_rows import roles
        sig=signature(f)
        @wraps(f)
        def inner(*args,**kwargs):
            """冻结排序前的栏；同时校验原地排序、标题类别与保护标记。"""
            b=sig.bind(*args,**kwargs)
            b.apply_defaults()
            p=b.arguments
            if op in ('lane_profile','lane_titles'):
                lane=p['lane']
                request=lane_input(lane)
                request.update(record({k:v for k,v in p.items()if k!='lane'}))
            elif op in ('doc_body','title_profile'):
                pages=p['prepared_pages']
                request=dict(pages=[dict(material(page),table_body_profile_lines=record(page.table_body_profile_lines))for page in pages])
                request.update(record({k:v for k,v in p.items()if k!='prepared_pages'}))
            else:request=record(p)
            value=f(*args,**kwargs)
            if op=='lane_profile':
                expected=dict(profile=record(value),order=[line.source_index for line,box in lane.lines])
            elif op=='lane_titles':expected=roles([l for l,b in lane.lines])
            elif op=='page_titles':expected=roles(p['lines'])
            else:expected=record(value)
            save(op,request,expected)
            return value
        return inner
    return wrap


def profiles():
    """从原生标题、跨栏与真实文档页的上下文提取独立样本。"""
    from docvortex.analyzers.native.pdf.title_analysis import body_profile,document_profile,page_titles,lane_titles
    for mod,fn,op in [(body_profile,'_infer_document_body_profile','doc_body'),(body_profile,'_infer_lane_body_profile','lane_profile'),
            (document_profile,'_infer_document_title_profile','title_profile'),(page_titles,'_classify_page_titles','page_titles'),
            (lane_titles,'_classify_paragraph_titles_in_lane','lane_titles')]:
        replace(mod,fn,profile_trace(op))
    return ['test_native_round7',*['unittest/test_'+f for f in
            'flash_review_20261003 flash_pdf_titles flash_pdf_document_profile flash_review_20261011 flash_rule_generalization flash_pdf_pipeline'.split()]]


def enriched(page):
    """文档连续性除了角色还依赖参考区、展示公式校准和来源页眉。"""
    names='canonical_formula_geometry reference_running_heading reference_regions numbered_references bracketed_reference_numbers preserve_non_title_roles'
    return dict(material(page),**{k:record(getattr(page,k,None))for k in names.split()})


def line_roles(lines):
    """显式记录带负数的分组、参考条目起点和标题保护标记。"""
    from flash_rows import roles
    return [row+[l.style_scale_repaired,l.reference_start,l.numbered_run_in_start] for row,l in zip(roles(lines),lines)]


def struct_state(page):
    """引用区域与跨页几何开关必须和可观察角色同时一致。"""
    return dict(roles=line_roles(page.remaining_lines),canonical=page.canonical_formula_geometry,regions=page.reference_regions,
                numbered=page.numbered_references,bracketed=page.bracketed_reference_numbers)


def structural_trace(op):
    """按真实调用独立核对文档与整页标题规则。"""
    def patch(f):
        """先固定真实输入签名与默认参数。"""
        sig=signature(f)
        @wraps(f)
        def inner(*args,**kwargs):
            """只记录上游完成的调用，完整留存改写文字与成员身份。"""
            b=sig.bind(*args,**kwargs)
            b.apply_defaults()
            p=b.arguments
            pages=p.get('prepared_pages',p.get('pages'))
            if pages is not None:
                request={k:record(v)for k,v in p.items()if k not in ('prepared_pages','pages')}
                request['pages']=[enriched(page)for page in pages]
            elif 'page'in p:
                request={k:record(v)for k,v in p.items()if k not in ('page','lines')}
                request['page']=enriched(p['page'])
                if 'lines'in p:request['page']['remaining_lines']=record(p['lines'])
            else:request=record(p)
            v=f(*args,**kwargs)
            if pages is not None:expected=[struct_state(page)for page in pages]
            elif op=='caption_tails':expected=record(v)
            elif op=='small_titles':expected=line_roles(p['page'].remaining_lines)
            elif op in ('metric_titles','wrapped_titles'):expected=portable(v)
            else:expected=line_roles(p['lines'])
            save(op,request,expected)
            return v
        return inner
    return patch


def structural():
    """同时覆盖单元调用与真实运行中已经分类和压缩的页面。"""
    from docvortex.analyzers.native.pdf.title_analysis import structural as st,compact_titles,panels,native_boundaries,page_titles
    from docvortex.analyzers.native.pdf import line_merging
    from docvortex.analyzers.native.pdf.text_assembly import continuity
    for name,op in [('_classify_document_structural_titles','canonical_titles'),('_classify_document_structural_title_candidates','canonical_candidates'),
            ('_classify_recurrent_unknown_weight_titles','unknown_weight'),('_classify_explicit_section_titles','explicit_sections'),
            ('_promote_noninitial_document_title_band','promote'),('_classify_inline_typography_reset_titles','type_reset'),
            ('_classify_body_height_section_titles','body_sections'),('_classify_short_cjk_section_leads','short_cjk'),
            ('_demote_regular_repeated_item_titles','item_titles'),('restore_hanging_title_rows','hanging_titles'),
            ('_restore_wrapped_bold_title_tails','wrapped_titles'),('_restore_short_heading_with_image_displaced_prose','displaced')]:
        replace(st,name,structural_trace(op))
    for mod,name,op in [(compact_titles,'_classify_small_emphasized_titles','small_titles'),(panels,'classify_panel_titles','panel_titles'),
            (native_boundaries,'suppress_continuous_sentence_titles','sentences'),(page_titles,'_caption_continuation_sources','caption_tails'),
            (line_merging,'_demote_runin_title_fragments','runin_titles'),(line_merging,'_merge_metric_heading_fragments','metric_titles'),
            (continuity,'mark_document_reference_regions','reference_regions'),(continuity,'group_reference_lines','reference_lines'),
            (continuity,'group_front_matter_lines','front_matter')]:
        replace(mod,name,structural_trace(op))
    return ['test_pdf_batch2_boundaries',*['unittest/test_'+f for f in
            'flash_review_20261003 flash_pdf_titles flash_pdf_document_profile flash_review_20261011 flash_rule_generalization flash_pdf_pipeline flash_spatial_evidence flash_review_paragraph_grounding flash_native_wrapped_content'.split()]]
