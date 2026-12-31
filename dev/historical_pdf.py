"""让上游人工标注断言直接消费 Rust 重算的页块。辅助读取和断言继续使用原测试代码。"""
from functools import wraps
from hashlib import sha256
from pathlib import Path
import json,sys,os,subprocess,tempfile
from unittest.mock import patch
import pytest
from docvortex.analyzers.native.models import PdfModel
from docvortex.analyzers.native.pdf import pipeline
sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE,ROOT,identity,results
OUT=ROOT/'output/native/pdf/annotations'
PROGRAM=ROOT/'target/release/examples/historical_pdf'
HELPERS={
    'test_flash_manual_annotations':'_model',
    'test_flash_round3_annotations':'_model',
    'test_flash_round2_annotations':'_model',
    'test_flash_review_20261003':'_pages',
    'test_flash_pdf_layout_repairs':'_pages',
    'test_pdf_form_containers':'_predict',
}
ROWS={}
CACHE={}
ASSOCIATIONS={}


def pages(mode,source,original):
    """子进程只接收原件字节；逐字段对照后使用子进程返回的完整结果执行原断言。"""
    key=sha256(source).hexdigest()
    name=mode+'-'+key
    if name not in ROWS:
        path=OUT/'inputs'/key
        if not path.exists():path.write_bytes(source)
        assert path.read_bytes()==source
        data=subprocess.check_output([PROGRAM,mode],input=source,cwd='/',env=dict(
            PATH='/nonexistent',DOCVORTEX_RUNTIME_DIR=str(ROOT/'output/runtime')))
        (OUT/'rust'/name).write_bytes(data)
        expected=json.dumps(original,ensure_ascii=False,allow_nan=False).encode()
        (OUT/'reference'/name).write_bytes(expected)
        ROWS[name]=dict(mode=mode,key=key,tests=[],expected=sha256(expected).hexdigest(),
                        actual=sha256(data).hexdigest(),pages=len(original),blocks=sum(map(len,original)))
    got=json.loads((OUT/'rust'/name).read_bytes())
    assert got==json.loads(json.dumps(original,ensure_ascii=False,allow_nan=False)),name
    CACHE[id(got)]=(got,name)
    return got


def instrument(helper,key):
    """保留原件指纹核实、真实上下文和 LRU 命中，限制在原来直接返回整份页块的测试辅助函数。"""
    raw=key=='_pages'
    module,attr=(pipeline,'_analyze_native_document') if raw else (PdfModel,'predict')
    original=getattr(module,attr)
    @wraps(original)
    def compare(*args,**kwargs):
        """限制为没有附加参数的标准入口，任何额外调用约定都会中止检查。"""
        assert len(args)==(1 if raw else 2) and not kwargs
        source=args[-1].bytes
        baseline=original(*args,**kwargs)
        return pages('native'if raw else 'model',source,baseline)
    @wraps(helper)
    def check(*args,**kwargs):
        """按结果身份关联每次使用缓存的真实测试，不用文件名推断覆盖。"""
        with patch.object(module,attr,compare):
            value=helper(*args,**kwargs)
        result,name=CACHE[id(value)]
        assert result is value
        test=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
        if test not in ROWS[name]['tests']:ROWS[name]['tests'].append(test)
        ASSOCIATIONS.setdefault(test,set()).add(name)
        return result
    return check


def pytest_collection_modifyitems(items):
    """仅在当前隔离验收进程内注入对照，不改动上游文件。"""
    for mod in {item.module for item in items}:
        label=mod.__name__.split('.')[-1]
        if label in HELPERS:
            key=HELPERS[label]
            setattr(mod,key,instrument(getattr(mod,key),key))


def main():
    """使用原题注、阅读顺序、表格、标题、公式和成员断言检验 Rust 直接输出。"""
    identity()
    for name in ['rust','reference','inputs']:(OUT/name).mkdir(parents=True,exist_ok=True)
    temp=Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    tests=['tests/unittest/'+name+'.py'for name in HELPERS]
    code=pytest.main(['-q','-p','no:cacheprovider','--junitxml',str(temp/'results.xml'),'--basetemp',str(temp/'tmp'),
        *tests,*sys.argv[1:]],plugins=[sys.modules[__name__]])
    report=results(temp/'results.xml')
    report.update(program=sha256(PROGRAM.read_bytes()).hexdigest(),associations=len(ASSOCIATIONS),documents=len(ROWS),
                  pages=sum(v['pages'] for v in ROWS.values()),blocks=sum(v['blocks'] for v in ROWS.values()),code=code)
    (temp/'report.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    (temp/'index.json').write_text(json.dumps(list(ROWS.values()),ensure_ascii=False,indent=1))
    print(temp,report['totals'],len(ROWS),len(ASSOCIATIONS),report['pages'],report['blocks'],flush=True)
    identity()
    if code:raise SystemExit(code)
    if not sys.argv[1:]:
        assert ASSOCIATIONS and all(v['tests']for v in ROWS.values())
        for name in ('index.json','report.json'):(OUT/name).write_bytes((temp/name).read_bytes())


if __name__=='__main__':
    main()
