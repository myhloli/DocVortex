"""验证 OOXML 分块读取，比较完整结构和独立进程峰值。压力包只保留清单和结果，不进入产品。"""
from dataclasses import asdict
from hashlib import sha256,file_digest
from pathlib import Path
import json,os,sys,subprocess,tempfile,zipfile
from time import perf_counter
from statistics import median
ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"dev"))
from package import VERSION
P=ROOT/'output/native/metadata'


def oracle(path):
    """在锁定解释器中独立打开同一文件，保留实际元数据、字段精度及所有诊断。"""
    import docvortex
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    result=docvortex.extract_metadata(path)
    print(json.dumps(dict(metadata=result.metadata.to_dict(skip_defaults=False),source_file_suffix=result.source_file_suffix,
                          diagnostics=[asdict(v) for v in result.diagnostics]),ensure_ascii=False))


def payload(path,large):
    """使用基线测试提供的声明和索引，插入合规媒体后验证整体大小不影响页数与作者。"""
    ix=json.loads((P/'index.json').read_bytes())
    row=next(v for v in ix if any('test_ooxml_path_metadata_reads_only_selected_parts' in t for t in v['tests']))
    case=json.loads((P/row['key']).read_bytes())
    with zipfile.ZipFile(P.parent/'inputs'/case['request']['input']) as source,zipfile.ZipFile(path,'w')as f:
        for name in source.namelist():
            f.writestr(name,source.read(name),compress_type=zipfile.ZIP_DEFLATED)
        if large:
            chunk=b'image---'*(1<<17)
            for i in range(3):
                with f.open(f'ppt/media/segment-{i}.bin','w')as entry:
                    for _ in range(176):entry.write(chunk)
            f.writestr('ppt/media/extra.bin',chunk*2,compress_type=zipfile.ZIP_DEFLATED)
    assert (path.stat().st_size>512<<20)==large
    with path.open('rb')as f:return file_digest(f,'sha256').hexdigest()


def run(path,rust):
    """用 wait4 单独收集本次子进程峰值，避免其他进程或更早任务抬高基准。"""
    cmd=[ROOT/'target/release/examples/metadata',path] if rust else [sys.executable,'-IB',__file__,'--oracle',path]
    env=dict(PATH='/nonexistent') if rust else dict(os.environ,ORT_DISABLE_TELEMETRY='1')
    with tempfile.TemporaryFile()as f:
        start=perf_counter()
        p=subprocess.Popen(cmd,stdout=f,env=env,cwd='/')
        _,status,stats=os.wait4(p.pid,0)
        elapsed=perf_counter()-start
        p.returncode=os.waitstatus_to_exitcode(status)
        assert p.returncode==0
        f.seek(0)
        result=json.load(f)
    size=stats.ru_maxrss if sys.platform=='darwin'else stats.ru_maxrss*1024
    return result,dict(peak_rss=size,wall=elapsed)


def main():
    """原版和 SDK 必须独立返回相同的完整属性，大文件读取的额外峰值不能随媒体量线性增长。"""
    target=P/'stream.json'
    report=[]
    reference=None
    with tempfile.TemporaryDirectory(dir=P)as tmp:
        for large in (False,True):
            path=Path(tmp)/'media.pptx'
            digest=payload(path,large)
            trials=[]
            for pair in range(5):
                for order in ['AB','BA']:
                    result={}
                    for name in order:
                        data,stats=run(path,name=='B')
                        version=data['metadata']['producer']['version']
                        assert version==(VERSIONif name=='B'else '0.11.2')
                        data['metadata']['producer']['version']='0.11.2'
                        assert reference is None or data==reference
                        assert data['metadata']['document']['page_count']==2
                        reference=data
                        result[name]=stats
                    trials.append(dict(pair=pair,order=order,oracle=result['A'],rust=result['B']))
            record=dict(length=path.stat().st_size,sha256=digest)
            for side in ('oracle','rust'):
                record[side]={k:median(t[side][k]for t in trials)for k in ('wall','peak_rss')}
            print(record,flush=True)
            report.append(dict(record,trials=trials))
    target.write_text(json.dumps(dict(inputs=report,metadata=reference),ensure_ascii=False,indent=2))
    assert report[1]['rust']['peak_rss']<report[0]['rust']['peak_rss']+(64<<20)


if __name__=='__main__':
    if len(sys.argv)>1 and sys.argv[1]=='--oracle':oracle(Path(sys.argv[2]))
    else:main()
