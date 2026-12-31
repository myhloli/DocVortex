"""仅开发验收使用。观测锁定版本 PDF 行内证据、表格判断与投影的直接调用。"""
from collections import Counter
from functools import wraps
from hashlib import sha256
from inspect import signature
from pathlib import Path
from types import SimpleNamespace
import json
import math
import os
import sys
import tempfile
import zlib
import pytest
from loguru import logger
import docvortex
from docvortex.analyzers.native.pdf.inline import detection,materialize,scripts,spacing
from docvortex.analyzers.native.pdf import spatial_text as spatial
from docvortex.analyzers.native.pdf import table_materialization as tm
from docvortex.analyzers.native.pdf._table_recovery import engine
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ORACLE,project

BASE=ORACLE/'source'
DEST=P/'calls'
INDEX={}
PENDING={}
SKIPS=[]


def fields(obj):
    """轻量模拟行和真实数据类投影到相同的 JSON 记录。"""
    if isinstance(obj,SimpleNamespace):return vars(obj)
    if hasattr(obj,'tolist'):return obj.tolist()
    return project(obj)


def encode(value):
    """确保数值原样往返，拒绝将不可编码的特殊输入混入正常样本。"""
    return json.dumps(value,default=fields,ensure_ascii=False,separators=(',',':'),allow_nan=False).encode()


def test_id():
    """定位实际测试函数，保留参数化场景。"""
    return os.environ.get('PYTEST_CURRENT_TEST','direct').rsplit(' (',1)[0]


def save(op,request,result):
    """相同请求只存一份，若动态替换导致结果不同则独立标记。"""
    if op in ('evaluate','recover','diagnose') and engine._select_candidate.__name__=='corrupt_cells':
        # 上游故障明确在选优之后替换单元正文，记录输入操作，避免读取参考输出驱动回放。
        request=dict(request,selection_fault="corrupt_cells")
    if 'table_input' in request and '[nan]' in test_id():
        # JSON 没有非有限数值，单独记录原始方向为 NaN 的索引供回放时恢复。
        from dataclasses import replace
        table=request['table_input']
        invalid=[i for i,c in enumerate(table.chars) if not math.isfinite(c.get('writing_angle',0))]
        assert invalid
        request=dict(request,nonfinite_angles=invalid,table_input=replace(table,chars=tuple(
            dict(c,writing_angle=0.) if i in invalid else c for i,c in enumerate(table.chars))))
    try:
        body=encode(request)
        expected=encode(result)
    except (TypeError,ValueError,OverflowError) as exc:
        SKIPS.append([op,test_id(),str(exc)[:100]])
        return
    name=op+'-'+sha256(body).hexdigest()
    digest=sha256(expected).hexdigest()
    if name in INDEX and INDEX[name]['digest']!=digest:
        name+='-'+digest
    if name not in INDEX:
        raw=b'{"request":'+body+b',"result":'+expected+b'}'
        (DEST/(name+'.zlib')).write_bytes(zlib.compress(raw,1))
        INDEX[name]=dict(key=name,op=op,digest=digest,tests=[])
    if test_id()not in INDEX[name]['tests']:INDEX[name]['tests'].append(test_id())


def replace(module,name,make):
    """同时更新已加载分析模块持有的等价引用，隔离测试进程结束后自然释放。"""
    f=getattr(module,name)
    wrapped=make(f)
    for modname,mod in list(sys.modules.items()):
        if modname.startswith('docvortex.analyzers.') and mod and vars(mod).get(name)is f:
            setattr(mod,name,wrapped)


def direct(module,name,op,omit=()):
    """保留输入的实际默认值；只排除不可移植且可由普通数据重建的加速对象。"""
    def make(f):
        """保持原函数签名与真实返回。"""
        sig=signature(f)
        @wraps(f)
        def wrapper(*args,**kwargs):
            """所有记录均在成功返回后写入。"""
            v=sig.bind(*args,**kwargs)
            v.apply_defaults()
            params={k:x for k,x in v.arguments.items()if k not in omit}
            result=f(*args,**kwargs)
            save(op,params,result)
            return result
        return wrapper
    replace(module,name,make)


def stages(kind):
    """将对同一组原始块依次调用的多个行内阶段组合成一次独立回放请求。"""
    def make(f):
        """只跟踪本轮调用持有的真实目标。"""
        @wraps(f)
        def wrapper(blocks,lines,page_size,**kwargs):
            """在首次修改前记录输入，诊断按调用方的实际开关采集。"""
            k=id(blocks)
            if k not in PENDING:
                PENDING[k]=[blocks,encode(blocks),{},None]
            PENDING[k][2][kind]=lines
            PENDING[k][2]['page_size']=page_size
            if kind=='scripts':PENDING[k][3]=kwargs.get('materialized_diagnostics')
            return f(blocks,lines,page_size,**kwargs)
        return wrapper
    replace(materialize,'apply_pdf_text_'+kind,make)


