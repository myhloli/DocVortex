"""单独用解压的 ABI3 wheel 验证三类渲染，禁用用户和环境 site-packages。"""

from pathlib import Path
from hashlib import sha256
import importlib.util
import json
import sys

sys.path.insert(0, str(Path("wheel").resolve()))
assert all(importlib.util.find_spec(s) is None for s in ["PIL", "pyclipper", "docvortex", "numpy"])
from metafile_render import render_metafile, MetafileError


def render():
    """用实际原件调用正式绑定并保存原始 SVG 及返回状态。"""
    rows = json.loads(Path("cases.json").read_bytes())
    summary = []
    for r in rows:
        raw = Path(r["file"]).read_bytes()
        assert sha256(raw).hexdigest() == r["id"]
        try:
            result = render_metafile(raw, output_format="svg", dpi=200, backend=r["backend"])
        except MetafileError as exc:
            assert not r["ok"], (r["id"], str(exc))
            summary.append(dict(id=r["id"], error=type(exc).__name__))
            continue
        assert r["ok"] and r["partial"] == result.partial and [result.width, result.height] == r["size"]
        target = Path("python") / (r["id"] + ".svg")
        target.write_bytes(result.data)
        summary.append(
            dict(
                id=r["id"],
                svg=sha256(result.data).hexdigest(),
                source=result.source_format,
                partial=result.partial,
                mode=result.emfplus_mode,
                size=[result.width, result.height],
            )
        )
    Path("py.json").write_text(json.dumps(summary))


if __name__ == "__main__":
    render()
