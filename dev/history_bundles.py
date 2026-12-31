"""在原上游测试中回读发行 CLI 的真实结果包，为复用同一文件的人工断言逐条记录来源。"""
from dataclasses import asdict,replace
from functools import wraps
from hashlib import sha256
from pathlib import Path
import json, os, shutil, sys, tempfile
import pytest
from loguru import logger
import docvortex as dv

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE,ROOT,identity,results
from offline import unpack,run,validate_guards,NAME,DIST,digest
from check_chain import confirmation
from package import VERSION
from flash_public import configured

OUT=ROOT/'output/historical-bundles'
SUITES={
    'test_format_matrix':None,
    'test_flash_review_20261003':None,
    'test_flash_review_20261004':'_blocks',
    'test_flash_review_20261008':'_result',
}
ROWS={}
CURRENT=[]
PARSE=dv.parse


def link(key):
    """记录实际进入测试的结果及其使用者，缓存命中必须对应此前同一调用。"""
    node=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
    tests=ROWS[key]['tests']
    if node not in tests:tests.append(node)


def cached(fn):
    """通过同一个缓存结果对象将后续命中关联到已验证的 CLI 调用。"""
    refs={}
    @wraps(fn)
    def call(*args,**kwargs):
        """缓存未命中时必须产生一次解析，命中时复用原返回对象。"""
        begin=len(CURRENT)
        result=fn(*args,**kwargs)
        if len(CURRENT)!=begin:
            assert len(CURRENT)==begin+1
            refs[id(result)]=(result,CURRENT[-1])
        previous,key=refs[id(result)]
        assert previous is result
        link(key)
        return result
    return call


@wraps(PARSE)
def actual(source,**options):
    """命名文件经离线包解析并用原版读取，测试随后直接操作该对象。裸字节另由 SDK 矩阵验收。"""
    if isinstance(source,bytes):return PARSE(source,**options)
    assert isinstance(source,Path) and options.keys() <= {'keep_model_json','parse_mode','pdf_structure'}
    assert options.get('pdf_structure','auto')=='auto'
    key=str(len(ROWS))
    sha=digest(source)
    folder=WORK/'parse'/key
    folder.mkdir(parents=True)
    target=folder/source.name
    if source.is_relative_to(WORK):
        target=source
    else:
        assert source.suffix.lower()=='.pdf'
        shutil.copyfile(source,target)
    assert digest(target)==sha
    keep=options.get('keep_model_json',False)
    mode=options.get('parse_mode','auto')
    path=folder/'bundle'
    run(WORK,CLI,WORKER,'bundle','--legacy-bundle',target,'-o',path,'--parse-mode',mode,*([]if keep else ['--without-model']))
    doc=dv.load_bundle(path)
    ref=PARSE(target,**options)
    ref.save_bundle(folder/'oracle')
    old=dv.load_bundle(folder/'oracle')
    assert (doc.model_json is not None)==keep==(old.model_json is not None)
    if keep:
        expected=dict(model=old.model_json.to_dict(skip_defaults=False),middle=old.middle_json.to_dict(skip_defaults=False),
                      assets={k:sha256(v).hexdigest() for k,v in old.assets.items()},diagnostics=[asdict(d)for d in old.diagnostics])
        confirmation(doc,WORK,key,expected,'ofd-real' if target.suffix.lower()=='.ofd' else 'office-parts')
    else:
        current=doc.middle_json.to_dict(skip_defaults=False)
        assert current['metadata']['producer']['version']==VERSION
        current['metadata']['producer']['version']='0.11.2'
        assert current==old.middle_json.to_dict(skip_defaults=False)
        assert dict(old.assets)==dict(doc.assets) and old.diagnostics==doc.diagnostics
    assert digest(target)==sha
    ROWS[key]=dict(name=target.name,sha256=sha,mode=mode,keep=keep,tests=[],
                   manifest=digest(path/'manifest.json'),pages=len(doc.middle_json.pages),assets=len(doc.assets))
    if source.name=='sandag.pdf':
        assert digest(source)==digest(Path(configured()['DOCVORTEX_SANDAG_PDF']))
        assert keep and source!=target
        target.unlink()
        ROWS[key]['exports']={}
        shutil.copytree(path,EVIDENCE/key/'bundle')
    CURRENT.append(key)
    link(key)
    return doc