def observe_spans(f):
    """观测真实行内结果和脚标诊断，避免从中间参考输出驱动实现。"""
    @wraps(f)
    def wrapper(blocks):
        """只有原版显式提供的初始区间进入请求。"""
        v=PENDING.pop(id(blocks),None)
        if v is None:v=[blocks,encode(blocks),dict(page_size=[1.,1.]),None]
        result=f(blocks)
        save('apply',dict(blocks=json.loads(v[1]),evidence=v[2]),dict(blocks=blocks,diagnostics=v[3]))
        return result
    return wrapper


def observe_spacing(f):
    """记录加空格和抑制空格前后原文。"""
    @wraps(f)
    def wrapper(blocks,lines,page_size):
        """比较整个目标列表和未被认领的邻居。"""
        before=encode(blocks)
        result=f(blocks,lines,page_size)
        save('spaces',dict(blocks=json.loads(before),lines=lines,size=page_size),blocks)
        return result
    return wrapper


def table_tests():
    """在相同表格语料上分别采集公共接口与内部阶段，避免交叉替换。"""
    files=sorted((BASE/'tests/unittest').glob('test_native_pdf_table*.py'))
    return ['test_pdf_analysis_api','unittest/test_flash_pdf_tables','unittest/test_pdf_table_round2',
            'unittest/test_pdf_table_cache','unittest/test_pdf_grouped_tables',*('unittest/'+p.stem for p in files)]


def trace_vector(f):
    """记录每种绘图来源的尝试及候选，缺省诊断的调用不主动打开诊断。"""
    @wraps(f)
    def wrapper(table_input,text,diagnostics=None):
        """保留线上是否请求诊断的开关，不用参考文本作为回放输入。"""
        result=f(table_input,text,diagnostics)
        save('vector',dict(table_input=table_input,diagnose=diagnostics is not None),dict(candidates=result,attempts=diagnostics))
        return result
    return wrapper


def extra_bands():
    """合成完整的三线表、双层表头和前两列同步换组的行带，另保留一条歧义边界。"""
    from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableInput,NativeTableRule
    for cols in (3,4,5,7):
        for heads in (1,2,3):
            for prefix in range(min(3,cols-1)):
                for scale in (0.75,1.,2.):
                    w=50.*cols*scale
                    h=18.*(heads+6)*scale
                    chars=[]
                    for i in range(heads+6):
                        start=prefix if i>=heads and (i-heads)%2 else 0
                        for j in range(start,cols):
                            for k,ch in enumerate(f'{chr(65+j)}{i}'):
                                x,y=50.*j+12.+k*5.,18.*i+4.
                                chars.append(dict(char=ch,bbox=tuple(a*scale for a in (x,y,x+5.,y+10.)),char_idx=len(chars)))
                    rules=tuple(NativeTableRule((0.,y-0.2*scale,w,y+0.2*scale),0.4*scale,'horizontal')
                                for y in (0.2*scale,18.*heads*scale,h-0.2*scale))
                    table=NativeTableInput((0.,0.,w,h),(w,h),0,tuple(chars),rules)
                    engine.recover_native_pdf_table(table)



def trace_numeric(f):
    """在数值表路径只保留实际使用的字符、图元与行，避免注入页面缓存。"""
    from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableInput
    @wraps(f)
    def wrapper(source,excluded):
        """输入来自页面真实上游，记录原始框以及能保留归属的行号。"""
        out=f(source,excluded)
        page=NativeTableInput((0.,0.,*source.page_size),source.page_size,0,tuple(source.chars),
                engine.coerce_native_table_rules(source.drawing_lines),engine.coerce_native_table_rectangles(source.path_infos))
        lines=[(l.text,l.bbox,l.source_index) for l in source.lines]
        save('numeric_regions',dict(table_input=page,lines=lines,excluded=excluded),
                [dict(bbox=b.bbox,line_indices=sorted(b.line_indices))for b in out])
        return out
    return wrapper


