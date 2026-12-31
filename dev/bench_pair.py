"""单机 AB/BA 独立测量。每个配对单独落盘，遇到变化不混续样本，回退由另一个起始顺序独立复测。"""
from argparse import ArgumentParser
from collections import defaultdict
from hashlib import sha256
from pathlib import Path
from statistics import median
from time import perf_counter, sleep
import json
import os
import platform
import subprocess
import sys
import tempfile

import psutil

ROOT = Path(__file__).resolve().parents[1]
ORACLE = ROOT/'output/oracle'
PRE = ROOT/'output/M8-benchmark'
SDK = PRE/'program/benchmark'
RUNTIME = PRE/'program'
OLD = ROOT/'dev/bench_oracle.py'
THRESHOLD = 1.05


def digest(path):
    """以字节摘要固定运行程序、脚本、模型库和逐文件回读结果。"""
    return sha256(path.read_bytes()).hexdigest()


def read(path):
    """读取一次完整写入的 JSON 文档。"""
    return json.loads(path.read_bytes())


def save(path, value):
    """同卷原子提交，单个配对中断后重测该对。"""
    path.parent.mkdir(parents=True,exist_ok=True)
    tmp = path.with_suffix('.part')
    tmp.write_text(json.dumps(value, indent=1, ensure_ascii=False, allow_nan=False)+'\n')
    tmp.replace(path)


def identity():
    """防止基准执行中交替使用不同程序，保留原生库差异和平台信息。"""
    paths = [SDK,OLD,Path(__file__),ROOT/'Cargo.lock',PRE/'inputs.json',PRE/'expectations.json',
             ORACLE/'baseline.json',ORACLE/'inputs.json',RUNTIME/'bin/docvortex-pdf-worker',
             *sorted((RUNTIME/'lib').glob('*.dylib'))]
    paths.extend(p for p in sorted((RUNTIME/'resources').rglob('*'))if p.is_file())
    frozen = read(ORACLE/'baseline.json')
    assert sys.platform=='darwin' and platform.machine()=='arm64'
    assert frozen['commit']=='f92089f75d120f42763d81d5b61a071288025e72'
    assert frozen['inputs']==digest(ORACLE/'inputs.json')
    return dict(platform=platform.platform(),cpu=subprocess.check_output(['sysctl','-n','machdep.cpu.brand_string'],text=True).strip(),
                system=platform.mac_ver()[0],python=platform.python_version(),psutil=psutil.__version__,
                rust=subprocess.check_output(['rustc','-V'],text=True).strip(),base=frozen['commit'],
                files={str(p.relative_to(ROOT)):digest(p) for p in paths},reference=frozen['runtime'],
                interval_ms=5,threshold=THRESHOLD)


def cases():
    """从相同的 298 页、非 PDF 清单和七格式回读过的冻结输入构造实验。"""
    docs = read(PRE/'inputs.json')
    matrix = {k:v for k,v in read(ORACLE/'inputs.json').items() if v['group']=='matrix'}
    assert len(matrix)==21 and len(docs)==53
    selected = {}
    for key,item in (docs|matrix).items():
        assert digest(ORACLE/'inputs'/item['path'])==item['sha256'],key
        selected[key]=dict(key=key, path=str(ORACLE/'inputs'/item['path']), suffix=item['suffix'],
                           context=item['context'],parse_mode=item['options'].get('parse_mode','auto'),
                           bundle=str(ORACLE/'reference'/key/'bundle'))
    jobs = {}
    for mode in ('single','memory'):
        for key in docs:
            jobs[(mode,key)] = [selected[key]]
    for key in [*matrix,'real-docx','real-epub','pdf-002','pdf-027']:
        jobs[('render',key)] = [selected[key]]
    for group in ('nonpdf','pdf','all'):
        members = [selected[k] for k,v in docs.items() if group=='all' or v['group']==group]
        for mode in ('series','series-rss'):
            jobs[(mode,group)] = members
    return jobs


def sample(proc, result):
    """同时记录父进程、子进程各自高点和进程树瞬时 RSS 之和，进程退出后保留已观察证据。"""
    try:
        members = [proc, *proc.children(recursive=True)]
    except (psutil.NoSuchProcess, psutil.ZombieProcess):
        return
    rss = 0
    for member in members:
        try:
            size = member.memory_info().rss
        except (psutil.NoSuchProcess, psutil.ZombieProcess):
            continue
        key = str(member.pid)
        result['peaks'][key] = max(result['peaks'].get(key,0),size)
        rss += size
    result['tree'] = max(result['tree'],rss)
    result['samples'] += 1


