"""打包本机离线发行目录和独立 SDK 源码包。只收录明确的运行依赖，发行前不进行网络操作。"""
from hashlib import sha256
from pathlib import Path
import argparse
import gzip
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

sys.path.insert(0,str(Path(__file__).resolve().parent))
from notices import ROOT, notices

DIST=ROOT/'dist'
VERSION=tomllib.loads((ROOT/'Cargo.toml').read_text())['workspace']['package']['version']
LINUX=sys.platform=='linux' and platform.machine()=='x86_64'
PLATFORM='linux-x86_64' if LINUX else 'macos-arm64'
TRIPLE=f'{VERSION}-{PLATFORM}'
NAME=f'docvortex-rs-{TRIPLE}'
SDK=f'docvortex-rs-sdk-{TRIPLE}'
RELEASE=ROOT/'output/release-target/release'
CACHE=ROOT/'output/runtime'
META=tomllib.loads((ROOT/'Cargo.toml').read_text())['workspace']['dependencies']['metafile-render']
BASE=json.loads((ROOT/'migration/baseline.json').read_bytes())


def digest(path):
    """大归档按块计算指纹，避免打包进程为整份归档分配内存。"""
    h=sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda:stream.read(1<<20),b''):
            h.update(chunk)
    return h.hexdigest()


def manifest(directory):
    """按相对路径记录归档内容，拒绝符号链接和带换行的不可移植文件名。"""
    entries=[]
    for path in sorted(directory.rglob('*')):
        assert not path.is_symlink(),path
        if path.is_file():
            label=path.relative_to(directory).as_posix()
            assert '\n' not in label and '\\' not in label and '\r' not in label
            entries.append(f'{digest(path)}  {label}\n')
    (directory/'SHA256SUMS').write_text(''.join(entries))
    return len(entries)


def normalized(info):
    """归档不泄露开发者姓名、用户号、访问时间和本机权限。"""
    info.uid=info.gid=0
    info.uname=info.gname=''
    info.mtime=0
    info.mode=0o755 if info.isdir() or info.mode&0o111 else 0o644
    return info


def archive(directory):
    """按文件完整打包，已存在的本地历史产物保存在独立归档区。"""
    count=manifest(directory)
    path=directory.with_suffix('.tmp') if '.' not in directory.name else directory.parent/'archive.tmp'
    with path.open('wb') as raw,gzip.GzipFile(filename='',fileobj=raw,mode='wb',compresslevel=6,mtime=0) as compressed:
        with tarfile.open(fileobj=compressed,mode='w|',dereference=True) as data:
            data.add(directory,arcname=directory.name,filter=normalized)
    key=directory.name+'.tar.gz'
    sha=digest(path)
    for old in (DIST/key,DIST/directory.name):
        if old.exists():
            assert not old.is_symlink()
            if old.is_dir():
                assert (old/'SHA256SUMS').is_file()
            history=ROOT/'output/package-history'
            history.mkdir(exist_ok=True)
            old.rename(Path(tempfile.mkdtemp(dir=history))/old.name)
    directory.rename(DIST/directory.name)
    path.rename(DIST/key)
    (DIST/(key+'.sha256')).write_text(f'{sha}  {key}\n')
    print(key, count,'files',(DIST/key).stat().st_size,'bytes',sha,flush=True)


def program(dest):
    """固定模型、库和字体，按目标平台核对架构、动态链接和 macOS 签名。"""
    if not LINUX and (sys.platform,platform.machine())!=('darwin','arm64'):
        raise SystemExit("离线打包仅支持 macOS ARM64 与 Linux x86-64")
    (dest/'bin').mkdir(parents=True)
    (dest/'lib').mkdir()
    for name in ('docvortex-rs','docvortex-pdf-worker'):
        shutil.copy2(RELEASE/name,dest/'bin'/name)
    if LINUX:
        specs=json.loads((ROOT/'crates/docvortex-core/src/runtime.json').read_bytes())[PLATFORM]
        for name,spec in specs.items():
            lib=dest/'lib'/f'lib{name}.so'
            shutil.copy2(CACHE/'lib'/lib.name,lib)
            assert digest(lib)==spec['digest']
    else:
        for name in ('libpdfium.dylib','libonnxruntime.dylib'):
            shutil.copy2(CACHE/'lib'/name,dest/'lib'/name)
        assert digest(dest/'lib/libpdfium.dylib')==BASE['runtime']['pypdfium2_raw/libpdfium.dylib']
        assert digest(dest/'lib/libonnxruntime.dylib')==(ROOT/'crates/docvortex-common/src/ort.sha256').read_text().strip()
    assert digest(ROOT/'resources/fonts/DroidSansFallbackFull.ttf')==BASE['runtime']['docvortex/resources/fonts/DroidSansFallbackFull.ttf']
    for file in [*(dest/'bin').iterdir(),*(dest/'lib').iterdir()]:
        if LINUX:
            elf=subprocess.check_output(['readelf','-h','-d',file],env=dict(os.environ,LC_ALL='C'),text=True)
            assert 'Advanced Micro Devices X86-64' in elf and 'libpython' not in elf.lower(),file
        else:
            subprocess.run(['codesign','--verify',file],check=True)
            assert subprocess.check_output(['lipo','-archs',file],text=True).strip()=='arm64'
            linked=subprocess.check_output(['otool','-L',file],text=True).splitlines()[1:]
            for line in linked:
                name=line.strip().split(' (')[0]
                if file.suffix=='.dylib' and (name.startswith('@rpath/') or name.endswith(file.name)):
                    continue
                assert name.startswith(('/usr/lib/','/System/Library/')) and 'python' not in name.lower(),(file,name)
        raw=file.read_bytes()
        assert all(x not in raw for x in (os.fsencode(ROOT),b'pyo3',b'libpython'))
        # 上游 PDFium 的固定归档含构建机 /Users/runner 路径，恰与 CI 用户目录同名。
        if file.name != 'libpdfium.dylib':
            assert os.fsencode(Path.home()) not in raw
    shutil.copytree(ROOT/'resources',dest/'resources')
    shutil.copytree(ROOT/'licenses',dest/'licenses')
    pdfium_license='pdfium' if LINUX else 'pypdfium2-5.13.0.dist-info/licenses'
    shutil.copytree(CACHE/'licenses'/pdfium_license,dest/'licenses/pdfium')
    shutil.copytree(CACHE/'licenses/onnxruntime',dest/'licenses/onnxruntime')
    if not LINUX:
        shutil.copy2(ROOT/'vendor/onnxruntime-macos-arm64/README.md',dest/'licenses/onnxruntime')
    shutil.copy2(ROOT/'docs/offline.md',dest/'README.md')
    shutil.copy2(ROOT/'LICENSE.md',dest)
    record=notices(dest/'licenses',target='x86_64-unknown-linux-gnu' if LINUX else 'aarch64-apple-darwin')
    assert not any(p.suffix in ('.py','.pyc','.pth','.whl') for p in dest.rglob('*'))
    expected_libs={'libpdfium.so','libonnxruntime.so'} if LINUX else set()
    assert {str(p.relative_to(dest)) for p in dest.rglob('*.so')}=={'lib/'+n for n in expected_libs}
    (dest/'BUILD.json').write_text(json.dumps(dict(version=VERSION,baseline=BASE['commit'],platform=record['platform'],
        revision=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip() if (ROOT/'.git').exists() and not subprocess.check_output(['git','status','--porcelain'],cwd=ROOT) else None,
        metafile_render=next(p for p in record['third_party'] if p['name']=='metafile-render'),
        incremental_reference="6fb751d6a10ea9717252df7baf899c6420a66562",
        compiler=record['compiler'],model=record['magika_model_sha256'],lock=digest(ROOT/'Cargo.lock'),
        onnxruntime={'version':'1.30.0'} if LINUX else {'version':'1.30.0','telemetry':False},pdfium='153.0.7999.0'),indent=2)+'\n')


