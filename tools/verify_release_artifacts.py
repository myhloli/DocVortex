"""验证版本、平台、原生库、协议文件与 wheel 的真实内容。"""

import ast
import hashlib
import json
import re
import sys
import tomllib
import zipfile
from email.parser import BytesParser
from pathlib import Path

from packaging.requirements import Requirement
from packaging.specifiers import SpecifierSet
from packaging.utils import parse_wheel_filename

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {
    "macos-aarch64": "macosx_14_0_arm64",
    "linux-x86_64": "manylinux_2_28_x86_64",
    "linux-aarch64": "manylinux_2_28_aarch64",
    "windows-x86_64": "win_amd64",
    "windows-aarch64": "win_arm64",
}
SOURCES = json.loads((ROOT / "crates/docvortex-core/src/runtime.json").read_bytes())


def version():
    """核对 Python 包、绑定和 SDK 三处独立声明。"""
    text = (ROOT / "src/docvortex/version.py").read_text(encoding="utf-8")
    value = ast.literal_eval(ast.parse(text).body[0].value)
    assert re.fullmatch(r"\d+\.\d+\.\d+", value)
    for path, section in (("Cargo.toml", "workspace"), ("rust/docvortex-python/Cargo.toml", "package")):
        manifest = tomllib.loads((ROOT / path).read_text(encoding="utf-8"))
        assert (manifest[section]["package"] if section == "workspace" else manifest[section])["version"] == value
    return value


def verify(path):
    """有效载荷应来自当前源码和同一平台，禁止无意间把旧缓存或其他平台的运行库带进包。"""
    name, ver, _, tags = parse_wheel_filename(path.name)
    assert name == "docvortex" and str(ver) == version()
    assert all(tag.interpreter == "cp311" and tag.abi == "abi3" for tag in tags)
    platforms = {tag.platform for tag in tags}
    (target,) = [key for key, value in TARGETS.items() if value in platforms]
    assert path.stat().st_size < 100 * 1024 * 1024
    with zipfile.ZipFile(path) as archive:
        files = archive.namelist()
        assert len(files) == len(set(files)) and archive.testzip() is None
        msg = BytesParser().parsebytes(archive.read(f"docvortex-{ver}.dist-info/METADATA"))
        assert msg["Name"].lower() == name and msg["Version"] == str(ver)
        assert SpecifierSet(msg["Requires-Python"]) == SpecifierSet(">=3.11,<3.16")
        deps = [Requirement(value) for value in msg.get_all("Requires-Dist", [])]
        assert {dep.name.lower() for dep in deps if dep.marker is None} == {"beautifulsoup4", "pydantic", "pillow", "numpy"}
        assert not {dep.name.lower() for dep in deps} & {"onnxruntime", "magika", "pypdfium2", "metafile-render"}
        for source in (ROOT / "src/docvortex").rglob("*.py"):
            relative = source.relative_to(ROOT / "src").as_posix()
            assert archive.read(relative).replace(b"\r\n", b"\n") == source.read_bytes().replace(b"\r\n", b"\n"), relative
        win = target.startswith("windows")
        runtime = "docvortex/_runtime/"
        assert ("docvortex/_native.pyd" if win else "docvortex/_native.abi3.so") in files
        # 仅 PDF 工作进程需要独立执行，CLI 不应再次打包完整引擎。
        worker = runtime + "bin/docvortex-pdf-worker" + (".exe" if win else "")
        assert {f for f in files if f.startswith(runtime + "bin/") and not f.endswith("/")} == {worker}
        assert win or (archive.getinfo(worker).external_attr >> 16) & 0o111
        resources = {f for f in files if f.startswith(runtime + "resources/") and not f.endswith("/")}
        assert resources == {
            runtime + "resources/fonts/" + name for name in ("DroidSansFallbackFull.ttf", "manifest.json", "NOTICE")
        }
        for f in resources:
            assert archive.read(f) == (ROOT / f.removeprefix(runtime)).read_bytes(), f
        suffix = ".dll" if win else (".so" if target.startswith("linux") else ".dylib")
        for key, spec in SOURCES[target].items():
            lib = runtime + "lib/" + ("" if win else "lib") + key + suffix
            assert hashlib.sha256(archive.read(lib)).hexdigest() == spec["digest"], lib
            assert any(f.startswith(runtime + "licenses/" + key + "/") for f in files), key
        report = json.loads(archive.read(runtime + "licenses/crates.json"))
        assert {"magika", "pyo3", "metafile-render"} <= {p["name"] for p in report["third_party"]}
    print(path.name, hashlib.sha256(path.read_bytes()).hexdigest())
    return target


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    wheels = list(directory.glob("*.whl"))
    assert wheels and all(f.suffix == ".whl" for f in directory.iterdir())
    actual = [verify(path) for path in wheels]
    if sys.argv[2] == "--single":
        assert len(actual) == 1
    else:
        assert sys.argv[2] == "v" + version() and sorted(actual) == sorted(TARGETS)