def extra_numeric(detect):
    """补充数值条件刚好满足、少一项、变换坐标、已排除区域和无横线情况。"""
    hits=0
    for scale,shift in [(1.,0.),(0.8,13.),(1.3,21.)]:
        for n in [3,5,10]:
            lines=[]
            chars=[]
            for row in range(n+1):
                fields=['科目','当前','此前','变动'] if row==0 else ['条目甲',f'({120+row})',str(40+row),str(-row)]
                for col,s in enumerate(fields):
                    x=15 if col==0 else [0,210,280,350][col]-5*len(s)
                    top=10+row*25
                    lines.append(SimpleNamespace(text=s,source_index=len(lines),bbox=tuple(v*scale+shift for v in(x,top,x+5*len(s),top+10))))
                    for c in s:
                        chars.append(dict(char=c,char_idx=len(chars),font=dict(name='Test',size=10.*scale,weight=400),
                                   bbox=tuple(v*scale+shift for v in(x,top,x+5,top+10))))
                        x+=5
            rules=[SimpleNamespace(bbox=tuple(v*scale+shift for v in(0,y,390,y+0.5)),width=0.5*scale,orientation="horizontal")for y in [0,30,35+25*n]]
            source=SimpleNamespace(page_size=(500*scale,500*scale),lines=lines,chars=chars,drawing_lines=rules,path_infos=[])
            hits+=len(detect(source,[]))
            detect(source,[(0.,0.,*source.page_size)])
            detect(SimpleNamespace(**(vars(source)|dict(lines=lines[:-1]))),[])
            detect(SimpleNamespace(**(vars(source)|dict(drawing_lines=[]))),[])
    assert hits>0,hits



def trace_order(f):
    """记录纯几何样本和真实选页可查询的完整相邻页，测量顺序及所有修复原因。"""
    from base64 import b64encode
    from copy import deepcopy
    from flash_tagged import ranges
    @wraps(f)
    def wrapper(pages,marked_pages,roles,document,*,declared_ua=None,repairs=None):
        """真实文档用原件字节复测缺页处的边缘页码；纯几何样本没有源文件。"""
        q=dict(pages=ranges(deepcopy(pages)),marked=[(p.page_index,p.size)for p in marked_pages],
               roles=roles,data=b64encode(document.bytes).decode()if hasattr(document,'bytes')else None,ua=declared_ua)
        records=[] if repairs is None else repairs
        f(pages,marked_pages,roles,document,declared_ua=declared_ua,repairs=records)
        save('tag_order',q,dict(pages=ranges(pages),repairs=records))
    return wrapper


def trace_merge(f):
    """保留删除底图标记之前的输入，验证残余块插入位置。"""
    from copy import deepcopy
    from flash_tagged import ranges
    @wraps(f)
    def wrapper(trusted,fallback,page_size):
        """先复制原始输入再执行原有排序。"""
        q=dict(trusted=ranges(deepcopy(trusted)),fallback=ranges(deepcopy(fallback)),size=page_size)
        out=f(trusted,fallback,page_size)
        save('tag_merge',q,ranges(out))
        return out
    return wrapper


