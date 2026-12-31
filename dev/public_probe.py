"""从 379 项映射与全部公开方法生成独立消费端，用编译器逐项解析公开路径和类型成员。"""
from collections import Counter
from pathlib import Path
import json
import os
import subprocess
import sys
import tomllib

ROOT=Path(__file__).resolve().parents[1]
BASE=ROOT/'migration/api-matrix.json'
OUT=ROOT/'output/m8-public-probe'
MODULES=dict(docvortex_image='docvortex::image',docvortex='docvortex',docvortex_common='docvortex',docvortex_schema='docvortex::schema',
             docvortex_pdf='docvortex::pdf',docvortex_render='docvortex::render',docvortex_office='docvortex::office',
             docvortex_formats='docvortex::formats',docvortex_flash='docvortex::analyzers::pdf',docvortex_ofd='docvortex::ofd')


def paths(symbol):
    """解开映射中共享块类型、枚举变体和方法接收者的说明，保留每一条 SDK 链接。"""
    prefix,target=symbol.split('::',1)
    def link(value):
        """从唯一公开依赖 docvortex 重新寻址模块。"""
        return MODULES[prefix]+'::'+value
    if target.startswith('Block ('):
        kinds=target[7:-1].split(' | ')
        return [link('Block'),*[link('BlockType::'+k.removeprefix('BlockType::')) for k in kinds]]
    if target.endswith('.accepts'):
        return [link(target.removesuffix('.accepts')),link('BlockType::accepts')]
    if target=='InlineSpan::validate (Hyperlink.content)':
        return [link('InlineSpan::validate'),link('InlineSpan::Hyperlink')]
    return [link(t) for t in target.split(' + ')]


def generate(matrix):
    """检查映射中没有漏项、重复或失效证据，返回上游路径到消费者真实可达路径的有序清单。"""
    entries={row['source']:row for row in matrix['symbols']}
    assert len(entries)==len(matrix['symbols'])==379
    assert matrix['method_mappings'].keys()==matrix['declared_methods'].keys()
    for cls,methods in matrix['method_mappings'].items():
        assert methods.keys()==matrix['declared_methods'][cls].keys()
        for method,value in methods.items():
            key=cls+'.'+method
            assert key not in entries
            entries[key]=value
    result={}
    missing=[]
    for label,record in entries.items():
        if not record.get('evidence') or any(not (ROOT/f).is_file() for f in record['evidence']):
            missing.append((label,[f for f in record.get('evidence',[]) if not (ROOT/f).is_file()]))
        result[label]=dict(paths=paths(record['rust']),status=record['status'])
    return result,missing


def main():
    """建立独立 crate，仅依赖 SDK，所有链接在可见性与类型检查后才进入报告。"""
    result,missing=generate(json.loads(BASE.read_bytes()))
    OUT.mkdir(parents=True,exist_ok=True)
    (OUT/'src').mkdir(exist_ok=True)
    manifest=tomllib.loads((ROOT/'examples/sdk/Cargo.toml').read_text())
    assert list(manifest['dependencies'])==['docvortex']
    source=(ROOT/'examples/sdk/Cargo.toml').read_text().replace('../../crates/docvortex',str(ROOT/'crates/docvortex'))
    (OUT/'Cargo.toml').write_text(source)
    (OUT/'Cargo.lock').write_bytes((ROOT/'examples/sdk/Cargo.lock').read_bytes())
    links=sorted({link for entry in result.values() for link in entry['paths']})
    mark=chr(96)
    body='#![deny(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links)]\n//! 独立 SDK 公开路径核对。\n//!\n'
    body+=''.join(f'//! - [{mark}{path}{mark}]\n' for path in links)
    (OUT/'src/lib.rs').write_text(body)
    env=dict(os.environ,CARGO_TARGET_DIR=str(ROOT/'target'),CARGO_BUILD_JOBS='4')
    print('links',len(links),'missing evidence',missing[:5],flush=True)
    cmd=['cargo','doc','--locked','--offline','--no-deps','--manifest-path',OUT/'Cargo.toml']
    # 若工具链跳过了链接检查，伪造的公开符号也会通过，此时报告无效。
    invalid="docvortex::NO_SUCH_PUBLIC_SYMBOL"
    (OUT/'src/lib.rs').write_text(body+f'//! - [{mark}{invalid}{mark}]\n')
    try:
        test=subprocess.run(cmd,env=env,capture_output=True,text=True)
        (OUT/'negative.log').write_text(test.stderr)
        assert test.returncode and 'unresolved link' in test.stderr and invalid in test.stderr
    finally:
        (OUT/'src/lib.rs').write_text(body)
    process=subprocess.run(cmd,env=env)
    counts=Counter(x['status'] for x in result.values())
    report=dict(items=len(result),paths=len(links),statuses=counts,missing=missing,code=process.returncode,negative=test.returncode,entries=result)
    (OUT/'report.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    assert not missing
    if '--final' in sys.argv:
        assert counts==dict(verified=len(result))
    raise SystemExit(process.returncode)


if __name__=='__main__':main()
