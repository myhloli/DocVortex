"""记录目录和图文容器的竞争，输入保存完整原始字符，索引用输入顺序确定。"""
import inspect,os
from functools import wraps
from docvortex.analyzers.native.pdf import index_blocks,code_blocks,graphic_partitions,graphics,layout_visual_role_risk
from flash_calls import replace,save
from flash_scene import record
from flash_regions import region_cases
from flash_public import configured


def capture(op):
    """把不同容器入口投影为按原签名命名的参数集。"""
    def hook(f):
        """安装在实际调用点的观察者保留按位置传递和默认参数。"""
        @wraps(f)
        def inner(*args,**kw):
            """生成器只读一次，原调用和记录复用同一批成员。"""
            bound=inspect.signature(f).bind(*args,**kw)
            bound.apply_defaults()
            args=bound.arguments
            if 'marginal_lines'in args:args['marginal_lines']=list(args['marginal_lines'])
            q=record(args)
            result=f(*bound.args,**bound.kwargs)
            if op=='index':
                blocks,remaining=result
                rest=set(map(id,remaining))
                result_to_compare=dict(blocks=blocks,claimed=[i for i,l in enumerate(args['lines'])if id(l)not in rest],
                                       roles=[l.semantic_type for l in args['lines']])
            elif op=='graphic_blocks':
                blocks,claimed=result
                result_to_compare=dict(blocks=blocks,claimed=claimed,deferred=args['deferred'],
                    detached=None if args['detached_groups']is None else [[l.source_index for l in g]for g in args['detached_groups']],
                    owners=None if args['members_by_block']is None else {str(i):args['members_by_block'][id(b)]for i,b in enumerate(blocks)if id(b)in args['members_by_block']})
            else:result_to_compare=result
            save(op,q,record(result_to_compare))
            return result
        return inner
    return hook


def containers():
    """既跑独立的候选级用例，也保留真实页面中的竞争和空结果。"""
    os.environ.update(configured())
    for mod,fn,op in [
        (index_blocks,'_extract_index_blocks','index'),
        (code_blocks,'_detect_code_candidates','code_candidates'),
        (code_blocks,'_build_code_blocks','background'),
        (code_blocks,'_build_rule_delimited_code_blocks','rule_code'),
        (graphics,'_build_caption_graphic_blocks','caption'),
        (graphic_partitions,'build_native_graphic_partitions','partitions'),
        (layout_visual_role_risk,'collect_visual_tables','visual_tables'),
        (graphics,'_select_form_image_bboxes','form_boxes'),
        (graphics,'_build_form_image_blocks','form_blocks'),
        (graphics,'_build_graphic_like_blocks','graphic_blocks')]:
        replace(mod,fn,capture(op))
    return region_cases(['native_pdf_graphic_companions','flash_native_wrapped_content','flash_pdf_index_blocks',
              'flash_pdf_code_blocks','flash_pdf_graphics','flash_review_20261004','flash_review_20261011'])


def deferred(f):
    """延后认领会替换整个块列表，记录替换前后的成员以及字形证据。"""
    @wraps(f)
    def inner(blocks,regions,page_size,**kw):
        """只记录实际存在候选的调用，空列表可直接由外层全页装配验证。"""
        if not regions:return f(blocks,regions,page_size,**kw)
        q=record(dict(blocks=blocks,regions=regions,size=page_size,layout=kw.get('collect_layout_diagnostics',False)))
        result=f(blocks,regions,page_size,**kw)
        save('deferred',q,record(blocks))
        return result
    return inner


def vectors():
    """补足整体文档没有覆盖的分面图、延迟认领、分离等式和标题竞争。"""
    from docvortex.analyzers.native.pdf import pipeline
    from flash_calls import BASE
    os.environ.update(configured())
    replace(graphics,'_build_graphic_like_blocks',capture('graphic_blocks'))
    replace(graphics,'_detached_fraction_members',capture('fraction'))
    replace(graphics,'materialize_deferred_filled_regions',deferred)
    replace(pipeline,'_build_detached_equations',capture('detached'))
    files=['pdf_batch3_boundaries','pdf_phase1_layout','pdf_vector_regions','pdf_vector_regions_deferred','rule_text_acceleration',
       'pdf_analysis_api','pdf_batch4_equations','pdf_nested_fragment_ownership','pdf_severe_layout_regions',
       'flash_pdf_text_blocks','flash_pdf_formulas','flash_rule_generalization','flash_pdf_graphics']
    return sorted(str(p.relative_to(BASE/'tests').with_suffix(''))for p in (BASE/'tests').rglob('test_*.py') if p.stem[5:] in files)


