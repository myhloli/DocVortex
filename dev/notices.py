"""从当前锁文件及产品实际 Cargo 依赖图收集许可证、来源、变更说明和内嵌模型指纹。"""
from pathlib import Path
from hashlib import sha256
import json
import shutil
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
TARGET = 'aarch64-apple-darwin'


def dependencies(target=TARGET, *, binding=False):
    """从锁定的目标依赖图收集普通、编译期和过程宏依赖，独立 SDK 不引入绑定。"""
    common=['--locked','--offline']
    if binding:
        common.extend(['--manifest-path','rust/docvortex-python/Cargo.toml'])
    products=['-p','docvortex-python'] if binding else ['-p','docvortex-cli','-p','docvortex-pdf']
    meta=json.loads(subprocess.check_output(['cargo','metadata',*common,'--filter-platform',target,'--format-version=1'],cwd=ROOT))
    index={(p['name'],'v'+p['version']):p for p in meta['packages']}
    lines=subprocess.check_output(['cargo','tree',*common,'--target',target,*products,
                                   '--edges','normal,build','--prefix','none','--format','{p}'],cwd=ROOT,text=True)
    keys={tuple(l.split()[:2]) for l in lines.splitlines() if l.strip()}
    assert {('magika','v1.1.0'),('metafile-render','v1.0.0')} <= keys
    if not binding:
        assert not any(k[0].startswith(('pyo3','python','xtask')) for k in keys)
    return [index[k] for k in sorted(keys)]


def extra(name,target,sources,rust):
    """少数归档未重复附许可证，按声明、同仓库文件和工具链附带的标准文本补齐。"""
    target.mkdir(parents=True,exist_ok=True)
    if name=='seahash':
        # 该归档只声明 MIT 和作者，保留原始归档及声明，避免虚构版权年份。
        src=sources[name]
        shutil.copy2(src/'Cargo.toml.orig',target/'Cargo.toml.orig')
        template=(rust/'licenses/MIT.txt').read_text()
        names=', '.join(t.split('<')[0].strip() for t in tomllib.loads((src/'Cargo.toml.orig').read_text())['package']['authors'])
        (target/'MIT.txt').write_text(template.replace('<year> <copyright holders>',names))
        return 'MIT text with authors from Cargo.toml.orig'
    if name=='alloc-stdlib':
        src=sources['alloc-no-stdlib']/'LICENSE'
    elif name=='selectors':
        src=sources['cssparser']/'LICENSE'
    elif name=='tex2word-ir':
        src=sources['tex2word-latexwalker']/'LICENSE'
    elif name in ('fxhash','logos','logos-codegen','logos-derive','mitex-glob','mitex-spec','mitex-lexer','mitex-parser'):
        src=ROOT/'licenses/Apache-2.0.txt'
    else:
        raise ValueError(name)
    shutil.copy2(src,target/src.name)
    if name=='fxhash':
        (target/'COPYRIGHT').write_text('\n'.join((sources[name]/'lib.rs').read_text().splitlines()[:9])+'\n')
    return f'{src.parent.name}/{src.name}'


def notices(dest, *, target=TARGET, wheel=False):
    """为每个依赖生成独立可查目录，并保留实际使用的 MPL 包原始源码和摘要。"""
    packages=dependencies(target)
    if wheel:
        combined={(p['name'],p['version']):p for p in packages+dependencies(target,binding=True)}
        packages=[combined[k] for k in sorted(combined)]
    sources={p['name']:Path(p['manifest_path']).parent for p in packages}
    checksums={(p['name'],p['version']):p['checksum'] for p in tomllib.loads((ROOT/'Cargo.lock').read_text())['package'] if 'checksum' in p}
    if wheel:
        lock=ROOT/'rust/docvortex-python/Cargo.lock'
        checksums.update({(p['name'],p['version']):p['checksum'] for p in tomllib.loads(lock.read_text())['package'] if 'checksum' in p})
    rust=Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip())/'share/doc/rust'
    shutil.copytree(rust/'licenses',dest/'rust/licenses',dirs_exist_ok=True)
    shutil.copy2(rust/'COPYRIGHT-library.html',dest/'rust')
    extra_files={'cfb':['PORT.md'],'lopdf':['DOCVORTEX.md'],'tex2word-latexwalker':['PATCHES.md'],
                 'metafile-render':['fonts/NOTICE','fonts/Pillow-LICENSE','fonts/Adobe-Symbol.txt']}
    entries=[]
    for pkg in packages:
        name=pkg['name']
        if name.startswith('docvortex'):
            continue
        ver=pkg['version']
        label=f'{name}-{ver}'
        src=Path(pkg['manifest_path']).parent
        dst=dest/'crates'/label
        dst.mkdir(parents=True,exist_ok=True)
        files=[f for f in src.iterdir() if f.name.lower().startswith(('license','licence','copyright','notice','copying','authors'))]
        record=dict(name=name,version=ver,license=pkg['license'],repository=pkg['repository'],authors=pkg['authors'])
        if not files:
            record['supplement']=extra(name,dst,sources,rust)
        for f in [*files,*(src/q for q in extra_files.get(name,[]))]:
            if f.is_dir():
                shutil.copytree(f,dst/f.name,dirs_exist_ok=True)
            else:
                shutil.copyfile(f,dst/f.name)
        if name=='metafile-render':
            rev=tomllib.loads((ROOT/'Cargo.toml').read_text())['workspace']['dependencies'][name]['rev']
            url='https://github.com/myhloli/metafile-render'
            assert pkg['source']==f'git+{url}?rev={rev}#{rev}'
            record.update(repository=url,revision=rev,url=f'{url}/tree/{rev}/rust/core')
        elif pkg['source']:
            record['sha256']=checksums[name,ver]
            record['url']=f'https://crates.io/crates/{name}/{ver}'
            if pkg['license']=='MPL-2.0' or name=='seahash':
                raw=src.parents[2]/'cache'/src.parent.name/(label+'.crate')
                assert sha256(raw.read_bytes()).hexdigest()==record['sha256']
                shutil.copy2(raw,dst/raw.name)
        entries.append(record)
    model=sources['magika']/'src/model.onnx'
    digest=sha256(model.read_bytes()).hexdigest()
    assert digest==json.loads((ROOT/'migration/baseline.json').read_bytes())['runtime']['magika/models/standard_v3_3/model.onnx']
    report=dict(compiler=subprocess.check_output(['rustc','-V'],text=True).strip(),platform=target,magika_model_sha256=digest,
                categories=['normal','build'],third_party=entries)
    (dest/'crates.json').write_text(json.dumps(report,indent=2,ensure_ascii=False)+'\n')
    print(len(packages),'packages,',len(entries),'third-party crates',flush=True)
    return report
