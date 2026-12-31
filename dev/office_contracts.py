"""固定版本直接调用的 OfficeArt、BIFF、链接和工作簿预算用例。只观察原单测的实际入参和结果。"""
from collections import Counter
from functools import wraps
from hashlib import sha256
from pathlib import Path
from unittest.mock import Mock
import json,os,sys,tempfile

from loguru import logger
import pytest

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE,ROOT,identity,results
OUT=ROOT/'output/native/office-contracts'
ROWS=[]
SUITES=['legacy_picture_limits','xls_record_views','flash_legacy_xls','flash_legacy_doc','xlsx_resource_budget']


def save(op,q,result):
    """按完整测试编号记录边界。二进制负载按摘要留存，不把测试名称作为选择实现的依据。"""
    node=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
    if 'data' in q:
        data=q.pop('data')
        name=sha256(data).hexdigest()
        file=OUT/name
        if not file.exists():file.write_bytes(data)
        assert file.read_bytes()==data
        q.update(file=name)
    ROWS.append(dict(op=op,request=q,result=result,tests=[node]))


def pictures(m):
    """恢复原测试对每张图片、累积容量和文档记录计数的独立限制。"""
    original=m.officeart.decode_blip
    gather=m._collect
    read=m.inline_picture
    def value(image):
        """被限额拒绝和无法识别分别为带原因的空图和无图。"""
        if image is None:return None
        return dict(bytes=list(image.data),reason=image.limit_reason)
    @wraps(original)
    def blip(record):
        """仅为直接调用登记异常，容器捕获的异常在图片存储级别记录。"""
        if sys._getframe(1).f_globals is not vars(m):return original(record)
        q=dict(data=record.payload,kind=record.record_type,instance=record.instance,max=m.officeart.MAX_ENTRY_BYTES)
        try:item=original(record)
        except m.LegacyOfficeImageLimitError as exc:
            save('blip',q,dict(bytes=[],reason=str(exc)))
            raise
        save('blip',q,value(item))
        return item
    @wraps(gather)
    def collect(data,kind):
        """Mock 注入的内存和文档异常保持原测试的传播路径，不记作可独立重放的真实字节。"""
        mod=m.officeart if kind=='shared' else m.ppt_parser
        warnings=[]
        sink=logger.add(lambda msg:warnings.append(msg.record['message']),level='WARNING')
        try:result=gather(data,kind)
        finally:logger.remove(sink)
        save(kind,dict(data=data,max=mod.MAX_ASSET_TOTAL_BYTES),
             dict(items=[[k,value(p)]for k,p in result.items()],warnings=warnings))
        return result
    @wraps(read)
    def pic(data,**kwargs):
        """保留含 PNG 签名的超限图元和 PICF 头，检查拒绝后预算不变。"""
        item=read(data,**kwargs)
        save('doc',dict(data=data,offset=kwargs['offset']),dict(item=value(item),total=kwargs['store'].total))
        return item
    m.officeart.decode_blip=blip
    m._collect=collect
    m.inline_picture=pic


def records(m):
    """原程序以流式读取，捕获 EOF、截断、零尾和限额后的真实计费，不复制每一步剩余字节。"""
    read=m.iter_records
    @wraps(read)
    def observe(data,*,start=0,stop_at_eof=False,budget):
        """保持惰性迭代并且记录抛出预算错之前所有成功项。"""
        mod=m.records_module
        actual=[]
        message=None
        try:
            for rec in read(data,start=start,stop_at_eof=stop_at_eof,budget=budget):
                actual.append([rec.offset,rec.record_type,list(rec.payload)])
                yield rec
        except m.LegacyOfficeResourceLimitError as error:
            message=str(error)
            raise
        finally:
            warning=mod.logger.warning
            offset=warning.call_args.args[1] if isinstance(warning,Mock) and warning.called else None
            if start>=0:
                save('records',dict(data=bytes(data),start=start,stop=stop_at_eof,max=mod.MAX_RECORDS),
                     dict(items=actual,count=budget.count,error=message,warning=offset))
    m.iter_records=observe


def budget(m):
    """逐份记录真实 ZIP 中的合并区域预检，覆盖隐表、重复区和替代关系路径。"""
    validate=m._validate
    @wraps(validate)
    def check(package):
        """提取传入的三组限额和原始资源错误，不将图表读取合并到合并单元格计费。"""
        q=dict(data=package,limits={'xlsx.resource_budget.'+k:getattr(m.budget,k)
               for k in ('MAX_MERGE_RANGES','MAX_MERGED_CELLS','MAX_MERGE_RANGE_CELLS')})
        try:validate(package)
        except m.DocumentError as e:
            save('merges',q,[e.code,str(e)])
            raise
        save('merges',q,None)
    m._validate=check


def fields(doc,xls):
    """采集公开路径依赖的链接策略、日期纪元和原始显示格式。"""
    link=doc.sanitize_hyperlink_target
    number=xls.format_number
    @wraps(link)
    def target(text,**kw):
        """保留链接原文以及拒绝结果。"""
        value=link(text,**kw)
        save('target',dict(text=text),value)
        return value
    @wraps(number)
    def display(value,code,*,date1904):
        """保持数值为浮点输入，日期使用原工作簿纪元。"""
        text=number(value,code,date1904=date1904)
        save('number',dict(value=float(value),code=code,mac=date1904),text)
        return text
    doc.sanitize_hyperlink_target=target
    xls.format_number=display


def pytest_collection_modifyitems(items):
    """隔离进程只包装测试模块引用的入口，原断言和代码路径全部保留。"""
    modules={i.module.__name__.split('.')[-1].removeprefix('test_'):i.module for i in items}
    pictures(modules['legacy_picture_limits'])
    records(modules['xls_record_views'])
    budget(modules['xlsx_resource_budget'])
    fields(modules['flash_legacy_doc'],modules['flash_legacy_xls'])


def main():
    """先检查原版所有断言，避免采集不完整的参考。"""
    identity()
    logger.remove()
    OUT.mkdir(exist_ok=True,parents=True)
    temp=Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    code=pytest.main(['-p','no:cacheprovider','-q','--tb=short','--junitxml',str(temp/'tests.xml'),
        '--basetemp',str(temp/'tmp'),*['tests/unittest/test_'+s+'.py'for s in SUITES]],plugins=[sys.modules[__name__]])
    report=results(temp/'tests.xml')
    print(report['totals'],Counter(row['op']for row in ROWS))
    assert code==0 and set(report['totals'])=={'passed'}
    (OUT/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False))
    (OUT/'reference.json').write_text(json.dumps(report,ensure_ascii=False))
    identity()


if __name__=='__main__':
    main()