def repaint(f):
    """记录重绘读者实际收到的几何参数及其原件检查结果，独立对照原始页面时再回到真实读者。"""
    @wraps(f)
    def inner(source,graphics,fixed_blocks,fully_linked_line_indices,verify):
        """在直接调用中仅用原版的逐次读者回答，单独验证调用参数和决策。"""
        calls=[]
        def check(*args):
            """复用原件可见性探测结果，包含未通过的尝试。"""
            answer=verify(*args)
            calls.append((args,answer))
            return answer
        q=record(dict(source=source,graphics=graphics,fixed=fixed_blocks,links=fully_linked_line_indices))
        boxes,confirmed,consumed=f(source,graphics,fixed_blocks,fully_linked_line_indices,check)
        if calls or boxes!=source.image_bboxes or consumed or len(source.image_bboxes)>=2:
            q['answers']=[v for _,v in calls]
            save('repaints',q,record(dict(calls=[a for a,_ in calls],boxes=boxes,confirmed=confirmed,consumed=[i for i,b in enumerate(graphics)if id(b)in consumed])))
        return boxes,confirmed,consumed
    return inner


def rasters():
    """覆盖原图、签名、组合图、复杂背景、图下注释和矢量等式。"""
    from docvortex.analyzers.native.pdf import raster_repaints,formulas,watermark_forms
    from flash_calls import BASE
    os.environ.update(configured())
    for mod,fn,op in [
        (graphics,'_build_raster_image_blocks','raster_blocks'),
        (graphics,'_merge_vertical_raster_tiles','tiles'),
        (formulas,'_build_vector_formula_blocks','vector_formulas'),
        (watermark_forms,'outlined_grid_crops','outlined_grids')]:
        replace(mod,fn,capture(op))
    replace(raster_repaints,'resolve_raster_repaints',repaint)
    proof_inputs(BASE)
    files=['covered_form_grids','pdf_vector_regions_deferred','pdf_raster_backdrops','flash_r21_public_raster_repaints','pdf_partial_raster_repaints','pdf_linked_raster','pdf_shadow_composites','pdf_reverse_frames','pdf_raster_occlusion',
        'flash_review_20261003','flash_review_20261011','flash_review_vector_prose_grounding','flash_rule_generalization',
        'pdf_vector_regions','pdf_batch4_equations','flash_pdf_formulas','flash_pdf_graphics','flash_pdf_samples',
        'raster_callouts','native_pdf_graphic_companions','flash_review_composite_grounding','pdf_batch3_boundaries']
    return sorted(str(p.relative_to(BASE/'tests').with_suffix(''))for p in (BASE/'tests').rglob('test_*.py') if p.stem[5:] in files)


def proof_inputs(base):
    """对同一组原生画布用上游 PDFium 接口验证绘制顺序，并保留真实文档用于 Rust 重放。"""
    from contextlib import closing
    import runpy,base64
    import pypdfium2 as pdfium
    from docvortex.document.pdf.native_objects import _extract_page_image_infos
    from docvortex.document.pdf.raster_repaints import verify_raster_repaint
    helpers=runpy.run_path(str(base/'tests/unittest/test_pdf_partial_raster_repaints.py'))
    for left,kw in [(45,{}),(200,{}),(45,dict(horizontal=True)),(45,dict(hole=True)),(45,dict(overhang=True)),(45,dict(reverse=True))]:
        data,vector=helpers['_paint_source'](left,**kw)
        with pdfium.PdfDocument(data) as doc,closing(doc[0]) as page:
            boxes=[x.bbox for x in _extract_page_image_infos(page,page.get_bbox(),page.get_rotation())]
            overlay,original=sorted(boxes,key=lambda b:(b[2]-b[0])*(b[3]-b[1]))
            ok=verify_raster_repaint(page,original,overlay,vector)
            save('proof',dict(pdf=base64.b64encode(data).decode(),original=original,overlay=overlay,vector=vector),ok)
