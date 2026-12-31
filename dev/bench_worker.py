"""保持同一版 Rust 主进程和所有资源，独立检查切换 PDF 工作进程后的进程树峰值。"""
from argparse import ArgumentParser
from pathlib import Path
from statistics import median
import sys,tempfile

sys.path.insert(0,str(Path(__file__).resolve().parent))
import bench_pair as bench


def signature(root):
    """确保仅工作进程字节不同，包含主程序及运行库和所有字体资源。"""
    return {f.relative_to(root).as_posix():bench.digest(f) for f in sorted(root.rglob('*')) if f.is_file()}


def observe(program,items,expected):
    """在隔离目录中复用正式进程树采样和产物校验，不计为相对原版的正式时间。"""
    bench.RUNTIME=program
    bench.SDK=program/'benchmark'
    with tempfile.TemporaryDirectory(dir=bench.ROOT/'output') as folder:
        base=Path(folder)
        q=[dict(row,destination=str(base/row['key']))for row in items]
        data=bench.invoke(base,'B','series-rss',q)
        checked=bench.verify('B','series-rss',q,expected)
        samples=data['sampling']
        workers=[m for k,m in samples['peaks'].items()if k!=str(samples['parent'])]
        assert len(workers)==1
        return dict(**data['metrics'],worker_rss=workers[0],files=checked,details=data)


def main():
    """交替五对，两套工作进程都必须给出逐字节相同的全部主文件和图片。"""
    parser=ArgumentParser(description=__doc__)
    parser.add_argument('before',type=Path)
    parser.add_argument('after',type=Path)
    parser.add_argument('output',type=Path)
    args=parser.parse_args()
    dirs={'A':args.before.resolve(),'B':args.after.resolve()}
    files={s:signature(root)for s,root in dirs.items()}
    worker='bin/docvortex-pdf-worker'
    assert set(files['A'])==set(files['B'])
    assert {k for k,v in files['A'].items()if files['B'][k]!=v}=={worker}
    assert not args.output.exists()
    cases=bench.cases()['series-rss','pdf']
    expected=bench.read(bench.PRE/'expectations.json')
    pairs=[]
    report=dict(files=files,documents=[v['key'] for v in cases],pairs=pairs)
    for n in range(5):
        order='BA' if n%2 else 'AB'
        pair=dict(order=order)
        for s in order:
            pair[s]=observe(dirs[s],cases,expected)
            assert pair[s]['files']==826
        pairs.append(pair)
        bench.save(args.output,report)
        print(n,order,[(s,pair[s]['worker_rss']//1048576,pair[s]['tree_rss']//1048576) for s in order],flush=True)
    assert files=={s:signature(root)for s,root in dirs.items()}
    report['median']={k:{s:median(pair[s][k]for pair in pairs) for s in dirs}
                      for k in ['tree_rss','parent_rss','worker_rss']}
    bench.save(args.output,report)
    print(report['median'])


if __name__=='__main__':
    main()
