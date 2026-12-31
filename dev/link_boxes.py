"""逐对回读真实 PDF 的链接热区及正文，覆盖相邻链接、空白和跨字体文本。"""

from pathlib import Path
from itertools import product
from io import BytesIO
import json
import subprocess
import sys

import docvortex as dv
from docvortex.schema import MiddleJson
from loguru import logger
from pypdf import PdfReader

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import identity
from pdf_readback import links
from oracle import digest, dump

ROOT = Path(__file__).resolve().parents[1]
BASE = ROOT / "output/link-boxes"
PROGRAM = ROOT / "target/release/examples/check_semantics"


def model(spans):
    """只提供原始语义，不给写入器块坐标或参考产物。"""
    return MiddleJson.model_validate(
        dict(
            metadata=dict(file_suffix="html", producer=dict(name="docvortex", version="0.11.2")),
            pages=[dict(page_idx=0, blocks=[dict(index=0, type="text", content=spans)])],
            is_full_document=True,
            schema="docvortex.middle",
            schema_version="2.1",
        )
    )


def render(m):
    """在无外部程序搜索路径的独立进程里走 Rust 校验与渲染。"""
    q = dict(
        op="render", middle=m.to_dict(), full=m.to_dict(skip_defaults=False), format="pdf", layout="auto"
    )
    return subprocess.check_output(
        [PROGRAM], env=dict(PATH="/nonexistent"), input=json.dumps(q).encode(), cwd="/"
    )


def samples():
    """同一链接内跨字形、相邻同目标及不同链接边界分开比较。"""
    for first, tail, second in product(
        ("Go", "⌘ Sign", "标识", "出发 Go"),
        ("", " ", "  ", "\t", "\u00a0"),
        ("url", "text", "next", "end", "same", "style"),
    ):
        spans = [
            dict(
                type="hyperlink",
                url="https://example.org/a",
                content=[dict(type="text", content=first + tail)],
            )
        ]
        if second in ("url", "same"):
            spans.append(
                dict(
                    type="hyperlink",
                    url="https://example.org/" + ("b" if second == "url" else "a"),
                    content=[dict(type="text", content="Next")],
                )
            )
        if second == "text":
            spans.append(dict(type="text", content="Next"))
        if second == "next":
            spans.append(dict(type="text", content=" Next"))
        if second == "style":
            spans[0]["content"].append(dict(type="text", content="Next", styles=["bold"]))
        yield (first, tail, second), model(spans)


def inspect(data):
    """按页读取所有链接与文本，避免跳过正文或漏掉第二个链接。"""
    doc = PdfReader(BytesIO(data), strict=True)
    assert len(doc.pages) == 1
    page = doc.pages[0]
    return links(page, {}), page.extract_text()


def compare(key, left, right):
    """目标与数量必须一致。坐标仅容忍参照端在小数点后四位的打印舍入。"""
    a, x = inspect(left)
    b, y = inspect(right)
    assert a and [t[0] for t in a] == [t[0] for t in b], key
    delta = max(abs(u - v) for p, q in zip(a, b, strict=True) for u, v in zip(p[1], q[1], strict=True))
    assert delta < 0.0001, (key, a, b)
    if x != y:
        # ReportLab 在混排段把制表符绘制成 ZapfDingbats 方块，Rust 保留源制表符。
        first, tail, _ = key
        assert tail == "\t" and first in ("标识", "出发 Go") and x.startswith(first + "■")
        assert y in (x.replace("■", "\t"), x.replace("■", "\t ")), (key, x, y)
    return dict(key=key, targets=len(a), delta=delta, source=x, rust=y, sha=[digest(left), digest(right)])


def main():
    """重新生成两侧 PDF，保存可回查的原件以及逐例误差。"""
    identity()
    logger.remove()
    BASE.mkdir(parents=True, exist_ok=True)
    rows = []
    for i, (key, m) in enumerate(samples()):
        left = dv.render_artifact(m, "pdf").content
        right = render(m)
        for suffix, data in (("source", left), ("rust", right)):
            (BASE / f"{i}-{suffix}.pdf").write_bytes(data)
        rows.append(compare(key, left, right))
    dump(BASE / "cases.json", rows)
    result = dict(
        count=len(rows),
        targets=sum(r["targets"] for r in rows),
        max_pt=max(r["delta"] for r in rows),
        tabs=sum(r["source"] != r["rust"] for r in rows),
        cases=digest((BASE / "cases.json").read_bytes()),
        program=digest(PROGRAM.read_bytes()),
    )
    assert result["count"] == 120 and result["tabs"] == 12
    dump(BASE / "report.json", result)
    print(result)
    identity()


if __name__ == "__main__":
    main()