def invoke(folder, side, mode, items):
    """子进程内计阶段，父进程用首行界定启动到首次解析缓存，内存单独进程用 wait4 收峰值。"""
    request = folder/'request.json'
    save(request, dict(mode=mode,items=items))
    env = dict(PATH='/nonexistent',HOME=str(folder),TMPDIR=str(folder),OPENBLAS_NUM_THREADS='1',OMP_NUM_THREADS='1')
    if side=='A':
        cmd=[sys.executable,'-IB',OLD,request]
        env.update(ORT_DISABLE_TELEMETRY='1')
    else:
        cmd=[SDK,request]
        env.update(DOCVORTEX_RUNTIME_DIR=str(RUNTIME))
    observe = mode in ('memory','series-rss')
    samples = dict(tree=0,peaks={},samples=0)
    with tempfile.TemporaryFile() as err:
        start=perf_counter()
        process=subprocess.Popen(cmd,env=env,cwd=folder,stdout=subprocess.PIPE,stderr=err)
        if observe:
            parent=psutil.Process(process.pid)
            while True:
                sample(parent,samples)
                pid,status,usage=os.wait4(process.pid,os.WNOHANG)
                if pid:
                    break
                sleep(0.005)
            first=process.stdout.readline()
        else:
            first=process.stdout.readline()
            cold=perf_counter()-start
            _,status,usage=os.wait4(process.pid,0)
        process.returncode=os.waitstatus_to_exitcode(status)
        output=process.stdout.read()
        process.stdout.close()
        if process.returncode or first.strip()!=b'ready':
            err.seek(0)
            raise RuntimeError((side,mode,items[0]['key'],process.returncode,first[:120],output[:250],err.read()[-1600:]))
        rows=json.loads(output)
    assert len(rows)==len(items)
    if observe:
        # macOS 的 ru_maxrss 单位是字节，短进程至少计父进程生命周期峰值。
        stats=dict(parent_rss=usage.ru_maxrss,tree_rss=max(usage.ru_maxrss,samples['tree']))
        samples['parent']=process.pid
    else:
        stats={k:sum(row[k] for row in rows) for k in rows[0]}
        if mode=='single':
            stats['cold_start_parse']=cold
    assert all(n>0 for n in stats.values()), (side,mode,stats)
    return dict(metrics=stats,rows=rows,sampling=samples)


def verify(side,mode,items,expected):
    """每一轮主文件和所有旁文件逐项核对，额外和缺少的文件同样失败。"""
    if mode=='render':
        return 0
    checked=0
    for item in items:
        for part in (['direct','staged'] if mode=='single' else ['direct']):
            path=Path(item['destination'])/part
            files={str(p.relative_to(path)):digest(p) for p in path.rglob('*') if p.is_file()}
            assert files==expected[item['key']][side],(side,mode,part,item['key'],list(files.items())[:3])
            checked+=len(files)
    return checked


def pair(base, mode, name, order, items, expected):
    """两端独占执行，互不复用输出目录或进程。保存每轮明细。"""
    record=dict(mode=mode,name=name,order=order,documents=[item['key'] for item in items])
    for side in order:
        with tempfile.TemporaryDirectory(dir=base) as tmp:
            folder=Path(tmp)
            params=[dict(v,destination=str(folder/v['key'])) for v in items]
            value=invoke(folder,side,mode,params)
            value['files']=verify(side,mode,params,expected)
            record[side]=value
    return record


def reduce_pairs(pairs):
    """用两端各自的样本中位数求比；小时间单位也按相同 5% 条件标记。"""
    keys=pairs[0]['A']['metrics'].keys()
    assert all(r[s]['metrics'].keys()==keys for r in pairs for s in ('A','B'))
    metrics={}
    for k in keys:
        a,b=(median(r[s]['metrics'][k] for r in pairs) for s in ('A','B'))
        metrics[k]=dict(oracle=a,rust=b,ratio=b/a)
    return dict(metrics=metrics,regressions=[k for k,v in metrics.items() if v['ratio']>THRESHOLD],
                orders=[pair['order'] for pair in pairs],
                checked_files=sum(p[s]['files'] for p in pairs for s in ('A','B')))


def rounds(out,mode,name,items,expected,reverse,count):
    """交替运行至少五对，复测固定反过来开始，已有完整样本只读恢复。"""
    series='reverse' if reverse else 'forward'
    pairs=[]
    for i in range(count):
        path=out/'raw'/mode/name/f'{series}-{i}.json'
        order='BA' if (i+reverse)%2 else 'AB'
        if not path.exists():
            save(path,pair(out,mode,name,order,items,expected))
        trial=read(path)
        assert trial['order']==order and trial['documents']==[x['key'] for x in items]
        pairs.append(trial)
    return reduce_pairs(pairs)


def main():
    """正式报告交替五轮后追加反序复测。试跑使用不同目录，不能充当最终结果。"""
    parser=ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    parser.add_argument('--mode',action='append')
    parser.add_argument('--name',action='append')
    parser.add_argument('--smoke',action='store_true')
    parser.add_argument('--order',choices=('forward','reverse','both'),default='both')
    args=parser.parse_args()
    out=args.output.resolve()
    jobs=cases()
    jobs={(m,n):v for (m,n),v in jobs.items() if (not args.mode or m in args.mode) and (not args.name or n in args.name)}
    assert jobs
    count=1 if args.smoke else 5
    meta=identity()|dict(count=count)
    expected=read(PRE/'expectations.json')
    if not out.exists():
        out.mkdir()
        save(out/'environment.json',meta)
    assert meta==read(out/'environment.json'),'版本或参数变化，请改用独立目录'
    for reverse in (False,True):
        if args.smoke and reverse or args.order==('forward' if reverse else 'reverse'):
            continue
        for i,((mode,name),items) in enumerate(jobs.items(),1):
            dest=out/'cases'/mode/f'{name}.json'
            if reverse:
                current=read(dest)
                if not current['forward']['regressions']:
                    continue
            else:
                current=dict(mode=mode,name=name,documents=[v['key'] for v in items])
                if dest.exists() and 'reverse' in read(dest):
                    current['reverse']=read(dest)['reverse']
            label='reverse' if reverse else 'forward'
            data=rounds(out,mode,name,items,expected,reverse,count)
            current[label]=data
            save(dest,current)
            ratios={k:round(v['ratio'],3) for k,v in data['metrics'].items()}
            print(label,i,len(jobs),mode,name,ratios,flush=True)
    assert meta==identity()|dict(count=count)
    print('complete',out,flush=True)


if __name__=='__main__':
    main()
