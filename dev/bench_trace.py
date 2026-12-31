"""独立诊断连续转换的进程内存，按实际写出时间分段。采样与下游校验不计入正式性能数据。"""
from argparse import ArgumentParser
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import time

import psutil
sys.path.insert(0,str(Path(__file__).resolve().parent))
import bench_pair as bench


def trace(side, program, items):
    """用每次实际写入的主文件时间标记当前文档，保留父进程与每个子进程的实时驻留值。"""
    with tempfile.TemporaryDirectory(dir=bench.ROOT/'output') as tmp:
        folder=Path(tmp)
        request=folder/'request.json'
        items=[dict(item,destination=str(folder/str(i))) for i,item in enumerate(items)]
        bench.save(request,dict(mode='series-rss',items=items))
        env=dict(PATH='/nonexistent',HOME=tmp,TMPDIR=tmp,OPENBLAS_NUM_THREADS='1',OMP_NUM_THREADS='1')
        if side=='A':
            cmd=[sys.executable,'-IB',bench.OLD,request]
            env['ORT_DISABLE_TELEMETRY']='1'
        else:
            cmd=[program/'benchmark',request]
            env['DOCVORTEX_RUNTIME_DIR']=str(program.resolve())
        snapshots=[]
        with tempfile.TemporaryFile() as stream:
            with subprocess.Popen(cmd,env=env,cwd=tmp,stdout=stream) as proc:
                parent=psutil.Process(proc.pid)
                while proc.poll() is None:
                    observation=dict(tree=0,peaks={},samples=0)
                    stamp=time.time_ns()
                    bench.sample(parent,observation)
                    snapshots.append([stamp,observation['peaks']])
                    time.sleep(0.005)
                assert proc.returncode==0
            stream.seek(0)
            assert stream.readline().strip()==b'ready'
            times=json.load(stream)
        verified=bench.verify(side,'series-rss',items,bench.read(bench.PRE/'expectations.json'))
        boundary=0
        rows=[]
        for item,timer in zip(items,times,strict=True):
            end=(Path(item['destination'])/'direct/out.md').stat().st_mtime_ns
            observations=[v for ts,v in snapshots if boundary<ts<=end and v]
            boundary=end
            peak=max(observations,key=lambda m:sum(m.values()),default={})
            parent_bytes=peak.get(str(proc.pid),0)
            rows.append(dict(key=item['key'],seconds=timer['convert'],end=end,samples=len(observations),
                             tree=sum(peak.values()),parent=parent_bytes,children=sum(peak.values())-parent_bytes,
                             last=sum(observations[-1].values()) if observations else None))
        return dict(side=side,parent=proc.pid,verified=verified,documents=rows,samples=snapshots)


def main():
    """跟踪整个 PDF 队列或重复处理单份输入，借此区分内存增长与一次性分配。"""
    parser=ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    parser.add_argument('--side',choices=['A','B'],default='B')
    parser.add_argument('--program',type=Path,default=bench.RUNTIME)
    parser.add_argument('--name',default='pdf')
    parser.add_argument('--cycles',type=int,default=1)
    args=parser.parse_args()
    selected=bench.cases()
    key=('series-rss',args.name)
    items=selected[key] if key in selected else selected['memory',args.name]
    assert 1<=args.cycles<=10
    report=trace(args.side,args.program.resolve(),items*args.cycles)
    if args.side=='B':
        report.update(program=bench.digest(args.program/'benchmark'),worker=bench.digest(args.program/'bin/docvortex-pdf-worker'))
    bench.save(args.output,report)
    for row in report['documents']:
        print(row['key'],row['samples'],*[round(row[k]/1048576,1) if row[k] else None for k in ('parent','children','tree','last')])
    print('verified',report['verified'],'files')


if __name__=='__main__':
    main()
