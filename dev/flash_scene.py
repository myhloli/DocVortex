"""定向采集整页构造的原件证据，保留实际字号、字形、方向和每项图形候选。"""
from dataclasses import fields,is_dataclass
from functools import wraps
from types import SimpleNamespace
from docvortex.analyzers.native.pdf import graphics as g, isolated_graphics as iso, table_filled_grid as fill, table_rules as rules
from docvortex.analyzers.native.pdf.models import _PageSource,_LineItem
from docvortex.document.pdf._document import PDFPathInfo
from flash_pipe import CACHES,portable
from flash_calls import save,replace


def record(x):
    """展开图元与实际字符，排除加速缓存以及跨进程不可移植的对象身份。"""
    if isinstance(x,bytes)and len(x)%8:return dict(opaque=x.hex())
    if is_dataclass(x):return {f.name:record(getattr(x,f.name)) for f in fields(x)if f.name not in CACHES}
    if isinstance(x,SimpleNamespace):return record(vars(x))
    if isinstance(x,(tuple,list)):return [record(a) for a in x]
    if isinstance(x,dict):
        if any(isinstance(k,(tuple,frozenset))for k in x):return [[record(k),record(v)]for k,v in sorted(x.items())]
        return {str(k):record(v)for k,v in x.items()}
    return portable(x)


def trace(op):
    """输入和结果分开记录；组段函数原地改写行，所以必须先取得输入。"""
    def make(f):
        """安装只读观察者。"""
        @wraps(f)
        def wrapper(source,*args,**kwargs):
            """上游的调用按原签名进入分析函数。"""
            request=dict(source=record(source),args=record(args),kwargs=record(kwargs))
            out=f(source,*args,**kwargs)
            if op=='descriptions':expected=[l.paragraph_group for l in source.lines]
            elif op=='filled':expected=out
            else:expected=[list(map(float,v)) for v in out]
            save(op,request,expected)
            return out
        return wrapper
    return make


def extra():
    """按尺度和负对照独立变换输入，覆盖宽松 CJK 框、堆叠柱形和独立矢量图。"""
    for scale in (0.5,1.,1.75,3.,5.):
        def box(x,y,r,b):
            """按文档缩放几何，固定图形间相对距离。"""
            return tuple(float(n*scale)for n in (x,y,r,b))
        for n in (19,20,25):
            chars=[dict(char='中',bbox=box(10*i,0,10*i+10,24),tight_bbox=box(10*i,6,10*i+10,16),char_idx=i)for i in range(n)]
            for ticks in (2,3,5):
                lines=[_LineItem(str(10*i),box(50,70+i*20,70,80+i*20),0,i,effective_height=10.*scale)for i in range(ticks)]
                bars=tuple(box(90+24*i,70+i*10,100+24*i,160)for i in range(5))
                paths=[PDFPathInfo(box(90,70,196,160),25,True,False,0,0,(50,100,150,255),bars)]
                source=_PageSource((500.*scale,700.*scale),lines,chars,[],path_infos=paths)
                g._detect_stacked_column_graphics(source,10.*scale)
                source.lines=[]
                source.path_infos=[PDFPathInfo(box(220+i*24,180,260+i*24,220),40,True,False,0,i,(55,77,99,255),())for i in range(ticks)]
                g._detect_native_diagram_components(source,10.*scale)


def graphics():
    """覆盖合成图形、完整文件和判断边界；不按输出筛选样本。"""
    for op,name in [('strong_scene','_detect_strong_graphic_bboxes'),('diagram','_detect_native_diagram_components'),
                    ('stacked','_detect_stacked_column_graphics'),('axes','_detect_native_raster_axis_graphics'),
                    ('bars','_detect_native_bar_graphics'),('rings','_detect_captioned_concentric_path_graphics'),
                    ('descriptions','group_native_raster_chart_descriptions')]:
        replace(g,name,trace(op))
    replace(iso,'isolated_vector_components',trace('isolated'))
    replace(rules,'_native_multicolumn_grid_bboxes',trace('multi_grid'))
    replace(fill,'_detect_tiled_fill_table_candidates',trace('filled'))
    extra()
    return ['test_native_cjk_metrics','test_rule_numeric_graphics_acceleration',
            *['unittest/test_'+v for v in ('flash_review_20261003','flash_pdf_graphics','flash_table_grid_repairs',
               'flash_review_composite_grounding','native_pdf_table_regions','flash_review_20261004','flash_review_20261011')]]


