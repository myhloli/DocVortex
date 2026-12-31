"""在含中文和空格的独立目录验收发布归档，使用 macOS 进程沙箱约束网络、可执行文件与源码访问。"""
from pathlib import Path
import json
import subprocess
import tarfile

from package import DIST, ROOT, NAME as NAME, SDK as SDK, digest


def unpack(parent,name):
    """解压之前先比对外部摘要，解压后核对每个文件以及新增或遗漏的内容。"""
    data=DIST/(name+'.tar.gz')
    checksum=(DIST/(data.name+'.sha256')).read_text().split()
    assert checksum==[digest(data),data.name]
    with tarfile.open(data) as source:
        source.extractall(parent, filter='data')
    folder=parent/name
    checks={s[66:]:s[:64] for s in (folder/'SHA256SUMS').read_text().splitlines()}
    actual={p.relative_to(folder).as_posix():digest(p) for p in folder.rglob('*') if p.is_file() and p!=folder/'SHA256SUMS'}
    assert actual==checks
    print('verified archive',name,checksum[0],len(actual),'files',flush=True)
    return folder


def sandbox(programs=()):
    """只收紧受测子进程的权限。编译阶段保留编译器调用链，运行阶段仅允许列出的两个 Mach-O。"""
    denied=[ROOT.parent,ROOT.parent/'docvortex',ROOT.parent/'metafile-render',Path.home()/'.cargo']
    blocked=' '.join(f'(subpath {json.dumps(str(p.resolve()))})' for p in denied)
    rules=f'(version 1)(allow default)(deny network*)(deny file-read* file-write* {blocked})'
    if programs:
        paths=' '.join(f'(literal {json.dumps(str(p.resolve()),ensure_ascii=False)})' for p in programs)
        rules+=f'(deny process-exec)(allow process-exec {paths})'
    return ['/usr/bin/sandbox-exec','-p',rules]


def validate_guards(cwd,programs):
    """负向对照要求普通文件读取、额外程序执行以及本机网络建连确实被系统拒绝。"""
    env={'PATH':'/nonexistent'}
    probes=[(sandbox(),['/bin/cat',ROOT/'Cargo.toml']),
            (sandbox(programs),['/usr/bin/true']),
            (sandbox(),['/usr/bin/nc','-vz','-w','1','127.0.0.1','1'])]
    for cmd,params in probes:
        r=subprocess.run([*cmd,*params],env=env,cwd=cwd,capture_output=True)
        assert r.returncode!=0 and b'not permitted' in r.stderr,(params,r.returncode,r.stderr)


def run(cwd,binary,worker,*args,expected=0,variables=None,logs=None):
    """在隔离子进程内执行一次转换，严格检查返回码、输出路径与错误通道。"""
    env={'PATH':'/nonexistent','HOME':str(cwd),'TMPDIR':str(cwd),**(variables or {})}
    r=subprocess.run([*sandbox([binary,worker]),binary,*args],cwd=cwd,capture_output=True,env=env)
    assert r.returncode==expected,(args,r.returncode,r.stderr[-1100:])
    if logs is not None:
        logs.extend(r.stderr.decode().splitlines())
    if expected:
        assert not r.stdout and r.stderr
        return r.stderr.decode().strip()
    return r.stdout.decode().strip()
