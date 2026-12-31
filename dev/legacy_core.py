"""仅在独立的开发验收目录使用上游测试适配层，重放协议 55 对迁移后两个 Rust 内核的原始断言。"""
from pathlib import Path
from hashlib import sha256
import json
import os
import shutil
import subprocess
import sys
import sysconfig
import tempfile
import venv

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import identity,results,REV,ROOT,BASE
from flash_public import configured
PKGS=Path(sysconfig.get_paths()['purelib'])
HOME=ROOT/'output/native-compat'
ADAPTER=BASE/'rust/docvortex-python'


def fingerprint(src):
    """以相对文件名及源码内容锁定本次验证的输入版本。"""
    files=sorted([*src.rglob('*.rs'),src/'Cargo.toml'])
    return {str(f.relative_to(src)):sha256(f.read_bytes()).hexdigest() for f in files}


def build():
    """对齐旧测试协议，只在临时测试适配层声明原协议号和已移除的宿主字体回调边界。"""
    adapter=HOME/'adapter'
    if not adapter.exists():
        shutil.copytree(ADAPTER,adapter)
    manifest=(ADAPTER/'Cargo.toml').read_text().replace('version.workspace = true','version = "0.1.0"').replace(
        'license.workspace = true','license = "MIT AND Apache-2.0 AND BSD-3-Clause"').replace(
        'edition.workspace = true','edition = "2021"')
    for name in ('docvortex-core','docvortex-pdfium'):
        manifest=manifest.replace('../'+name,str(ROOT/'crates'/name))
    (adapter/'Cargo.toml').write_text(manifest+'\n[workspace]\n')
    original=fingerprint(ADAPTER)
    # 产品不含旧协议常量。此常量只服务原调用方的入场检查，且必须和固定版本代码相符。
    assert 'pub const PROTOCOL_VERSION: u32 = 55;' in (BASE/'rust/docvortex-core/src/lib.rs').read_text()
    lib=(ADAPTER/'src/lib.rs').read_text()
    assert lib.count('docvortex_core::PROTOCOL_VERSION')==1
    (adapter/'src/lib.rs').write_text(lib.replace('docvortex_core::PROTOCOL_VERSION','55u32'))
    # 原版字体口仍接收宿主回调参数，新的内核直接使用 Rust 解码。
    fonts=(ADAPTER/'src/fonts.rs').read_text()
    assert fonts.count('                classify_legacy,')==1
    (adapter/'src/fonts.rs').write_text(fonts.replace('                classify_legacy,','').replace(
        '        let provider = unsafe {','        if classify_legacy == 0 { return Err(PyRuntimeError::new_err("Invalid font provider configuration")); }\n        let provider = unsafe {'))
    after=fingerprint(adapter)
    assert {k for k in original if after[k]!=original[k]}=={'src/lib.rs','src/fonts.rs','Cargo.toml'}
    env=dict(os.environ,PYO3_PYTHON=sys.executable,PYO3_BUILD_EXTENSION_MODULE='1',
             CARGO_TARGET_DIR=str(HOME/'target'),CARGO_BUILD_JOBS='4',RUSTFLAGS='-C link-args=-undefined -C link-args=dynamic_lookup')
    subprocess.run(['cargo','build','--release','--offline'],cwd=adapter,env=env,check=True)
    linked=json.loads(subprocess.check_output(['cargo','metadata','--format-version','1','--filter-platform','aarch64-apple-darwin','--offline'],cwd=adapter,env=env))
    paths={p['name']:Path(p['manifest_path']).parent for p in linked['packages'] if p['name'] in ('docvortex-core','docvortex-pdfium')}
    assert len(paths)==2 and all(src==ROOT/'crates'/name for name,src in paths.items())
    return dict(reference=REV,upstream=original,adapter=after,crates={k:fingerprint(v) for k,v in paths.items()})


def environment(evidence):
    """使用单独解释器前缀和包副本，禁止写到标签源码、参照安装和产品目录。"""
    path=HOME/'venv'
    if not path.exists():
        venv.EnvBuilder(symlinks=True).create(path)
    py=path/'bin/python'
    target=Path(subprocess.check_output([py,'-IB','-c','import sysconfig;print(sysconfig.get_paths()["purelib"])'],text=True).strip())
    assert target.is_relative_to(HOME)
    (target/'control.pth').write_text(str(PKGS)+'\n')
    src=PKGS/'docvortex'
    dest=target/'docvortex'
    if not dest.exists():
        shutil.copytree(src,dest,ignore=shutil.ignore_patterns('*.so','__pycache__'))
    extension=dest/'_native.abi3.so'
    shutil.copyfile(HOME/'target/release/lib_native.dylib',extension)
    shutil.copyfile(ROOT/'dev/trace_compat.py',target/'trace_compat.py')
    check='from docvortex._compute_backend import backend_info; import json; print(json.dumps(backend_info()))'
    info=json.loads(subprocess.check_output([py,'-IB','-c',check],text=True,cwd=BASE))
    assert Path(info['extension'])==extension and info['protocol']==55
    assert info['extension_sha256']==sha256(extension.read_bytes()).hexdigest()
    assert info['extension_sha256']!=sha256((src/extension.name).read_bytes()).hexdigest()
    evidence['extension_sha256']=info['extension_sha256']
    print('verified migrated cores',info['extension_sha256'],flush=True)
    return py


def run(py,record,suites):
    """在干净上游测试工作区运行真实测试，按用例记录调用。单列上游断言和外部原件。"""
    folder=Path(tempfile.mkdtemp(prefix='suite-',dir=HOME))
    print(folder,flush=True)
    env=os.environ.copy()
    env.update(configured())
    tl=ROOT/'output/tex-validation/tl/bin/universal-darwin'
    if (tl/'xelatex').exists():
        env.update(PATH=str(tl)+os.pathsep+env['PATH'],MINERU_REQUIRE_TEXLIVE='1',TEXMFVAR=str(ROOT/'output/tex-validation/home/texmf-var'))
    env.update(DOCVORTEX_TEST_RECORD=str(folder),ORT_DISABLE_TELEMETRY='1')
    xml=folder/'results.xml'
    cmd=[py,'-IB','-m','pytest','-n','3','-q','-rsf','-p','no:cacheprovider','-p','trace_compat','--junitxml',xml,
         '--basetemp',folder/'tmp',*(suites or ['tests'])]
    proc=subprocess.run(cmd,cwd=BASE,env=env)
    report=results(xml)
    calls={}
    for path in folder.glob('trace-*.json'):
        data=json.loads(path.read_bytes())
        assert not (data.keys()&calls.keys())
        calls.update(data)
    report.update(identity=record,calls=calls,code=proc.returncode,run=folder.name)
    (folder/'report.json').write_text(json.dumps(report,indent=1,ensure_ascii=False))
    print(report['totals'],len(calls),'with native calls',flush=True)
    if not suites:
        normal=json.loads((ROOT/'output/oracle/control.json').read_bytes())
        assert report['suites'].keys()==normal['suites'].keys()
        (HOME/'all.json').write_text(json.dumps(report,indent=1,ensure_ascii=False))
    identity()
    raise SystemExit(proc.returncode)


if __name__=='__main__':
    identity()
    HOME.mkdir(exist_ok=True)
    record=build()
    py=environment(record)
    if sys.argv[1:]!=['--build']:
        run(py,record,sys.argv[1:])
