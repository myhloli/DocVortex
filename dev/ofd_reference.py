"""保留 OFD 固定版测试、历史问题附件和原始输入的完整调用。"""
from collections import Counter
from pathlib import Path
import os
import sys
import json
import tempfile
import importlib
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref
import iwork_reference as corpus

SUITES = [
    *sorted((ref.ORIGINAL/'tests/unittest').glob('test_*ofd*.py')),
    *sorted((ref.ORIGINAL/'tests').glob('test_*ofd*.py')),
]


def freeze():
    """历史附件只读并按内容去重，所有后续读写都在验收目录内。"""
    base=ref.ROOT.parent/'docvortex'
    sources=[ref.ORIGINAL/'demo/ofd/ofd_01.ofd',*sorted((base/'tmp/ofd_samples').rglob('*.ofd')),
             *sorted((Path.home()/'Downloads').glob('repro[2-5].ofd')),Path.home()/'Downloads/repro.ofd']
    rows={}
    aliases=[]
    for file in sources:
        if not file.is_file():continue
        data=file.read_bytes()
        h=ref.digest(data)
        row=dict(family='issues' if 'tmp'in file.parts else 'reported' if 'Downloads' in file.parts else 'demo',
                 source=str(file),digest=h,size=len(data),id='ofd-'+h[:20],suffix='ofd')
        if h in rows:
            aliases.append(row)
        else:
            rows[h]=row
            (ref.SOURCES/h).write_bytes(data)
    assert len(rows)>=32
    (corpus.DIR/'sources.json').write_text(json.dumps(dict(documents=list(rows.values()),aliases=aliases),ensure_ascii=False,indent=1))


def suites():
    """在真实 API 和模型处采集，原测试用于对照的禁用排序分支单独归档。"""
    folder=ref.OUT/'ofd'
    folder.mkdir(exist_ok=True,parents=True)
    for name in 'converter package metadata scene table vector images text path resources assembly reading_order'.split():
        module=importlib.import_module('docvortex.analyzers.native.ofd.'+name)
        for k,v in vars(module).items():
            if k.lstrip('_').startswith('MAX_') and isinstance(v,int):
                ref.LIMITS['ofd.'+name+'.'+k]=(module,k,v)
    from docvortex.analyzers.native.ofd import reading_order as order
    original=ref.capture_options

    def options():
        """仅将明确关掉排序逻辑的旧实现对照调用另列。"""
        values=original()
        if order._restore_inline_order.__name__=='_keep_original_order' or order.source_parallel_row_groups.__name__=='_no_parallel_groups':
            values['prior_sort']=1
        return values

    ref.capture_options=options
    for op in ('extract_metadata','analyze'):
        ref.observe(ref.api,op)
    ref.observe(ref.models.OfdModel,'predict','ofd')
    os.chdir(ref.ORIGINAL)
    temp=tempfile.mkdtemp(prefix='pytest-',dir=folder)
    code=ref.pytest.main(['-q','-p','no:cacheprovider','--basetemp',temp,*[str(s)for s in SUITES]])
    active,prior={},{}
    for k,row in ref.CASES.items():
        (prior if 'prior_sort'in json.loads(row[0])['request']['limits']else active)[k]=row
    ref.CASES=prior
    (folder/'prior').mkdir(exist_ok=True)
    ref.save(folder/'prior')
    ref.CASES=active
    ref.save(folder)
    sys.exit(code)


def main():
    """复用真实文件的独立 SDK 捕获协议。隔离运行，避免测试替身干扰。"""
    assert ref.dv.__version__=='0.11.2' and Path(ref.dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    ref.SOURCES.mkdir(parents=True,exist_ok=True)
    if sys.argv[1:] == ['--corpus']:
        corpus.DIR=ref.OUT/'ofd-real'
        corpus.freeze=freeze
        corpus.main()
    else:
        suites()


if __name__=='__main__':
    main()
