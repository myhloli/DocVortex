"""捕获固定 SDK 的原生分析、元数据及直接模型调用，不读当前原仓库工作树。"""
from collections import Counter
from dataclasses import asdict
import functools
from hashlib import sha256
import inspect
import json
import os
from pathlib import Path
import sys
import tempfile

import pytest
import docvortex as dv
from docvortex import api
from docvortex.analyzers.native import models
from docvortex.errors import DocumentError

ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'output/native'
SOURCES=OUT/'inputs'
ORIGINAL=ROOT/'output/oracle/source'
GROUPS={'web':'flash_html flash_epub flash_mhtml flash_markup_anchors flash_tex epub_backlinks epub_quoted_note_types'}
LIMITS={}
CASES={}
BUILTIN_OPEN=open


def digest(data):
    """指纹与文件名分离，重复样本共享一份原始字节。"""
    return sha256(data).hexdigest()


def packed(data):
    """在调用期间保存快照，防止原测试之后修改结果。"""
    return json.dumps(data,ensure_ascii=False,sort_keys=True,separators=(',',':'),allow_nan=False,default=str).encode()


def capture_options():
    """采集单测主动缩小的资源预算，不改变生产参数。"""
    return {name:getattr(mod,field) for name,(mod,field,base) in LIMITS.items() if getattr(mod,field)!=base}


def web_limits():
    """记录不同模块各自实际读取的常量。"""
    from docvortex.analyzers.native.html import resources,document
    from docvortex.analyzers.native.mhtml import resources as archived
    from docvortex.analyzers.native.epub import package
    from docvortex.analyzers.native.tex import reader,math
    from docvortex.document import mhtml
    for mod in (resources,document,archived,mhtml,package,reader,math):
        for k,v in vars(mod).items():
            if k.lstrip('_').startswith('MAX_') and isinstance(v,int):
                LIMITS['.'.join(mod.__name__.split('.')[-2:])+'.'+k]=(mod,k,v)


def outcome(op,value):
    """普通分析还要重放后处理及图片提取，原模型始终按全量协议采集。"""
    if op=='predict':
        return dict(pages=value)
    result=dict(diagnostics=[asdict(d) for d in value.diagnostics])
    if op=='extract_metadata':
        result.update(metadata=value.metadata.to_dict(skip_defaults=False),source_file_suffix=value.source_file_suffix)
    else:
        result['model']=value.model_json.to_dict(skip_defaults=False)
        try:
            doc=api.postprocess(value)
        except Exception as ex:
            result['post_error']=error(ex)
        else:
            result.update(middle=doc.middle_json.to_dict(skip_defaults=False),assets={k:digest(b)for k,b in doc.assets.items()})
    return result


def error(ex):
    """区分结构化 SDK 错误、特定格式异常和普通无效数据。"""
    return dict(kind=type(ex).__name__,code=getattr(ex,'code',None),message=str(ex),param=getattr(ex,'param',None))


def observe(owner,op,suffix=None,*,observe_injection=None):
    """包装 SDK 或模型方法并保留已经导入的公开别名。"""
    original=getattr(owner,op)
    sig=inspect.signature(original)

    @functools.wraps(original)
    def call(*args,**kwargs):
        """从可回读流复制输入但不改变调用前后的文件位置和异常对象。"""
        params=sig.bind(*args,**kwargs)
        params.apply_defaults()
        values=dict(params.arguments)
        values.pop('self',None)
        src=values.pop('file_binary' if suffix else 'source')
        if suffix:
            if not hasattr(src,'getvalue'):
                pos=src.tell()
                data=src.read()
                src.seek(pos)
            else:
                data=src.getvalue()[src.tell():]
            values['file_suffix']=suffix
        elif isinstance(src,(str,Path)):
            values['path']=str(Path(src).absolute())
            try:
                with BUILTIN_OPEN(src,'rb') as f:
                    data=f.read()
            except OSError:
                data=b''
        elif isinstance(src,bytes):
            data=src
        else:
            data=src.bytes
            values["pdf_document"]=True
        if values.get('source_context') is not None:
            values['source_context']=asdict(values['source_context'])
        request=dict(op=op,params=values,input=digest(data),limits=capture_options())
        location=SOURCES/request['input']
        if not os.path.isfile(location):
            with BUILTIN_OPEN(location,'wb') as stream:
                stream.write(data)
        row=dict(request=request)
        try:
            value=original(*args,**kwargs)
        except Exception as ex:
            row['error']=error(ex)
            raise
        else:
            row['result']=outcome(op,value)
            return value
        finally:
            node=os.environ.get('PYTEST_CURRENT_TEST',os.environ.get('NATIVE_FIXTURE','')).rsplit(' (',1)[0]
            if 'result' in row or 'error' in row:
                if observe_injection is not None:request.update(observe_injection(op))
                saved=packed(row)
                key=digest(saved)
                if key not in CASES:
                    CASES[key]=(saved,[])
                tests=CASES[key][1]
                if node not in tests:
                    tests.append(node)
    setattr(owner,op,call)
    if owner is api:
        for mod in list(sys.modules.values()):
            if getattr(mod,'__name__','').startswith('docvortex') and getattr(mod,op,None) is original:
                setattr(mod,op,call)


def save(folder):
    """保存不含明文测试正文的索引，详细结果仅存在于本地验收目录。"""
    stats=Counter()
    index=[]
    for key,(data,tests) in CASES.items():
        row=json.loads(data)
        p=row['request']
        params=p['params']
        group=params.get('file_suffix') or Path(params.get('path','')).suffix.lstrip('.') or ('mhtml' if any('mhtml' in s for s in tests)else 'detected')
        stats[group,p['op'],'error' if 'error' in row else 'ok']+=1
        index.append(dict(group=group,key=key,tests=tests))
        output=folder/key
        if output.exists():
            assert output.read_bytes()==data
        else:
            output.write_bytes(data)
    (folder/'index.json').write_text(json.dumps(index,ensure_ascii=False,indent=1))
    print(folder,len(CASES),stats,flush=True)


def main():
    """在独立临时目录执行固定标签测试，保留相对资源和符号链接原貌。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    group=sys.argv[1]
    SOURCES.mkdir(parents=True,exist_ok=True)
    folder=OUT/group
    folder.mkdir(exist_ok=True)
    if group in ('web','web-export'):
        web_limits()
    for op in ('extract_metadata','analyze'):
        observe(api,op)
    if group=='web-export':
        from loguru import logger
        logger.remove()
        for bundle in sorted((ROOT/'output/oracle/reference').glob('*/bundle')):
            key=bundle.parent.name
            for fmt in ('html','epub','tex'):
                for variant in (('default','full','mapped') if fmt=='html' else ('default',)):
                    path=ROOT/'output'/('render' if fmt=='html' else 'exports/reference')/key/(variant+'.'+fmt)
                    os.environ['NATIVE_FIXTURE']='export/'+key+'/'+path.name
                    try:
                        api.analyze(path.read_bytes(),file_suffix=fmt)
                    except (ValueError,DocumentError):
                        pass
            print(key,len(CASES),flush=True)
        save(folder)
        return
    if group=='web':
        for name in ('Html','Epub'):
            observe(getattr(models,name+'Model'),'predict',name.lower())
    os.chdir(ORIGINAL)
    temp=tempfile.mkdtemp(prefix='pytest-',dir=folder)
    suites=GROUPS[group].split() if group in GROUPS else sys.argv[2:]
    assert suites
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',temp,*['tests/unittest/test_'+s+'.py' for s in suites]])
    save(folder)
    sys.exit(code)


if __name__=='__main__':
    main()
