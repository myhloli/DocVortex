"""对已有真实 iWork 样本及机器内安装的模板进行摘要去重，采集原版自动检测和显式类型结果。"""
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
import os
import json
import sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
from native_reference import OUT, SOURCES, dv, api, digest, error, outcome, packed

DIR=OUT/'office-iwork'
ROOTS=Path(os.environ.get("DOCVORTEX_IWORK_ROOTS","/tmp/dv-iwork-latex.XEabpwdt/roots.tsv"))
ONLINE=Path(os.environ.get("DOCVORTEX_IWORK_ONLINE","/tmp/dv-online"))


def source_files():
    """枚举真实报告、工作簿、演示文稿、公开测试文件和安装资源，保持来源类别。"""
    for suffix in ('key','numbers','pages'):
        folder=ONLINE/suffix
        for file in sorted(folder.glob('*.'+suffix)):
            yield file,suffix,'online'
    for line in ROOTS.read_text().splitlines():
        path,kind,*_=line.split('\t')
        yield Path(path),dict(Keynote="key",Numbers="numbers",Pages="pages")[kind],('template' if path.startswith('/Applications/')else 'public')


def freeze():
    """留存独立的指纹、字节和来源索引，此后重跑无需原始目录可用。"""
    index={}
    aliases=[]
    for p,kind,origin in source_files():
        data=p.read_bytes()
        h=digest(data)
        row=dict(suffix=kind,family=origin,source=str(p),size=len(data),digest=h,id=kind+'-'+h[:20])
        if h in index:
            assert kind==index[h]['suffix']
            aliases.append(row)
            continue
        (SOURCES/h).write_bytes(data)
        index[h]=row
    assert len(index)>900 and sum(r['family']=='online'for r in index.values())>120
    (DIR/'sources.json').write_text(json.dumps(dict(documents=list(index.values()),aliases=aliases),ensure_ascii=False,indent=1))


def capture(task):
    """自动检测分析，显式读取元数据。旧容器及损坏文件保留原始错误用于回放。"""
    from loguru import logger
    logger.remove()
    directory,row=task
    src=row['digest']
    data=(SOURCES/src).read_bytes()
    assert digest(data)==src
    records=[]
    for op in ('analyze','extract_metadata'):
        params={} if op=='analyze'else dict(file_suffix=row['suffix'])
        request=dict(op=op,input=src,params=params,limits={})
        stamp=directory/'state'/(src+'-'+op)
        result=None
        if stamp.exists():
            key=stamp.read_text()
            snapshot=(directory/key).read_bytes()
            if digest(snapshot)==key and json.loads(snapshot)['request']==request:
                result=json.loads(snapshot)
        if result is None:
            result=dict(request=request)
            try:
                value=getattr(api,op)(data,**params)
            except Exception as exc:
                result['error']=error(exc)
            else:
                result['result']=outcome(op,value)
            snapshot=packed(result)
            key=digest(snapshot)
            (directory/key).write_bytes(snapshot)
            stamp.write_text(key)
        status='error' if 'error'in result else ('post_error' if 'post_error'in result['result'] else 'ok')
        records.append(dict(group=row['suffix'],key=key,tests=[row['id']+'/'+op],family=row['family'],status=status))
    return records


def main():
    """多进程隔离旧版解码器，按文档续跑，索引固定为输入枚举顺序。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    (DIR/'state').mkdir(parents=True,exist_ok=True)
    SOURCES.mkdir(parents=True,exist_ok=True)
    if not (DIR/'sources.json').exists():
        freeze()
    sources=json.loads((DIR/'sources.json').read_bytes())
    print(len(sources['aliases']),'aliases',len(sources['documents']),'distinct',Counter((r['family'],r['suffix']) for r in sources['documents']),flush=True)
    index=[]
    with ProcessPoolExecutor(max_workers=5) as pool:
        for i,result in enumerate(pool.map(capture,((DIR,row)for row in sources['documents'])),1):
            index.extend(result)
            if i%50==0:print(i,flush=True)
    (DIR/'index.json').write_text(json.dumps(index,ensure_ascii=False,indent=1))
    print(len(index),Counter((r['group'],r['status'])for r in index),flush=True)


if __name__=='__main__':
    main()
