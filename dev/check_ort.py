"""在没有 PATH 和遥测环境变量的独立产品进程中检查分类结果和正常退出。"""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[1]
runtime = root / "output/runtime"
lib = runtime / "lib/libonnxruntime.dylib"
release = root / "target/release"
env = {"PATH": "/nonexistent", "DOCVORTEX_RUNTIME_DIR": str(runtime)}
checksum = root / "crates/docvortex-common/src/ort.sha256"


def check_lib():
    """核对运行库指纹、系统链接、原生签名和已知 1DS 实现的痕迹。"""
    raw = lib.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    assert digest == checksum.read_text().strip()
    subprocess.run(["codesign", "--verify", "--strict", lib], check=True)
    assert subprocess.check_output(["lipo", "-archs", lib], text=True).strip() == "arm64"
    linked = subprocess.check_output(["otool", "-L", lib], text=True).splitlines()[1:]
    assert linked[0].strip().startswith("@rpath/libonnxruntime.1.dylib ")
    assert all(s.strip().startswith(("/usr/lib/", "/System/Library/")) for s in linked[1:]), linked
    for token in (b"HttpClientManager", b"Microsoft::Applications::Events", b"cpp_client_telemetry",
                  b"events.data.microsoft.com", b"/Users/", b"/Volumes/"):
        assert token not in raw, token
    print("ONNX Runtime 1.30.0 arm64", digest, *linked, sep="\n", flush=True)


def check_predictions():
    """同时核实路径、字节、代码和极短输入的分类，不能因加载失败而全部退化为纯文本。"""
    for name, args in [("magika", sorted((root / "output/oracle/inputs").iterdir())), ("code", [])]:
        expected = subprocess.check_output([sys.executable, "-IB", root / "dev/check_native.py", name])
        actual = subprocess.check_output([release / f"examples/check_{name}", *args], cwd="/", env=env)
        assert actual == expected and actual, name
        print(name, len(actual.splitlines()), flush=True)


def check_batches(rounds):
    """每批从打开原件开始，等进程结束后再独立核对全部结果和素材。"""
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=root))
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "docvortex")
    assert rounds > 0
    for i in range(rounds):
        with tempfile.TemporaryDirectory(dir=root / "output", prefix="exit-") as work:
            out = Path(work) / "parse"
            subprocess.run([release / "examples/replay", "--mode", "parse", "--suffix", "pdf", "--output", out],
                           cwd=root, env=env, check=True, stdout=subprocess.DEVNULL)
            summary = json.loads((out / "summary.json").read_bytes())
            assert summary["count"] == 34 and summary["assets"] == 354 and not summary["mismatches"]
            report = Path(work) / "report.json"
            subprocess.run([release / "xtask", "compare", root / "output/oracle/reference", out,
                            "--rust-version", version, "--report", report,
                            *[a for key in summary["cases"] for a in ("--case", key)]],
                           cwd=root, env=env, check=True, stdout=subprocess.DEVNULL)
            results = json.loads(report.read_bytes())
            assert results["total"] == results["matched"] == 34
            print(f"exit 0, round {i+1}/{rounds}, 34/34 cases, 354 assets", flush=True)


if __name__ == "__main__":
    check_lib()
    check_predictions()
    check_batches(int(sys.argv[1]) if len(sys.argv) > 1 else 20)
