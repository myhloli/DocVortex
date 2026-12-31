"""从上游保存的整本文字、字框和图元开始回放分页组装，以原版手工断言独立检验 Rust 的最终块。"""
from functools import wraps
from hashlib import sha256
from pathlib import Path
import json, os, sys, tempfile
import pytest
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
import flash_calls as calls
from flash_scene import record
from verify_upstream import identity,BASE,results

SUITE='test_flash_review_20261011'
INDEX=calls.DEST/'frozen_pages.json'
OUT=calls.DEST/'frozen-layouts'
ROWS={}
CONFIG={'landslide':(13,True),'guide':(61,False)}


def capture():
    """读取原测试约定的页码和参考文献处理选项。两个文档都从页面源对象开始，禁止输入已判定的块。"""
    sys.path.insert(0,str(BASE/'tests/unittest'))
    import test_flash_review_20261011 as mod
    from unittest.mock import patch
    original=mod.pipeline._prepare_page_source
    for name,(n,mark) in CONFIG.items():
        assert len(mod._fixtures()[name]['pages'])==n
        layout=getattr(mod,'_'+name+'_layout')
        for control in (False,True) if name=='guide' else (False,):
            pages=[]
            @wraps(original)
            def take(source,**kw):
                """忠实记录可选字形侧表。对照组单独提交字形自带的字框与原点，检验保留表格字重的前提。"""
                assert kw==dict(page_index=len(pages))
                if control:
                    kw['tight_bboxes']={c['char_idx']:c['tight_bbox'] for c in source.chars if c.get('tight_bbox') is not None}
                    kw['origins']={c['char_idx']:c['origin'] for c in source.chars if c.get('origin') is not None}
                pages.append(dict(record(source),tight=record(kw.get('tight_bboxes',{})),origins=record(kw.get('origins',{}))))
                return original(source,**kw)
            layout.cache_clear()
            with patch.object(mod.pipeline,'_prepare_page_source',take):
                out=layout()
            assert len(pages)==len(out)==n and all(out)
            if control:
                changed=[i+1 for i,(p,q)in enumerate(zip(unmodified,out,strict=True))if p!=q]
                assert changed==[23,32,33,44,45],changed
                print('side table control',changed,flush=True)
            else:
                unmodified=out
            calls.save('fixture_pages',dict(pages=pages,references=mark),record(out))
            assert not calls.SKIPS
            entry=list(calls.INDEX.values())[-1]
            entry.update(name=name,tests=[],pages=n,blocks=sum(map(len,out)),control=control)
            print(name,n,entry['blocks'],entry['key'],flush=True)
    assert len(calls.INDEX)==len(CONFIG)+1
    INDEX.write_bytes(calls.encode(list(calls.INDEX.values())))


def cached(entry,fn):
    """重用通过逐字段比对的 Rust 产物，并记录真正读取该文档的测试编号。"""
    raw=(OUT/(entry['key']+'.json')).read_bytes()
    value=json.loads(raw)
    assert len(value)==entry['pages'] and sum(map(len,value))==entry['blocks']
    entry.update(sha256=sha256(raw).hexdigest(),tests=[])
    @wraps(fn)
    def layout():
        """仅替换原本有缓存的全文构造入口，保留正文查找、位置、类型与数量判断。"""
        node=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
        if node not in entry['tests']:entry['tests'].append(node)
        return value
    return layout


def pytest_collection_modifyitems(items):
    """校验实际导入的模块来自固定工作副本，原始测试断言保持原样。"""
    [mod]={item.module for item in items}
    assert Path(mod.__file__).resolve()==BASE/'tests/unittest'/(SUITE+'.py')
    for entry in json.loads(INDEX.read_bytes()):
        if entry['control']:continue
        key='_'+entry['name']+'_layout'
        setattr(mod,key,cached(entry,getattr(mod,key)))
        ROWS[entry['name']]=entry


def main():
    """分开记录整套原测试和实际访问 Rust 全文结果的子集。"""
    identity()
    logger.remove()
    os.chdir(BASE)
    OUT.mkdir(exist_ok=True)
    if sys.argv[1:]==['--capture']:
        capture()
        return
    folder=Path(tempfile.mkdtemp(dir=OUT))
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',str(folder/'tmp'),
                      '--junitxml',str(folder/'results.xml'),'tests/unittest/'+SUITE+'.py'],
                     plugins=[sys.modules[__name__]])
    report=results(folder/'results.xml')
    counts={k:len(v['tests'])for k,v in ROWS.items()}
    report.update(code=code,observed=counts)
    print(report['totals'],counts)
    if code:raise SystemExit(code)
    assert ROWS.keys()==CONFIG.keys() and all(counts.values())
    identity()
    (OUT/'index.json').write_bytes(calls.encode(list(ROWS.values())))
    (OUT/'report.json').write_bytes(calls.encode(report))


if __name__=='__main__':
    main()