def hooks(group):
    """按验收组注册函数和原始测试文件，不导入当前工作树。"""
    if group in ("text_rules","context_rules"):
        import flash_detail
        return flash_detail.hooks(group)
    if group=="margins":
        import flash_margins
        return flash_margins.hooks()
    if group=="boundaries":
        import flash_boundaries
        return flash_boundaries.hooks()
    if group=="markers":
        from docvortex.analyzers.native.pdf import visual_annotations as annotations
        direct(annotations,'_is_strong_caption_text','caption_marker')
        direct(annotations,'_is_strong_footnote_text','note_marker')
        return ['unittest/test_flash_pdf_visual_annotations']
    if group=="guards":
        import flash_guards
        return flash_guards.hooks()
    if group=="risks":
        from flash_risk import risks
        return risks()
    if group in ("breaks","assemble","association","paragraphs"):
        import flash_assembly
        return getattr(flash_assembly,group)()
    if group in ("doc_notes","profiles","structural"):
        import flash_document
        return getattr(flash_document,group)()
    if group in ("resplit","closing","display_math","spatial_math","early_math","native_prose","page_notes"):
        import flash_rows
        return getattr(flash_rows,group)()
    if group=='inline':
        for key in ['links','styles','scripts']:stages(key)
        replace(materialize,'materialize_pdf_inline_spans',observe_spans)
        replace(spacing,'apply_spacing_lines',observe_spacing)
        direct(spacing,'prepare_spacing_lines','space_lines')
        direct(detection,'detect_pdf_text_style_lines','styles')
        direct(detection,'detect_pdf_text_link_lines','links')
        direct(scripts,'detect_pdf_text_script_lines','scripts',('_owned_inputs',))
        direct(scripts,'_refine_math_script_tokens','tokens')
        return ['test_pdf_analysis_api','test_pdf_cpu_evidence','test_pdf_tight_spacing','test_pdf_numeric_citations',
                'unittest/test_pdf_script_conflicts','unittest/test_flash_pdf_scripts','unittest/test_pdf_text_styles']
    if group=='refine':
        for f,op in [('refine_repeated_body_bands','repeated'),('refine_column_seams','seams'),('refine_single_column_grid','single')]:
            direct(engine,f,op)
        extra_bands()
        return [*table_tests(),'unittest/test_pdf_banded_rowspan']
    if group=='order':
        from docvortex.analyzers.native.pdf import tagged_order,tagged
        replace(tagged_order,'prefer_geometric_tagged_order',trace_order)
        replace(tagged,'_ordered_merge',trace_merge)
        direct(tagged_order,'sort_tagged_blocks','tag_sort')
        return ['test_pdf_tagged_geometric_order','unittest/test_pdf_linked_raster','test_pdf_structure']
    if group=='normalize':
        import docvortex.content as content
        from copy import deepcopy
        f=content.normalize_pdf_model_text
        @wraps(f)
        def normalize(model_list):
            """对比原地改写前后的模型，重复运行同一输入时检验幂等性。"""
            request=dict(model=deepcopy(model_list))
            assert f(model_list)is None
            save('normalize',request,model_list)
        content.normalize_pdf_model_text=normalize
        return ['test_pdf_model_text_normalization','test_pdf_symbol_normalization']
    if group=='numeric':
        from docvortex.analyzers.native.pdf import table_detection as td
        replace(td,'_detect_aligned_numeric_tables',trace_numeric)
        extra_numeric(td._detect_aligned_numeric_tables)
        return [*table_tests(),'unittest/test_pdf_banded_rowspan','unittest/test_flash_review_20261008_generalization']
    if group=="rasters":
        import flash_containers
        return flash_containers.rasters()
    if group=="vectors":
        import flash_containers
        return flash_containers.vectors()
    if group=="containers":
        import flash_containers
        return flash_containers.containers()
    if group=="blocks":
        import flash_blocks
        return flash_blocks.blocks()
    if group=="regions":
        import flash_regions
        return flash_regions.regions()
    if group=="forms":
        import flash_scene
        return flash_scene.forms()
    if group=="repair":
        import flash_scene
        return flash_scene.repair()
    if group=="geometry":
        import flash_scene
        return flash_scene.geometry()
    if group=='graphics':
        import flash_scene
        return flash_scene.graphics()
    if group=='grids':
        from docvortex.analyzers.native.pdf._table_recovery import candidate,vector
        direct(candidate,'build_candidate','grid',('diagnostics',))
        replace(vector,'build_vector_candidates',trace_vector)
        return table_tests()
    if group in ('table','bands'):
        direct(engine,'_evaluate_native_pdf_table','evaluate')
        direct(engine,'diagnose_native_pdf_table','diagnose')
        direct(engine,'recover_native_pdf_table','recover')
        direct(tm,'recover_table_result','render_table',('_owned_script_inputs',))
        direct(spatial,'project_ocr_table_text','ocr')
        direct(spatial,'project_pdf_spatial_text','spatial')
        if group=='bands':
            extra_bands()
            return ['unittest/test_pdf_banded_rowspan','unittest/test_flash_pdf_layout_repairs',
                    'unittest/test_flash_pdf_text_visibility','unittest/test_flash_review_20261003',
                    'unittest/test_flash_review_20261008_generalization','test_pdf_tight_spacing']
        return table_tests()
    if group=='ocr':
        import random
        rng=random.Random(4539334)
        direct(spatial,'project_ocr_table_text','ocr')
        from docvortex.analyzers.pdf import project_table_text
        for sample in (None,[],[[],[None],[[1,2],['xy',1.]],[[1],['word','invalid']],[[[1,2],[4,5]],[' a ',1.]]]):
            project_table_text(sample,(20,20))
        for i in range(512):
            w,h=rng.randrange(-2,2001),rng.randrange(-2,2001)
            items=[]
            for j in range(i%31):
                x,y=rng.uniform(-3,1.03*w),rng.uniform(-10,1.04*h)
                width,height=rng.uniform(0,80),rng.uniform(3,18)
                points=[[x,y],[x+width,y+1],[x+width,y+height],[x,y+height]]
                items.append([points,[rng.choice(['印刷体','ﬂower','“A”','Ⅲ','⚡',' 100元','a–b','foo','!',None,'',4.]),rng.random()]])
            project_table_text(items,(w,h))
        return []
    raise ValueError(group)


def main(group):
    """在临时测试目录采集出自固定版本的真实调用和来源清单。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    DEST.mkdir(exist_ok=True,parents=True)
    logger.remove()
    files=hooks(group)
    os.chdir(BASE)
    code=0 if not files else pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(prefix=group+'-',dir=DEST),
                      *('tests/'+f+'.py'for f in files)])
    rows=list(INDEX.values())
    print(Counter(v['op']for v in rows),'unserializable',len(SKIPS),SKIPS[:3],flush=True)
    (DEST/(group+'-skips.json')).write_bytes(encode(SKIPS))
    (DEST/(group+'.json')).write_bytes(encode(rows))
    sys.exit(code)


if __name__=='__main__':
    sys.modules.setdefault('flash_calls',sys.modules[__name__])
    main(sys.argv[1])
