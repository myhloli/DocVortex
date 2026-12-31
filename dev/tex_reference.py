"""在冻结旧版环境中按来源族重新捕获 TeX 正文、元数据、诊断和失败路径，保留独立盲测。"""
from concurrent.futures import ProcessPoolExecutor
from collections import Counter
from pathlib import Path
import json
import os
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_reference import ROOT, OUT, SOURCES, dv, api, digest, error, outcome, packed

CORPUS=Path(os.environ.get('DOCVORTEX_TEX_CORPUS',ROOT.parent/'docvortex/output/latex-portability/runs/20261228-0210/corpus'))


def collect(job):
    """采集单篇论文，缓存按源码和调用参数校验，崩溃后从本篇续跑。"""
    from loguru import logger
    logger.remove()
    group,row=job
    dest=OUT/('tex-'+group)
    name=row['id']
    data=(CORPUS/group/(name+'.tex')).read_bytes()
    assert digest(data)==row['digest']
    if not (SOURCES/row['digest']).exists():
        (SOURCES/row['digest']).write_bytes(data)
    assert digest((SOURCES/row['digest']).read_bytes())==row['digest']
    records=[]
    for op in ('analyze','extract_metadata'):
        stamp=dest/'state'/(name+'.'+op)
        request=dict(input=row['digest'],op=op,params={'file_suffix':'tex'},limits={})
        result=None
        if stamp.exists():
            key=stamp.read_text()
            snapshot=(dest/key).read_bytes()
            if digest(snapshot)==key and json.loads(snapshot)['request']==request:
                result=json.loads(snapshot)
        if result is None:
            result=dict(request=request)
            try:
                value=getattr(api,op)(data,file_suffix='tex')
            except Exception as exc:
                result['error']=error(exc)
            else:
                result['result']=outcome(op,value)
            snapshot=packed(result)
            key=digest(snapshot)
            (dest/key).write_bytes(snapshot)
            stamp.write_text(key)
        records.append(dict(group="tex",key=key,tests=[name+'/'+op],family=row['family'],status='error' if 'error' in result else 'ok'))
    return records


def main():
    """先做来源隔离校验，再按照既定分区顺序产生供通用重放器使用的索引。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    print(dv.__version__,dv.__file__,flush=True)
    groups={}
    SOURCES.mkdir(exist_ok=True,parents=True)
    for group in ('dev','hard','blind'):
        path=CORPUS/group/'manifest.json'
        manifest=json.loads(path.read_bytes())
        dest=OUT/('tex-'+group)
        (dest/'state').mkdir(exist_ok=True,parents=True)
        (dest/'manifest.json').write_bytes(path.read_bytes())
        print(group,len(manifest),digest(path.read_bytes()),flush=True)
        groups[group]=manifest
    assert not {x['family'] for x in groups['blind']}&{x['family'] for x in groups['dev']+groups['hard']}
    with ProcessPoolExecutor(max_workers=6) as pool:
        for group in sys.argv[1:] or groups:
            index=[]
            dest=OUT/('tex-'+group)
            for i,rows in enumerate(pool.map(collect,[(group,x)for x in groups[group]]),1):
                index.extend(rows)
                if i%25==0:print(group,i,flush=True)
            (dest/'index.json').write_text(json.dumps(index,ensure_ascii=False,indent=1))
            print(group,'recorded',len(index),Counter(x['status'] for x in index),flush=True)


if __name__=='__main__':
    main()
