"""构建 wheel 时准备已锁定的原生文件，用户安装和调用时不联网。"""

from __future__ import annotations

import gzip
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCES = ROOT / "crates/docvortex-core/src/runtime.json"


def verify(data: bytes, expected: str) -> bytes:
    """拒绝与源码中登记的原生包或动态库摘要不符的文件。"""
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f"Unexpected runtime artifact, expected SHA256 {expected}")
    return data


def fetch(spec: dict) -> Path:
    """按摘要缓存构建材料，下载失败时不留下可命中的半成品。"""
    if "file" in spec:
        path = ROOT / spec["file"]
    else:
        path = ROOT / "output" / "downloads" / spec["sha256"]
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists():
            with tempfile.TemporaryDirectory(dir=path.parent) as temp:
                tmp = Path(temp) / "download"
                with urllib.request.urlopen(spec["url"], timeout=120) as response, tmp.open("wb") as stream:
                    shutil.copyfileobj(response, stream)
                verify(tmp.read_bytes(), spec["sha256"])
                tmp.replace(path)
    verify(path.read_bytes(), spec["sha256"])
    return path


def extract(spec: dict, output: Path, licenses: Path) -> None:
    """只读取已固定的原生库和授权文件，不安装上游 Python 包或解压可执行脚本。"""
    archive = fetch(spec)
    licenses.mkdir(parents=True, exist_ok=True)
    if "file" in spec:
        data = gzip.decompress(archive.read_bytes())
        for name in ("LICENSE", "ThirdPartyNotices.txt"):
            shutil.copy2(archive.parent / name, licenses)
    elif zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as z:
            data = z.read(spec["member"])
            for name in z.namelist():
                if name.endswith("/"):
                    continue
                if "/licenses/" in name:
                    target = licenses / name.split("/licenses/", 1)[1]
                elif Path(name).name in {"LICENSE", "ThirdPartyNotices.txt"}:
                    target = licenses / Path(name).name
                else:
                    continue
                target.resolve().relative_to(licenses.resolve())
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(z.read(name))
    else:
        with tarfile.open(archive, "r:gz") as tar:
            data = tar.extractfile(spec["member"]).read()
            prefix = spec["member"].split("/")[0]
            for name in ("LICENSE", "ThirdPartyNotices.txt"):
                (licenses / name).write_bytes(tar.extractfile(f"{prefix}/{name}").read())
    output.write_bytes(verify(data, spec["digest"]))
    output.chmod(0o755)


def assemble(destination: Path) -> None:
    """仅打包独立 PDF 工作进程，CLI 与 Python API 共用原生扩展。"""
    system = {"darwin": "macos", "win32": "windows", "linux": "linux"}[sys.platform]
    machine = platform.machine().lower()
    arch = {"arm64": "aarch64", "amd64": "x86_64"}.get(machine, machine)
    platform_key = f"{system}-{arch}"
    sources = json.loads(SOURCES.read_text(encoding="utf-8"))[platform_key]
    suffix = {"macos": ".dylib", "linux": ".so", "windows": ".dll"}[system]
    prefix = "" if system == "windows" else "lib"
    ext = ".exe" if system == "windows" else ""
    # 旧版构建目录会残留独立 CLI 和已嵌入的字体，组装前重建本次生成的运行目录。
    if destination.exists():
        shutil.rmtree(destination)
    for part in ("bin", "lib"):
        (destination / part).mkdir(parents=True, exist_ok=True)
    for name, spec in sources.items():
        extract(spec, destination / "lib" / f"{prefix}{name}{suffix}", destination / "licenses" / name)
    # 仅 PDFium 的中文字体提供器仍需从磁盘读取字库、清单和声明。
    for folder in ("resources/fonts", "licenses"):
        shutil.copytree(ROOT / folder, destination / folder, dirs_exist_ok=True, ignore=shutil.ignore_patterns(".DS_Store"))
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "--bin", "docvortex-pdf-worker"],
        env=dict(os.environ, CARGO_PROFILE_RELEASE_STRIP="symbols"),
        cwd=ROOT,
        check=True,
    )
    # 所有依赖就绪后，按目标平台从两个锁文件生成随包清单。
    import runpy

    # 根工作区的 metadata 也会枚举未参与产品构建的成员和测试依赖。
    subprocess.run(["cargo", "fetch", "--locked"], cwd=ROOT, check=True)
    manifest = "rust/docvortex-python/Cargo.toml"
    subprocess.run(["cargo", "fetch", "--locked", "--manifest-path", manifest], cwd=ROOT, check=True)
    host = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
    triple = os.environ.get("CARGO_BUILD_TARGET") or host
    runpy.run_path(str(ROOT / "dev/notices.py"))["notices"](destination / "licenses", target=triple, wheel=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    if os.environ.get("CARGO_BUILD_TARGET"):
        target /= os.environ["CARGO_BUILD_TARGET"]
    worker = "docvortex-pdf-worker" + ext
    shutil.copy2(target / "release" / worker, destination / "bin" / worker)
