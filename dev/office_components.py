"""只在参照进程记录 Office 公用部件的真实调用输入和原值，单独验证图片和公式。"""
import os
import sys
import inspect
import json
import tempfile
from functools import wraps
from pathlib import Path
from collections import Counter
from lxml import etree
sys.path.insert(0,str(Path(__file__).resolve().parent))
import office_reference as office
from office_reference import ref
from docvortex.analyzers.native.office.equation import image as embedded,omml,mtef,mtef_v5
from docvortex.analyzers.native.office import image

rows={}
folder=ref.OUT/'office-parts'


def store(data):
    """同一原始图片只保存一次。"""
    key=ref.digest(data)
    p=ref.SOURCES/key
    if not p.exists():
        with ref.BUILTIN_OPEN(p,'wb')as f:
            f.write(data)
    return key


def wrap(owner,name,kind):
    """对真实方法做透明观察，模拟回调与常规文件使用独立请求。"""
    old=getattr(owner,name)
    params=inspect.signature(old)

    @wraps(old)
    def invoke(*args,**kwargs):
        """对累积预算仅观察未命中缓存的输入，缓存命中在完整文档中复验。"""
        bound=params.bind(*args,**kwargs)
        options=bound.arguments.copy()
        obj=options.pop('self',None)
        data=options.pop(next(iter(options)))
        if kind=='omml':
            if isinstance(data,etree._Element):
                data=etree.tostring(data,with_tail=False)
            else:
                import xml.etree.ElementTree as xml
                data=xml.tostring(data)
        if not isinstance(data,bytes):
            return old(*args,**kwargs)
        request=dict(op=kind,limits=ref.capture_options(),input=store(data))
        if kind in ('image','embedded'):
            request.update(part=str(options.get('part_name')or ''),mime=options.get('content_type')or'')
        if kind=='image':
            request['size']=options.get('render_size_emu')
            limited=options.get('limit_reason') is not None
            decoder=options.get('equation_decoder')
            mocked=image.render_metafile is not original_renderer or image._serialize_metafile is not original_serialize
            if mocked:
                return old(*args,**kwargs)
        if kind=='embedded':
            if embedded._wmf_comments is not original_comments:
                request['limits']['equation.image.comments.reserve']=0
            hint=embedded._format_hint(data,request['part'],request['mime'])
            if (hint,bytes.fromhex(request['input']))in obj._cache:
                return old(*args,**kwargs)
            request['total']=obj.total_bytes
        row={'request':request}
        try:
            result=old(*args,**kwargs)
        except Exception as e:
            row['error']=ref.error(e)
            raise
        else:
            if kind=='omml':
                result_text=obj.latex
            elif kind=='image':
                request['limited']=limited or bool(decoder and decoder.check_limit(data,request['part'],request['mime']))
                result_text=result
            else:
                result_text=result
            row['result']=result_text
            if kind=='embedded':
                row['total']=obj.total_bytes
            return result
        finally:
            key=ref.digest(ref.packed(row))
            if key not in rows:
                rows[key]=row
                row['tests']=[]
            tests=rows[key]['tests']
            test=os.getenv('PYTEST_CURRENT_TEST',os.getenv('NATIVE_FIXTURE','')).split(' (')[0]
            if test not in tests:
                tests.append(test)
    setattr(owner,name,invoke)
    if not inspect.isclass(owner):
        for mod in list(sys.modules.values()):
            if getattr(mod,'__name__','').startswith('docvortex')and getattr(mod,name,None)is old:
                setattr(mod,name,invoke)


original_comments=embedded._wmf_comments
original_serialize=image._serialize_metafile
original_renderer=image.render_metafile


def main():
    """运行全部 v0.11.2 Office 家族和导出样本，保留解码失败与成功两类记录。"""
    folder.mkdir(parents=True,exist_ok=True)
    ref.SOURCES.mkdir(exist_ok=True,parents=True)
    office.observe()
    wrap(omml.oMath2Latex,'__init__','omml')
    for name in ('mtef','mtef_v3','mtef_v5','equation_native','equation_object'):
        wrap(mtef,'decode_'+name,name)
    wrap(mtef_v5,'decode_mtef_v5','mtef5')
    wrap(embedded.OfficeImageEquationDecoder,'decode','embedded')
    wrap(image,'serialize_office_image','image')
    os.chdir(ref.ORIGINAL)
    temp=tempfile.mkdtemp(dir=folder)
    status=ref.pytest.main(['-q','-p','no:cacheprovider','--basetemp',temp,*['tests/unittest/test_'+s+'.py'for s in office.SUITES]])
    office.exported()
    (folder/'parts.json').write_bytes(ref.packed(list(rows.values())))
    print(len(rows),Counter(x['request']['op']for x in rows.values()))
    sys.exit(status)


if __name__=='__main__':
    main()
