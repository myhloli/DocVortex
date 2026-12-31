"""在原版读取独立 Rust Bundle，核对旧版自行保存的 Bundle、七种导出及 PDF 双读端结果。"""
from concurrent.futures import ProcessPoolExecutor,as_completed
from collections import Counter
from pathlib import Path
from dataclasses import asdict
import fcntl
import json
import sys
import traceback
from loguru import logger
import docvortex as dv

sys.path.insert(0,str(Path(__file__).resolve().parent))
import check_chain as chain
from binary_checks import ROOT,digest
import pdf_readback as pdf


def pdf_pair(folder,a,b):
    """压缩内容相同的成品共享回读结果，文件锁避免同一报告并发写入。"""
    left=folder/'reference.pdf'
    left.write_bytes(a)
    ids=[]
    for path,raw in ((left,a),(folder/'pdf/out.pdf',b)):
        key=digest(raw)
        with (pdf.CACHE/(key+'.lock')).open('a')as f:
            fcntl.flock(f,fcntl.LOCK_EX)
            ids.append(pdf.capture((path,key)))
    return pdf.compare(ids)


def identity(base,key,row):
    """恢复之前逐文件重算内容摘要，保证输入或成品变动会重新触发验收。"""
    result=[row['key'],row['group'],dv.__version__]
    for path in (base/'parse'/key/'bundle',base/'products'/key):
        for item in sorted(path.rglob('*')):
            if item.is_file() and not item.name.startswith('reference.')and item.name!='formulas.json':
                result.append([str(item.relative_to(base)),digest(item.read_bytes())])
    return digest(json.dumps(result).encode())


def one(base,group,row):
    """先重放旧 SDK 的原始文档调用，再对真正落盘并重新读出的原版与新版协议做逐项校验。"""
    logger.remove()
    key=row['tests'][0].split('/')[0]
    result=base/'verified'/(key+'.json')
    try:
        stamp=identity(base,key,row)
        if result.exists() and chain.load(result)['stamp']==stamp:
            return key,'cached'
        sample=ROOT/'output/native'/group/row['key']
        assert digest(sample.read_bytes())==row['key']
        request=chain.load(sample)['request']
        raw=(ROOT/'output/native/inputs'/request['input']).read_bytes()
        assert digest(raw)==request['input']
        document=dv.parse(raw,keep_model_json=True,**request['params'])
        ref=base/'reference'/key
        ref.mkdir(exist_ok=True,parents=True)
        document.save_bundle(ref/'bundle',overwrite=True)
        report=chain.check((base,key,ref/'bundle',False,group))
        report.update(stamp=stamp)
        result.write_text(json.dumps(report,ensure_ascii=False,indent=1))
        return key,'checked'
    except Exception:
        (base/'failures'/(key+'.txt')).write_text(traceback.format_exc())
        return key,'failed'


def main():
    """仅允许通过直接差分的文档进入实际输出回读，所有不一致项须独立处理。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    base=Path(sys.argv[1]).resolve()
    group=sys.argv[2]
    folder=ROOT/'output/native'/group
    files={r['tests'][0].split('/')[0]:r for r in chain.load(folder/'index.json') if r['tests'][0].endswith('/analyze') and r['status']=='ok'}
    keys=chain.load(base/'products/index.json')
    assert len(files)==len(keys) and set(files)==set(keys) and not chain.load(folder/'report-all.json')['failures']
    (base/'verified').mkdir(exist_ok=True)
    (base/'failures').mkdir(exist_ok=True)
    status=Counter()
    failures=[]
    with ProcessPoolExecutor(max_workers=5)as pool:
        jobs=[pool.submit(one,base,group,files[k])for k in keys]
        for i,job in enumerate(as_completed(jobs),1):
            key,outcome=job.result()
            status[outcome]+=1
            if outcome=='failed':
                failures.append(key)
                if len(failures)<=6:print(key,(base/'failures'/(key+'.txt')).read_text().splitlines()[-1][:180],flush=True)
            if i%40==0:print(i,status,flush=True)
    results=[chain.load(base/'verified'/(k+'.json'))for k in keys if k not in failures]
    issues=[(r['key'],k,row['diff'])for r in results for k,row in r['formats'].items()if 'diff' in row]
    totals=Counter(k for r in results for k in r['formats'])
    errors=Counter(k for r in results for k,v in r['formats'].items()if 'error'in v)
    report=dict(group=group,count=len(results),totals=totals,errors=errors,failures=failures,differences=issues,records=results)
    (base/'chain.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    print(status,totals,errors,'differences',len(issues),str(issues[:1])[:280],flush=True)
    assert not failures and not issues


if __name__=='__main__':
    main()