def render_public_map(middle,fmt,*,assets):
    """原件已从测试目录移除。原测试检查 CLI 写出的正文，旁文件与固定 SDK 结果逐个比对。"""
    assert fmt in ('markdown','html')
    key=CURRENT[-1]
    folder=WORK/'parse'/key
    assert ROWS[key]['name']=='sandag.pdf' and not (folder/'sandag.pdf').exists()
    out=folder/fmt
    main=out/('report.md' if fmt=='markdown' else 'report.html')
    run(WORK,CLI,WORKER,'export',folder/'bundle','--format',fmt,'-o',main)
    old=dv.render_artifact(middle,fmt,assets=assets)
    actual={f.relative_to(out).as_posix():f.read_bytes() for f in out.rglob('*') if f.is_file()}
    # SANDAG 的 12 个逻辑名称对应 6 份素材。正文逐字节相等，且不能遗漏引用或引入新路径。
    assert actual[main.name] == old.content
    written = {k:v for k,v in actual.items() if k != main.name}
    assert len(old.assets) == 12 and len(written) == 6
    assert all(old.assets[k] == v for k,v in written.items())
    assert set(written.values()) == set(old.assets.values())
    assert all((k.encode() in old.content) == (k in written) for k in old.assets)
    ROWS[key]['exports'][fmt]={f:sha256(v).hexdigest() for f,v in actual.items()}
    shutil.copytree(out,EVIDENCE/key/fmt)
    return replace(old,content=actual[main.name])


def pytest_collection_modifyitems(items):
    """只替换所选历史模块引用的公开解析入口与缓存访问器，不改动断言、输入或预期。"""
    for mod in {item.module for item in items}:
        label=mod.__name__.split('.')[-1]
        if label=='test_pdf_linked_raster':
            assert mod.parse is PARSE
            mod.parse=actual
            mod.render=render_public_map
            continue
        helper=SUITES[label]
        if helper:
            assert mod.parse is PARSE
            mod.parse=actual
            setattr(mod,helper,cached(getattr(mod,helper)))
        elif label=='test_format_matrix':
            mod.docvortex.parse=actual


def main():
    """解压当前目录包，独立校验沙箱和源文件完整性，成功后才替换验收索引。"""
    global WORK,CLI,WORKER,EVIDENCE
    identity()
    logger.remove()
    OUT.mkdir(exist_ok=True,parents=True)
    temp=Path(tempfile.mkdtemp(dir=OUT))
    EVIDENCE=temp/'maps'
    os.environ.update(configured())
    assert 'DOCVORTEX_SANDAG_PDF' in configured()
    with tempfile.TemporaryDirectory(prefix='M8-历史核验 ')as parent:
        WORK=Path(parent).resolve()
        archive=DIST/(NAME+'.tar.gz')
        before=digest(archive)
        program=unpack(WORK,NAME)
        CLI=program/'bin/docvortex-rs'
        WORKER=program/'bin/docvortex-pdf-worker'
        validate_guards(WORK,[CLI,WORKER])
        os.chdir(BASE)
        code=pytest.main(['-q','-p','no:cacheprovider','--junitxml',str(temp/'results.xml'),'--basetemp',str(WORK/'tmp'),
            'tests/test_format_matrix.py','tests/unittest/test_pdf_linked_raster.py::test_sandag_actual_members_and_exports',*('tests/unittest/'+s+'.py'for s in SUITES if s!='test_format_matrix'),*sys.argv[1:]],
            plugins=[sys.modules[__name__]])
        assert digest(archive)==before
    report=results(temp/'results.xml')
    stats=dict(documents=len(ROWS),associations=len({k for r in ROWS.values()for k in r['tests']}),
               pages=sum(v['pages']for v in ROWS.values()),assets=sum(v['assets']for v in ROWS.values()))
    report.update(**stats,code=code,archive=before,run=temp.name)
    (temp/'report.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    (temp/'index.json').write_text(json.dumps(list(ROWS.values()),ensure_ascii=False,indent=1))
    print(temp,report['totals'],stats)
    identity()
    if code:raise SystemExit(code)
    if not sys.argv[1:]:
        assert ROWS and all(v['tests']for v in ROWS.values())
        maps=[v for v in ROWS.values() if v['name']=='sandag.pdf']
        assert len(maps)==2 and {v['mode'] for v in maps}=={'auto','txt'}
        assert all(set(v['exports'])=={'markdown','html'} and v['pages']==2 for v in maps)
        for name in ('index.json','report.json'):(OUT/name).write_bytes((temp/name).read_bytes())


if __name__=='__main__':
    main()
