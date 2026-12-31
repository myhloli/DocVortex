"""旁听冻结测试构造及读取的文档，保留无效入参和默认、完整、裁剪三种语义视图。"""
from pathlib import Path
from functools import wraps
from collections import Counter
import sys, os, json, tempfile
import pytest
from pydantic import BaseModel, ValidationError
import docvortex.schema as schema

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity

OUT=ROOT/'output/schema/observed'
CASES={}
NON_JSON=Counter()
SUITES=['test_document_envelope','test_public_pipeline','unittest/test_model_json',
        'unittest/test_middle_json_export','unittest/test_middle_json_block_models',
        'unittest/test_middle_json_validator']


def encode(item):
    """文档构造器允许传入已验证的嵌套对象，使用它们的完整协议表示。"""
    if isinstance(item,BaseModel):return item.model_dump(mode='json')
    raise TypeError(type(item))


def views(result):
    """对所有节点保留字段名与实际值，另检验空字段规则和递归投影。"""
    if isinstance(result,list):return [views(v) for v in result]
    return [result.to_dict(),result.to_dict(skip_defaults=False),
            result.to_dict(skip_defaults=False,exclude_none=True,exclude_block_fields={'index','bbox','image_base64'})]


def observe(op,value,call):
    """在被测逻辑修改参数前复制输入，不能用预期输出替换它。解释器专有值单列。"""
    node=os.environ.get('PYTEST_CURRENT_TEST','').rsplit(' (',1)[0]
    if not node:return call()
    try:
        raw=json.dumps(value,default=encode,ensure_ascii=False,allow_nan=False)
    except (TypeError,ValueError) as error:
        NON_JSON[node,str(error)]+=1
        return call()
    row=dict(op=op,input=json.loads(raw))
    try:
        result=call()
    except ValueError as e:
        row['error']=str(e)
        if isinstance(e,ValidationError):
            row['validation']=[dict(kind=item['type'],at=item['loc'],msg=item['msg']) for item in e.errors(include_url=False)]
        raise
    else:
        row['views']=views(result)
        if isinstance(result,schema.ModelJson):
            row['map']=result.resolved_page_indices
            row['full']=result.is_full_document
        return result
    finally:
        if 'views' in row or 'error' in row:
            key=json.dumps(row,ensure_ascii=False,allow_nan=False)
            entry=CASES.setdefault(key,dict(**row,tests=[]))
            if node not in entry['tests']:entry['tests'].append(node)


def instrument(cls,op):
    """记录直接构造和线上协议读取的差别，只有前者允许由模型补齐身份。"""
    init=cls.__init__

    @wraps(init)
    def start(self,**kwargs):
        """调用原构造器后读取同一个对象，不替代验证逻辑。"""
        def build():
            """返回完整初始化后的节点以便读取视图。"""
            init(self,**kwargs)
            return self
        values=kwargs.copy()
        if op!='page':
            for field in ('schema_id','schema_version'):
                spec=cls.model_fields[field]
                values.setdefault(spec.alias or field,spec.default)
        observe(op,values,build)

    cls.__init__=start
    if op=='page':return
    read=cls.from_dict.__func__

    @wraps(read)
    def from_dict(model,value):
        """来自外部的字典必须原样交给协议解析器。"""
        return observe(op,value,lambda:read(model,value))
    cls.from_dict=classmethod(from_dict)


def wrap(fn,op):
    """保持原来的单节点和行内解析入口、返回值与异常类型。"""
    @wraps(fn)
    def read(value):
        """只采集当前测试的直接调用。"""
        return observe(op,value,lambda:fn(value))
    return read


def main():
    """运行冻结测试，采集原版 API 的合法输入与原版明确拒绝的样本。"""
    identity()
    OUT.mkdir(exist_ok=True,parents=True)
    for op,cls in [('model',schema.ModelJson),('middle',schema.MiddleJson),('page',schema.PageInfo)]:
        instrument(cls,op)
    for op in ['block','inline_span','inline_spans']:
        name='parse_'+op
        setattr(schema,name,wrap(getattr(schema,name),op))
    os.chdir(BASE)
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                       *(f'tests/{s}.py'for s in SUITES)])
    if code:raise SystemExit(code)
    rows=list(CASES.values())
    (OUT/'index.json').write_text(json.dumps(rows,ensure_ascii=False,indent=1))
    (OUT/'non-json.json').write_text(json.dumps([[*k,n]for k,n in NON_JSON.items()],indent=1))
    print(len(rows),Counter((r['op'],'views' in r) for r in rows),len(NON_JSON),'non-JSON')
    identity()


if __name__=='__main__':
    main()