def sources(dest):
    """用 Cargo 官方 vendor 目录支持空缓存编译。将锁定的图元库切换为归档内路径，支持无锁文件的外部应用。"""
    workspace=dest/'docvortex-rs'
    workspace.mkdir(parents=True)
    shutil.copy2(ROOT/'rust-toolchain.toml',dest)
    guide=(ROOT/'docs/sdk.md').read_text().replace('docvortex-rs-sdk-0.12.1-macos-arm64',SDK)
    assert SDK in guide
    (dest/'README.md').write_text(guide)
    shutil.copytree(DIST/NAME,dest/'runtime')
    for name in ('crates','resources','schemas','tests/fixtures/m1','licenses','examples/sdk','vendor/cfb','vendor/lopdf','vendor/tex2word-latexwalker'):
        shutil.copytree(ROOT/name,workspace/name,ignore=shutil.ignore_patterns('target','.DS_Store'))
    for name in ('Cargo.toml','Cargo.lock','LICENSE.md','rust-toolchain.toml','migration/api-matrix.json'):
        (workspace/name).parent.mkdir(exist_ok=True)
        shutil.copy2(ROOT/name,workspace/name)
    config=subprocess.check_output(['cargo','vendor','--locked','--offline','--versioned-dirs',dest/'registry'],
                                    text=True,cwd=ROOT,stderr=subprocess.PIPE)
    # Cargo 对替换的 Git 源要求宿主已有锁文件。离线版只改来源，保留精确版本和全部特性。
    dep = dest/'registry/metafile-render-1.0.0'
    assert (dep/'.cargo-checksum.json').is_file()
    manifest = workspace/'Cargo.toml'
    git = f'git = "{META["git"]}", rev = "{META["rev"]}"'
    assert manifest.read_text().count(git) == 1
    manifest.write_text(manifest.read_text().replace(git, f'path = "../registry/{dep.name}"'))
    source = f'source = "git+{META["git"]}?rev={META["rev"]}#{META["rev"]}"\n'
    for lock in [workspace/'Cargo.lock', workspace/'examples/sdk/Cargo.lock']:
        text = lock.read_text()
        assert text.count(source) == 1
        lock.write_text(text.replace(source,''))
    (dest/'.cargo').mkdir()
    (dest/'.cargo/config.toml').write_text(config.replace(str(dest/'registry'),'registry'))
    assert not str(ROOT) in (dest/'.cargo/config.toml').read_text()


def main():
    """默认构建两个目录，可在修改示例时单独打包 SDK。"""
    args=argparse.ArgumentParser(description=__doc__)
    args.add_argument('target',nargs='?',choices=['runtime','sdk','all'],default='all')
    cfg=args.parse_args()
    if sys.flags.optimize:
        raise SystemExit("打包必须开启校验")
    DIST.mkdir(exist_ok=True)
    for kind,name,prepare in [('runtime',NAME,program),('sdk',SDK,sources)]:
        if cfg.target in (kind,'all'):
            with tempfile.TemporaryDirectory(dir=DIST) as tmp:
                root=Path(tmp)/name
                prepare(root)
                archive(root)
    if cfg.target=='all':
        # 仅列出本次成套构建的文件，保留 dist 中的其他版本供开发差分。
        artifacts = [DIST/(n+'.tar.gz') for n in (NAME, SDK)]
        (DIST/'SHA256SUMS').write_text(''.join(f'{digest(p)}  {p.name}\n' for p in artifacts))


if __name__=='__main__':
    main()