def trace_geometry(f):
    """冻结计划构建前的字形侧表和构建后的各方向诊断，包含未产生修复的行。"""
    from copy import deepcopy
    from docvortex.analyzers.native.pdf.char_geometry import apply_line_geometry_repairs
    @wraps(f)
    def wrapper(lines_by_page,geometries,page_sizes,**kwargs):
        """按原接口生成修复计划，分别对副本应用认领前后的修复。"""
        from docvortex.analyzers.native.pdf import char_geometry as rules
        # 上游显式替换准入函数的专项应走同一强制分支，与正常风险判断分开验证。
        forced=rules._document_requires_full_geometry.__name__=="full_layout"
        request=dict(force_layout=forced,pages=[dict(lines=record(lines),geometry=record(g),size=size)
                            for lines,g,size in zip(lines_by_page,geometries,page_sizes,strict=True)])
        plan=f(lines_by_page,geometries,page_sizes,**kwargs)
        def apply(trim):
            """仅投影几何和字形无关的行级变化。"""
            result=[]
            for i,lines in enumerate(lines_by_page):
                page=deepcopy(lines)
                apply_line_geometry_repairs(page,page_index=i,plan=plan,allow_y_trim=trim)
                result.append([{k:getattr(l,k)for k in ('bbox','source_bbox','ink_bbox','baseline','em_height','effective_height',
                         'geometry_state','geometry_confidence','split_y_candidate','style_scale_repaired')}for l in page])
            return result
        save('geometry',request,dict(plan=plan.to_dict(),before=apply(False),after=apply(True)))
        return plan
    return wrapper


def geometry():
    """采集真实排版修复边界及原始几何测试。"""
    from docvortex.analyzers.native.pdf import char_geometry
    from flash_calls import direct
    replace(char_geometry,'build_document_geometry_plan',trace_geometry)
    direct(char_geometry,'_line_loose_tier_offsets','offsets')
    return ['unittest/test_flash_pdf_char_geometry','unittest/test_pdf_unicode_error_line_repair',
            'unittest/test_flash_office_models']


def trace_repair(f):
    """记录原始字形、回调应答与回写变化，期望候选不提供给 Rust。"""
    from collections.abc import Mapping
    @wraps(f)
    def wrapper(lines,chars,geometry,page_index,page_size,errors,candidate_ids,repairer):
        """只观察迭代器本次实际发出的原始编号，必须保留上游回调的原始类型检查。"""
        request=dict(lines=record(lines),chars=record(chars),tight=record(geometry.tight_bboxes),
                     page=page_index,size=page_size,errors=sorted(errors),start=0,answer={})
        def ids():
            """只在原函数消费计数器时读取输入。"""
            for i,value in enumerate(candidate_ids):
                if not i:request['start']=value
                yield value
        calls=[]
        def call(items):
            """将回调中有类型的文本响应放回请求，非文本按缺失处理。"""
            calls.append(record(items))
            response=repairer(items)
            if isinstance(response,Mapping):
                request["answer"]={k:v for k,v in response.items()if isinstance(k,int)and isinstance(v,str)}
            return response
        out=f(lines,chars,geometry,page_index,page_size,errors,ids(),call)
        def project_line(l):
            """源序号与文字成对记录，同时检查重新分类后的段落末尾和数字角色。"""
            return dict(text=l.text,marker=l.note_marker_value,numbered=l.numbered_heading_start,terminal=l.paragraph_terminal,
                        chars=[(c['char_idx'],c['char'])for c in l.chars])
        result=dict(calls=calls,lines=[project_line(l)for l in lines],chars=None if out is None else [(c['char_idx'],c['char'])for c in out.chars])
        save('repair',request,result)
        return out
    return wrapper


