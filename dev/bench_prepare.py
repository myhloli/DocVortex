"""登记性能样本并验证两端全部模型、素材和 Markdown 内容。全部操作发生在计时进程之外。"""
import json
import sys
import subprocess
from pathlib import Path
from hashlib import sha256

sys.path.insert(0, str(Path(__file__).resolve().parent))
from package import VERSION
import oracle
from oracle import ROOT, ORACLE, dv, read, dump
from check_chain import confirmation
from loguru import logger


def preparation(base):
    """只对确认需要 OCR 的原件另存显式文本模式参照，保留原始拒绝行为的对照。"""
    logger.remove()
    base.mkdir()
    docs = {k: v for k, v in read(ORACLE/'inputs.json').items() if v['group'] in ('pdf','nonpdf')}
    assert len(docs) == 53 and not any(t['named'] or t['options'] for t in docs.values())
    (base/'inputs').symlink_to(ORACLE/'inputs', target_is_directory=True)
    parent = base/'reference'
    parent.mkdir()
    for key, item in docs.items():
        frozen = ORACLE/'reference'/key
        if key == 'pdf-015':
            assert read(frozen/'record.json')['error']['code'] == 'pdf_ocr_unsupported'
            item['options'] = {'parse_mode': 'txt'}
            (parent/key).mkdir()
            assert oracle.capture(item, parent/key, False) == 'ok'
        else:
            (parent/key).symlink_to(frozen, target_is_directory=True)
    dump(base/'inputs.json', docs)
    subprocess.run(['target/release/examples/replay','--oracle',base,'--output',base/'parse'], check=True)
    return docs


def differential(base,docs):
    """引用原先每个固定记录的摘要，额外文本分析的独立摘要只在新目录登记。"""
    parent=base/'reference'
    original=read(ORACLE/'reference/summary.json')
    summary={k:original[k] for k in docs}
    summary['pdf-015']=dict(status='ok',sha256={str(f.relative_to(parent/'pdf-015')):sha256(f.read_bytes()).hexdigest()
                                                for f in (parent/'pdf-015').rglob('*') if f.is_file()})
    dump(parent/'summary.json',summary)
    pairs = [p for group in ['office-parts','ofd-real'] for p in read(ROOT/'output/native'/group/'media-equivalents.json')]
    dump(base/'pairs.json', pairs)
    subprocess.run(['target/release/xtask','compare',parent,base/'parse','--report',base/'compare.json',
                    '--rust-version',VERSION,'--media-pairs',base/'pairs.json',
                    *[v for k in docs for v in ('--case', k)]], check=True)
    subprocess.run(['target/release/examples/check_chain','--root',base,'--formats','markdown'], check=True)
    return docs


def inventory(base, docs):
    """分别冻结两组实测应写出的全套文件。路径随素材哈希变化时只采用已逐对核实的媒体映射。"""
    summary = {}
    for key, item in docs.items():
        records = {}
        unpacked = {}
        expected = None
        for side, folder in [('A', 'reference'), ('B', 'parse')]:
            doc = dv.load_bundle(base/folder/key/'bundle')
            if side == 'A':
                from dataclasses import asdict
                expected = dict(model=doc.model_json.to_dict(skip_defaults=False),
                                middle=doc.middle_json.to_dict(skip_defaults=False),
                                diagnostics=[asdict(v) for v in doc.diagnostics],
                                assets={k:sha256(v).hexdigest() for k,v in doc.assets.items()})
            else:
                confirmation(doc,base,key,expected,'ofd-real' if item['suffix']=='ofd' else 'office-parts')
            out = dv.render_artifact(doc.middle_json, 'markdown', assets=doc.assets)
            unpacked[side] = {'out.md':sha256(out.content).hexdigest(),
                             **{k:sha256(v).hexdigest() for k,v in out.assets.items()}}
            # 解析时的资源索引与打包后的完整索引分别核对，后者还包含原模型外置的数据 URI。
            direct = read(base/folder/key/'record.json')['assets']
            assert all(unpacked[side][path]==sha for path,sha in direct.items())
            artifact = dv.render_artifact(doc.middle_json,'markdown',assets={k:doc.assets[k] for k in direct})
            assert artifact.content==out.content
            records[side]={'out.md':sha256(artifact.content).hexdigest(),
                           **{k:sha256(v).hexdigest() for k,v in artifact.assets.items()}}
        actual = read(base/'products'/key/'renders.json')['markdown']
        assert {'out.md':actual['sha256'],**actual['assets']} == unpacked['B'],key
        assert records['A']['out.md'] == records['B']['out.md'],key
        summary[key] = records
    dump(base/'expectations.json',summary)
    print('verified',len(docs),'documents',sum(len(x['A']) for x in summary.values()),'files per run',flush=True)


if __name__ == '__main__':
    directory = Path(sys.argv[1]).resolve()
    assert directory.name.startswith('M8-')
    dataset = preparation(directory) if len(sys.argv)==2 else read(directory/'inputs.json')
    if not (directory/'products/index.json').exists():
        differential(directory,dataset)
    inventory(directory,dataset)
