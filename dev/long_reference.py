"""冻结长页 PDF 原测试的直接调用、资源预算、嵌入位图、分片映射及内部证据。"""
from collections import Counter
from dataclasses import asdict
from functools import wraps
import inspect
import os
from pathlib import Path
import json
import tempfile
import sys
from loguru import logger
import pytest
import docvortex
from docvortex.document import pdf_pagination as pp,_vector_pdf as vp,_single_image_pdf as sp
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pagination_reference import BASE,OUT,BLOBS,blob,digest
ROWS={}
trace=[]


def plan_record(plan):
    """冻结计划包含排序和数值类型，供独立 Rust 计划核验。"""
    return dict(plan=plan.to_dict(),canonical=plan.to_json(),sha=plan.sha256,rects=plan.source_rects)


def outcome(result):
    """保留不适用原因和全部映射，仅用哈希代替大型二进制内容。"""
    if result is None:return None
    v=vars(result).copy()
    v['pdf']=blob(v.pop('pdf_bytes'))
    source=v.pop('source_image_bytes')
    v['source']=blob(source)if source is not None else None
    if result.plan is not None:v.update(plan_record(result.plan))
    v['page_mappings']=[asdict(m)for m in result.page_mappings]
    return v


def limits():
    """记录上游测试调整的预算。以实际生效的钩子区分故障注入和普通样本。"""
    return dict(file=pp._MAX_PDF_BYTES,native=pp._MAX_NATIVE_ITEMS,memory=pp._MAX_MONOLITHIC_PIXELS,
                stream=vp._MAX_STREAM,ops=vp._MAX_OPS,count=vp._MAX_STREAM_COUNT,glyph=vp._MAX_GLYPH_STREAMS,
                slices=vp._MAX_SLICE_BYTES,remove_text=vp.build_slices.__name__=='missing_text',
                retry=vp.detect_stitched_form_cuts.__name__=='<lambda>',
                broken=pp._native_protection.__name__=='broken_geometry'or sp._prepare_image_pdf.__name__=='broken_planner')


def evidence(name):
    """收集成功执行的关键计算，定位几何、保护区、渲染像素与切点差异。"""
    f=getattr(pp,name)

    @wraps(f)
    def observed(*args,**kwargs):
        """不改变调用顺序和返回值。"""
        res=f(*args,**kwargs)
        if name=='_native_protection':
            trace.append(dict(op=name,args=args[1:],value=res,kwargs=kwargs))
        if name=='_plan_rendered_page':
            trace.append(dict(op=name,index=args[1],geometry=args[2],options=asdict(args[3]),
                              value=plan_record(res[0])))
        if name=='_render_rgb_array':
            trace.append(dict(op=name,args=args[1:],rgb=digest(memoryview(res))))
        return res
    setattr(pp,name,observed)


def record(name):
    """捕获真实 PDF 字节输入，忽略无法跨语言构造的非整数和动态替换类型。"""
    f=getattr(pp,name)
    sig=inspect.signature(f)

    @wraps(f)
    def wrapped(*args,**kwargs):
        """同时保留成功结果、错误以及用例名。"""
        bound=sig.bind(*args,**kwargs)
        bound.apply_defaults()
        params=dict(bound.arguments)
        data=params.pop("pdf_bytes")
        options=params.get("pagination")
        width=params.get('render_max_width',1440)
        if not isinstance(data,bytes)or not isinstance(options,pp.ImagePaginationOptions)or type(width)is not int or width<0:
            return f(*args,**kwargs)
        params['pagination']=asdict(options)
        row=dict(op=name,input=blob(data),params=params,limits=limits())
        test=os.environ.get('PYTEST_CURRENT_TEST','real').split(' (call)')[0]
        trace.clear()
        try:
            result=f(*args,**kwargs)
        except Exception as exc:
            row['error']=dict(kind=type(exc).__name__,message=str(exc))
            raise
        else:
            row['out']=outcome(result)
            return result
        finally:
            if 'out'in row or 'error'in row:
                row['trace']=trace
                key=json.dumps(row,ensure_ascii=False,allow_nan=False)
                names=ROWS.setdefault(key,[])
                if test not in names:names.append(test)
    setattr(pp,name,wrapped)


def main():
    """只读安装自固定标签的基线，在临时测试目录执行原套件。"""
    assert docvortex.__version__=='0.11.2'and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    BLOBS.mkdir(parents=True,exist_ok=True)
    logger.remove()
    for name in ['preflight_long_page_pdf','prepare_long_page_pdf']:record(name)
    for name in ['_native_protection','_plan_rendered_page','_render_rgb_array']:evidence(name)
    os.chdir(BASE)
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(prefix='long-',dir=OUT),
                      'tests/test_pdf_pagination.py','tests/test_wide_folds.py'])
    if code:sys.exit(code)
    rows=[dict(**json.loads(raw),tests=tests)for raw,tests in ROWS.items()]
    print(len(rows),Counter((r['op'],r.get('error',{}).get('kind'),(r.get('out')or{}).get('strategy'))for r in rows))
    (OUT/'long.json').write_text(json.dumps(rows,ensure_ascii=False,allow_nan=False))


if __name__=='__main__':main()