def repair():
    """将重复片段、连字、汉字、空位与长度变化的确定性变体送入正式修复函数。"""
    from docvortex.analyzers.native.pdf import unicode_error_repair as u
    from docvortex.document.pdf import PDFPageTextGeometry
    from itertools import count
    import random
    replace(u,'repair_unicode_error_lines',trace_repair)
    rng=random.Random(111275)
    for i in range(600):
        old=[rng.choice(['a','a','b','b',' ','.','?','文','0','fi'if i%4==0 else 'c'])for _ in range(rng.randrange(1,26))]
        old[rng.randrange(len(old))]='?'
        chars=[dict(char=t,char_idx=j,bbox=[float(j),2.,float(j+1),12.])for j,t in enumerate(old)]
        lines=[_LineItem(''.join(old),(0.,2.,float(len(old)),12.),0,0,chars=chars)]
        answer=''.join(rng.choice('aaaabbbbc文  .?0')for _ in range(rng.randrange(1,30)))
        u.repair_unicode_error_lines(lines,chars,PDFPageTextGeometry(chars,{},{}),0,(50.,20.),{j for j,t in enumerate(old)if t=='?'},count(),lambda l:{0:answer})
    return ['unittest/test_pdf_unicode_error_line_repair']


def form_state(s):
    """按来源序号保存表单展开后的文本、几何、路径深度和保留成员。"""
    return dict(boxes=s.form_bboxes,retained=portable(s.retained_page_forms),
        members=portable(s.form_member_sources),paths=portable(s.form_path_sources),
        depths=[p.form_depth for p in s.path_infos],types=[l.semantic_type for l in s.lines])


def page_trace(op):
    """独立比较页边分配、表单角色和页眉横线，输入在调用前冻结。"""
    def make(f):
        """保持测试框架中的原签名。"""
        @wraps(f)
        def wrapper(sources):
            """从真实图元重建页面，对照也记录空页和未命中的页。"""
            q=dict(pages=record(sources))
            result=f(sources)
            save(op,q,portable(result)if op=='separators'else[form_state(s)for s in sources])
            return result
        return wrapper
    return make


def forms():
    """对照表单、相邻页及页码解析，覆盖宽窄字符和编号误报。"""
    from docvortex.analyzers.native.pdf import form_roles,auxiliary_text as aux,pipeline
    replace(aux,'_classify_raw_page_marginals',page_trace('marginals'))
    replace(form_roles,'normalize_page_forms',page_trace('forms'))
    replace(pipeline,'_detect_repeated_header_separator_bboxes',page_trace('separators'))
    for v in ['〇','四百一十五','四十','十','两千','Ⅲ','IV','cd','MMMCMX','MMMMM','0000','١٢','１２','Ⅻ','两百','ⅢX','第1章','ABC','10000']:
        for prefix in ['','Page ',' • ',' 第','-','第 ']:
            for tail in ['',' of 49','/三十',' 共 ４９页 ',' · ',' )']:
                s=prefix+v+tail
                n=aux._parse_page_number_value(s)
                save('page_number',dict(text=s),str(n)if n is not None else None)
    for a in ['2024:123','一二','A.B. 12, 15','178:9–12','10.5.21','arXiv: 123','(A32)','Ⅰ foo','Teil 4 Straße','Chapter One','Studies in Oncology','Ｃｏｌｕｍｎ　9','']:
        for b in [a,a.casefold(),a[::-1],a+' ',a+'X',a+'xx',a.replace('9','24'),a.replace('4','2')]:
            save('margin_text',dict(a=a,b=b),aux._marginal_text_matches(a,b))
    return ['test_pdf_phase1_layout','test_pdf_batch4_equations',
        *['unittest/test_'+s for s in ('covered_form_grids','flash_pdf_pipeline','flash_rule_generalization',
              'pdf_unicode_error_line_repair','flash_pdf_layout_repairs','flash_review_20261011')]]
