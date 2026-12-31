"""采集三个二进制写入器的原始入口、资源回调次序及结果，保留错误和故障注入。"""
from collections import Counter
from dataclasses import asdict
from datetime import datetime
from functools import wraps
from hashlib import sha256
import inspect
import json
import os
from pathlib import Path
import sys
import pytest
from docvortex.render import epub,docx,pdf
from docvortex.render._internal.pdf import diagnostics
from docvortex.schema import MiddleJson

root=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(root/"dev"))
from render_cases import encode
dest=root/"output/exports/direct"
cases={}
typed=[]
originals={}


def encode_arg(value):
    """保留带偏移的时区和严格的原输入协议。"""
    if isinstance(value,datetime):
        return value.isoformat()
    return encode(value)


def store(folder,data):
    """按原始字节内容寻址，拒绝已有同名文件遭改写。"""
    key=sha256(data).hexdigest()
    path=dest/folder/key
    if path.exists():
        assert path.read_bytes()==data
    else:
        path.write_bytes(data)
    return key


def rejected(error):
    """保留公开错误定位字段，类型契约和宿主错误另行记录。"""
    return dict(kind=type(error).__name__,message=str(error),**{k:getattr(error,k,None) for k in ('code','param','block_type','page_idx','block_index')})


def record(module,suffix):
    """在公开函数外围跟踪调用，不修改旧实现分支。"""
    name="render_"+suffix
    fn=getattr(module,name)
    originals[suffix]=fn
    signature=inspect.signature(fn)
    @wraps(fn)
    def call(*args,**kwargs):
        """捕获单次文档、选项、回调实际返回值与错误。"""
        bound=signature.bind(*args,**kwargs)
        bound.apply_defaults()
        params=dict(bound.arguments)
        resolver=params.pop("asset_resolver",None)
        refs=[]
        suite=os.environ.get("PYTEST_CURRENT_TEST","direct").split(" (")[0]
        if callable(resolver):
            def resolve(path):
                """拦截宿主回调响应，保留原有返回或异常。"""
                try:
                    blob=resolver(path)
                except Exception as exc:
                    refs.append(dict(path=path,error=rejected(exc)))
                    raise
                if isinstance(blob,bytes):
                    refs.append(dict(path=path,sha256=store('assets',blob)))
                else:
                    refs.append(dict(path=path,invalid=repr(blob)))
                return blob
            bound.arguments["asset_resolver"]=resolve
        state=diagnostics._diagnostics.get()
        receipt={}
        start=len(state or [])
        with diagnostics.collect_pdf_diagnostics() if state is None else context(state) as diags:
            try:
                data=fn(*bound.args,**bound.kwargs)
            except Exception as e:
                receipt['error']=rejected(e)
                raise
            else:
                receipt["sha256"]=store(suffix,data)
                return data
            finally:
                receipt["diagnostics"]=[asdict(d) for d in diags[start:]]
                try:
                    if not isinstance(params.get('middle_json'),MiddleJson) or ('error' in receipt and receipt['error']['kind']=='TypeError'):
                        raise TypeError("typed")
                    inputs=json.dumps(dict(params=params,resolver=resolver is not None,calls=refs,suffix=suffix),default=encode_arg,ensure_ascii=False)
                    key=sha256((inputs+suite).encode()).hexdigest()
                except (TypeError,ValueError,UnicodeError) as exc:
                    typed.append(dict(suite=suite,error=str(exc),result=receipt))
                else:
                    cases[key]=dict(id=key,suite=suite,**json.loads(inputs),**receipt)
    for other in list(sys.modules.values()):
        if getattr(other,'__name__','').startswith('docvortex') and getattr(other,name,None) is fn:
            setattr(other,name,call)


def context(state):
    """嵌套在 SDK 调用中时复用当前诊断容器。"""
    from contextlib import nullcontext
    return nullcontext(state)


def main():
    """运行 v0.11.2 原写入器测试，按格式统计且不丢弃未知错误。"""
    os.chdir(root/'output/oracle/source')
    for folder in ("epub","docx","pdf","assets"):
        (dest/folder).mkdir(exist_ok=True,parents=True)
    for mod,name in [(epub,'epub'),(docx,'docx'),(pdf,'pdf')]:
        record(mod,name)
    suites=['epub_render','docx_render','pdf_render','pdf_original_layout','formula_exports','render_api','render_pdf_pagination','pdf_formula_layout','text_block_anchor','office_table_hyperlinks']
    result=pytest.main(['-q','-p','no:cacheprovider',*['tests/unittest/test_'+n+'.py' for n in suites]])
    rows=sorted(cases.values(),key=lambda r:(r['suffix'],r['suite'],r['id']))
    for name,items in [('cases',rows),('typed',typed)]:
        (dest/(name+'.json')).write_text(json.dumps(items,ensure_ascii=False))
    print(Counter((r['suffix'],r.get('error',{}).get('kind')) for r in rows),len(typed))
    sys.exit(result)


if __name__=='__main__':
    main()
