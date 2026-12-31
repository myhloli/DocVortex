"""重放已采集的回归组，逐项保存检查点。上游未通过的可选断言、人工裁决和性能测量独立登记。"""
from argparse import ArgumentParser
from datetime import datetime, timezone
from hashlib import sha256, file_digest
from pathlib import Path
from time import monotonic
import json
import os
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT/'dev'))
from verify_upstream import identity, REV

GROUPS = ('native metadata m2 m3 m4 m5 ofd image pagination pdf tagged long tables regions evidence '
          'pipe pdf_sdk sdk history ort').split()
TASKS = {name: [f'dev/verify_{name}.sh'] for name in GROUPS}
TASKS.update(
    glyphs=[sys.executable, '-IB', 'dev/pdf_glyphs.py'],
    public=[sys.executable, '-IB', 'dev/public_probe.py', '--final'],
    links=[sys.executable, '-IB', 'dev/test_links.py'],
    matrix=[sys.executable, '-IB', 'dev/map_tests.py', '--check'],
    example=['cargo','clippy','--manifest-path','examples/sdk/Cargo.toml','--all-targets','--locked','--offline','--','-D','warnings'],
)
CHECKS = ROOT/'output/accepted'


def digest(file):
    """以流式摘要绑定每份源码、母本清单和检查日志。"""
    with file.open('rb') as stream:
        return file_digest(stream,'sha256').hexdigest()


def signature():
    """续跑要求开发工具、Rust 源码、第三方修订、运行资源和参照身份均未改变。"""
    identity()
    names = ['Cargo.toml','Cargo.lock','rust-toolchain.toml','crates','resources','schemas','vendor',
             'examples/sdk','dev','tests','output/oracle/baseline.json',
             'output/oracle/inputs.json','output/oracle/reference/summary.json','output/runtime/lib',
             'output/runtime/resources','migration/api-matrix.json','migration/baseline.json',
             'migration/format-cross-inputs.json','migration/format-cross-macos-arm64.json',
             'output/format-extra/frozen/reference/summary.json','migration/glyph-macos-arm64.json','migration/metafile-pages-macos-arm64.json',
             'migration/docx-geometry-macos-arm64.json','migration/epub-figures-macos-arm64.json',
             '../metafile-render/tools/rust_port/viewport-macos-arm64.json',
             'migration/pdf-visual-macos-arm64.json','migration/iwork-visual-macos-arm64.json',
             'migration/ofd-visual-macos-arm64.json','migration/office-cross-inputs.json','migration/office-cross-macos-arm64.json']
    state = sha256()
    for name in names:
        entry = ROOT/name
        assert entry.exists(), name
        for f in sorted(entry.rglob('*')) if entry.is_dir() else [entry]:
            rel = f.relative_to(ROOT)
            if not f.is_file() or 'target' in rel.parts or '__pycache__' in rel.parts or f.name == '.DS_Store':
                continue
            state.update((str(rel) + ' ' + digest(f) + '\n').encode())
    return dict(reference=REV, source=state.hexdigest(), python=sys.version,
                rust=subprocess.check_output(['rustc','-Vv'], text=True).strip())


def save(folder, data):
    """通过同目录替换写入完整检查点，半份日志不能形成通过记录。"""
    temp = folder/'status.tmp'
    temp.write_text(json.dumps(data, ensure_ascii=False, indent=1)+'\n')
    temp.replace(folder/'status.json')


def run(folder, name, state):
    """每次重试创建独立日志，核对上一次完整成功的退出码和摘要后才可跳过。"""
    attempts = state['attempts'].setdefault(name, [])
    if attempts and attempts[-1].get('returncode') == 0:
        previous = attempts[-1]
        assert previous['sha256'] == digest(folder/previous['log'])
        print('verified previously', name, flush=True)
        return
    filename = f'{name}-{len(attempts)+1}.log'
    record = dict(start=datetime.now(timezone.utc).isoformat(), log=filename, command=TASKS[name])
    attempts.append(record)
    save(folder,state)
    print('running', folder/filename, flush=True)
    start = monotonic()
    env = dict(os.environ, DOCVORTEX_RUNTIME_DIR=str(ROOT/'output/runtime'), ORT_DISABLE_TELEMETRY='1',
               OPENBLAS_NUM_THREADS='1', PYTHONDONTWRITEBYTECODE='1')
    with (folder/filename).open('xb') as stream:
        code = subprocess.run(TASKS[name], env=env, cwd=ROOT, stdout=stream, stderr=subprocess.STDOUT).returncode
    record.update(returncode=code, elapsed=round(monotonic()-start,3), sha256=digest(folder/filename))
    save(folder,state)
    if code:
        raise SystemExit(f'{name} 失败，详见 {folder/filename}')
    print('verified',name,record['elapsed'],flush=True)


def main():
    """从现有冻结样本开始，不采集新金标、不重新打包、不并行干扰性能实验。"""
    parser = ArgumentParser(description=__doc__)
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument('--resume', type=Path)
    selection.add_argument('--only', nargs='+', choices=list(TASKS))
    args = parser.parse_args()
    assert not sys.flags.optimize
    CHECKS.mkdir(parents=True,exist_ok=True)
    version = signature()
    if args.resume:
        folder = args.resume.resolve(strict=True)
        assert folder.parent == CHECKS and folder.name.startswith('regression-')
        state = json.loads((folder/'status.json').read_bytes())
        assert state['identity'] == version, '代码或运行环境变化，请重新启动验收'
    else:
        folder = Path(tempfile.mkdtemp(prefix='regression-',dir=CHECKS))
        state = dict(identity=version, selection=args.only or list(TASKS), attempts={})
        save(folder,state)
    print('checkpoint',folder,flush=True)
    for name in state['selection']:
        run(folder,name,state)
    assert signature() == version, '检查期间源码发生变化'
    state.update(complete=True, full=state['selection']==list(TASKS))
    save(folder,state)
    print('all selected groups verified',len(state['selection']),'full',state['full'],flush=True)


if __name__ == '__main__':
    main()
