"""验证 ZIP 尾包判型。稀疏前缀不影响身份，不应令内存随物理文件等量增长。"""
from pathlib import Path
from statistics import median
from time import perf_counter_ns
from hashlib import file_digest
import sys,os,subprocess,tempfile,json

ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'output/detection'
SDK=ROOT/'target/release/examples/check_detection'


def run(label,source):
    """通过独立进程核对最终格式和 macOS 字节峰值，冷态时间包含启动。"""
    cmd=[sys.executable,'-IB',__file__,'--oracle',source] if label=='oracle' else [SDK,source]
    env=os.environ.copy() if label=='oracle' else dict(PATH='/nonexistent')
    with tempfile.TemporaryFile() as f:
        start=perf_counter_ns()
        p=subprocess.Popen(cmd,stdout=f,cwd='/',env=env)
        _,status,stats=os.wait4(p.pid,0)
        elapsed=perf_counter_ns()-start
        p.returncode=os.waitstatus_to_exitcode(status)
        f.seek(0)
        result=f.read().strip()
        assert p.returncode==0 and result==b'docx',(label,result)
        return dict(label=label,wall_ns=elapsed,peak_rss=stats.ru_maxrss)


def measure(source):
    """两种相反的交替顺序各五对，保留所有结果以检查 5% 线和机器波动。"""
    with source.open('rb') as file:
        digest=file_digest(file,'sha256').hexdigest()
    rows=[]
    for reverse in (0,1):
        pairs=[]
        for i in range(5):
            order=('oracle','rust') if (i+reverse)%2==0 else ('rust','oracle')
            pairs.append([run(k,source)for k in order])
        summary={k:{m:median(v[m]for pair in pairs for v in pair if v['label']==k)
                    for m in ('peak_rss','wall_ns')} for k in order}
        print(source.stat().st_size,reverse,summary,flush=True)
        rows.append(dict(reverse=bool(reverse),pairs=pairs,summary=summary))
    return dict(size=source.stat().st_size,sha256=digest,measurements=rows)


def main():
    """小包和带 528 MiB 前缀的大包只在输入大小上有别，必须返回文件尾部的实际容器身份。"""
    assert sys.platform=='darwin'
    data=(ROOT/'output/oracle/inputs/matrix-docx.docx').read_bytes()
    entries=[]
    with tempfile.TemporaryDirectory(dir=OUT) as folder:
        source=Path(folder)/'mixed.csv'
        for n in (0,528):
            with source.open('wb')as f:
                f.write(b'%PDF-1.7\n%%EOF\n')
                if n:f.seek(n<<20)
                f.write(data)
            entries.append(measure(source))
    (OUT/'bounded.json').write_text(json.dumps(entries,indent=1))
    for small,big in zip(*[v['measurements']for v in entries],strict=True):
        assert big['summary']['rust']['peak_rss']<small['summary']['rust']['peak_rss']+(8<<20)


if __name__=='__main__':
    if sys.argv[1:2]==['--oracle']:
        from docvortex.document.detection import guess_suffix_by_path
        import docvortex
        assert docvortex.__version__=='0.11.2'
        print(guess_suffix_by_path(sys.argv[2]))
    else:main()
