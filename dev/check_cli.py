"""仅作验收驱动，在独立临时目录执行 CLI，退出之前用旧 SDK 回读新产物。"""
from pathlib import Path
import hashlib
import json
import shutil
import subprocess
from tempfile import TemporaryDirectory

import docvortex as baseline

root=Path(__file__).resolve().parents[1]
runtime=root/"output/runtime"
inputs=root/"output/oracle/inputs"
reference=root/"output/oracle/reference"
render=root/"output/render"
formats={"markdown":"md","html":"html","structured_content":"json"}


def sha(data):
    """为每个验收产物保留真实内容摘要。"""
    return hashlib.sha256(data).hexdigest()


def main():
    """不提供 PATH、环境变量和工作区路径，分别比对原始转换、新旧 Bundle 导出及冲突策略。"""
    rows=[]
    with TemporaryDirectory(prefix="docvortex-m2-") as scratch:
        workspace=Path(scratch)
        install=workspace/"离线 程序"
        binary=install/"bin/docvortex-rs"
        binary.parent.mkdir(parents=True)
        shutil.copy2(root/"target/debug/docvortex-rs",binary)
        for name in ("lib","resources"):
            shutil.copytree(runtime/name,install/name)

        def invoke(*args,expected=0):
            """只给子进程一个不存在的工具路径，独立捕获返回码和输出。"""
            completed=subprocess.run([binary,*args],cwd=workspace,env={"PATH":"/nonexistent"},capture_output=True)
            assert completed.returncode==expected,(args,completed.stderr)
            if expected:
                assert not completed.stdout and completed.stderr
                return completed.stderr.decode().strip()
            return Path(completed.stdout.decode().strip())

        version=subprocess.check_output([binary,"--version"],cwd=workspace,env={"PATH":"/nonexistent"}).decode().strip().split()[-1]
        for suffix in ("csv","tsv"):
            name=f"named-{suffix}-{suffix}"
            src=workspace/f"表格 输入.{suffix}"
            shutil.copy2(inputs/f"{name}.{suffix}",src)
            direct={}
            for fmt,ext in formats.items():
                path=invoke("convert",src,"-o",f"direct-{suffix}.{ext}","--format",fmt)
                direct[fmt]=path.read_bytes()
                expected=(render/name/("default."+ext)).read_bytes()
                if ext=="json":
                    record=json.loads(expected)
                    assert record["metadata"]["producer"]["version"]=="0.11.2"
                    record["metadata"]["producer"]["version"]=version
                    expected=json.dumps(record,indent=2,ensure_ascii=False).encode()
                assert direct[fmt]==expected,(name,fmt)
            manifest=invoke("bundle",src,"-o",f"new-{suffix}.bundle")
            src.unlink()
            assert not src.exists()
            old=baseline.load_bundle(manifest.parent)
            assert old.model_json is not None
            for fmt,ext in formats.items():
                path=invoke("export",manifest,"-o",f"without-source-{suffix}.{ext}","--format",fmt)
                old_output=baseline.render_artifact(old.middle_json,fmt,assets=old.assets)
                assert direct[fmt]==path.read_bytes()==old_output.content
                stamp=path.stat().st_mtime_ns
                invoke("export",manifest.parent,"-o",path,"--format",fmt)
                assert path.stat().st_mtime_ns==stamp
                path.write_bytes(b"local changes")
                invoke("export",manifest.parent,"-o",path,"--format",fmt,expected=1)
                assert path.read_bytes()==b"local changes"
                invoke("export",manifest.parent,"-o",path,"--format",fmt,"--overwrite")
                assert path.read_bytes()==direct[fmt]
                rows.append(dict(case=name,format=fmt,source_removed=True,legacy_read=True,sha256=sha(direct[fmt])))
        for name in ("named-docx-docx","named-pdf-pdf","named-epub-epub","named-pptx-pptx","matrix-tex"):
            local=workspace/name
            shutil.copytree(reference/name/"bundle",local)
            info=json.loads((render/name/"manifest.json").read_bytes())
            for fmt,ext in formats.items():
                path=invoke("export",local,"-o",f"legacy-{name}-{ext}/body.{ext}","--format",fmt)
                row=info["default."+ext]
                assert row["sha256"]==sha(path.read_bytes())
                actual={p.relative_to(path.parent).as_posix():sha(p.read_bytes()) for p in path.parent.rglob("*") if p.is_file() and p!=path}
                assert row["assets"]==actual
                rows.append(dict(case=name,format=fmt,legacy_input=True,sha256=row["sha256"],assets=len(actual)))
        deps=subprocess.check_output(["otool","-L",binary]).decode()
        assert "python" not in deps.lower() and "libpyo3" not in deps.lower()
    report=dict(cases=rows,outputs=len(rows),binary_sha256=sha((root/"target/debug/docvortex-rs").read_bytes()),dependencies=deps.splitlines()[1:])
    (root/"output/cli-report.json").write_text(json.dumps(report,indent=2,ensure_ascii=False))
    print(len(rows),"CLI conversions and bundle exports passed")


if __name__=="__main__":
    main()
