"""用固定的旧 SDK 读取 Rust 写出的两个版本，比较协议、实际字节和再次导出。"""

import hashlib
import json
from pathlib import Path
import sys

import docvortex as dv

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "output/roundtrip"
BASE = ROOT / "output/oracle/reference"


def check(path, key, reference):
    """严格校验诊断、模型、语义和所有素材，确保旧端可继续使用。"""
    restored = dv.load_bundle(path)
    assert restored.diagnostics == reference.diagnostics, key
    assert restored.model_json == reference.model_json, key
    assert restored.middle_json == reference.middle_json, key
    assert dict(restored.assets) == dict(reference.assets), key
    artifact = dv.render_artifact(restored.middle_json, "markdown", assets=restored.assets)
    old_file = BASE / key / "out.md"
    if old_file.is_file():
        assert artifact.content == old_file.read_bytes(), key
    return hashlib.sha256(artifact.content).hexdigest()


def main():
    """独立校验旧 SDK 的真实导入位置与包数量，保存再次渲染摘要。"""
    assert dv.__version__ == "0.11.2" and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    report = json.loads((OUTPUT / "report.json").read_text())
    assert len(report["verified"]) == 104
    result = {}
    for row in report["verified"]:
        key = row["key"]
        ref = dv.load_bundle(BASE / key / "bundle")
        hashes = [check(OUTPUT / key / mode, key, ref) for mode in ("saved", "raw")]
        assert hashes[0] == hashes[1], key
        result[key] = hashes[0]
    (OUTPUT / "readback.json").write_text(json.dumps(result, indent=2) + "\n")
    print(f"v{dv.__version__} verified {2*len(result)} Rust bundles, including Markdown re-export")


if __name__ == "__main__":
    main()
