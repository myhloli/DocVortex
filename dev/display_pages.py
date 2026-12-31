"""以长公式独立验证 SDK 解析和渲染，逐页核对隐式编号与手写编号的实际画面。"""

from dataclasses import asdict
from hashlib import sha256
from pathlib import Path
import json
import subprocess
import sys

from loguru import logger
from PIL import Image, ImageChops
from pypdf import PdfReader
import docvortex as dv

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import ROOT, identity

P = ROOT / "output/display-options/papers"
NAMES = [
    "align",
    "align-star",
    "explicit",
    "tagged",
    "mixed",
    "mixed-explicit",
    "gather",
    "gather-star",
    "gather-varied",
    "eqnarray",
]


def source(name):
    """相同行的跨页文档能直接暴露行号重新起算。混合样本在分页处加入二行矩阵及无编号行。"""
    if name.startswith("gather"):
        env = "gather*" if name.endswith("-star") else "gather"
    elif name == "eqnarray":
        env = "eqnarray"
    else:
        env = "align*" if name.endswith(("explicit", "star")) else "align"
    n = 0
    rows = []
    for i in range(1, 73):
        if name.startswith("gather"):
            term = r"x=\frac{1}{2}"
            if name == "gather-varied" and i % 3 == 0:
                term = r"y_{i}=x+1"
        elif name == "eqnarray":
            term = r"x&=&\frac{1}{2}"
        else:
            term = r"x&=\frac{1}{2}"
            if name.startswith("mixed") and i in (23, 25, 48):
                term = r"b&=\begin{matrix}1\\2\end{matrix}"
            if name.startswith("mixed") and i % 8 == 0:
                if name == "mixed":
                    term += r"\nonumber"
            else:
                n += 1
                if name.endswith("explicit"):
                    term += rf"\tag{{{n}}}"
            if name == "tagged" and i in (2, 25, 49):
                term += r"\tag{A.1}"
                if i == 2:
                    term += r"\notag"
        rows.append(term)
    return r"\begin{" + env + "}" + r"\\".join(rows) + r"\end{" + env + "} After."


def capture():
    """保存逐段正文、PDF 和原版诊断。每次复跑都重新生成参照。"""
    P.mkdir(exist_ok=True, parents=True)
    expected = {}
    for name in NAMES:
        blob = source(name).encode()
        (P / f"{name}.tex").write_bytes(blob)
        parsed = dv.parse(blob, file_suffix="tex")
        obj = dv.render_artifact(parsed.middle_json, "pdf")
        middle = parsed.middle_json.to_dict()
        (P / f"{name}.base.pdf").write_bytes(obj.content)
        expected[name] = dict(
            diagnostics=[asdict(x) for x in obj.diagnostics],
            pages=middle["pages"],
            full=parsed.middle_json.to_dict(skip_defaults=False)["pages"],
        )
    (P / "base.json").write_text(json.dumps(expected, ensure_ascii=False, indent=1))
    (P / "names.json").write_text(json.dumps(NAMES))


def readback(name, kind):
    """独立读取分页、正文和向量渲染结果，拒绝被裁切的后续正文与位图回退。"""
    file = P / f"{name}.{kind}.pdf"
    reader = PdfReader(file)
    pages = reader.pages
    assert len(pages) >= 2 and "After." in pages[-1].extract_text(), name
    assert all(not page.images and "After." not in page.extract_text() for page in pages[:-1])
    prefix = P / f"{name}.{kind}"
    subprocess.run(["pdftoppm", "-r", "96", "-png", str(file), str(prefix)], check=True)
    records = []
    for i, page in enumerate(pages, 1):
        with Image.open(f"{prefix}-{i}.png") as img:
            assert img.convert("L").getextrema()[0] < 160
            rgb = sha256(img.convert("RGB").tobytes()).hexdigest()
        records.append(dict(rgb=rgb, text=page.extract_text().strip(), box=list(map(float, page.mediabox))))
    return records


def compare_pixels(name, index):
    """对独立光栅化的两幅成品页逐通道记差，保存像素总量和原始摘要。"""
    with Image.open(P / f"{name}.base-{index}.png") as a, Image.open(P / f"{name}.rust-{index}.png") as b:
        assert a.size == b.size
        delta = ImageChops.difference(a, b)
        count = 0
        total = 0
        for channel in delta.split():
            hist = channel.histogram()
            count += sum(hist[1:])
            total += sum(i * x for i, x in enumerate(hist))
        return dict(channels=count, absolute=total)


def check():
    """精确比对两种协议、诊断和逐页正文。自动编号与行内标签分开核对各自的原版画面。"""
    report = {}
    old, new = [json.loads((P / f"{kind}.json").read_bytes()) for kind in ("base", "rust")]
    assert sorted(old) == sorted(new) == sorted(NAMES)
    errors = []
    for name in NAMES:
        if old[name] != new[name]:
            errors.append(
                (
                    name,
                    [
                        (k, str(old[name][k])[:150], str(new[name][k])[:150])
                        for k in old[name]
                        if old[name][k] != new[name][k]
                    ],
                )
            )
        x, y = [readback(name, kind) for kind in ("base", "rust")]
        assert len(x) == len(y), name
        for a, b in zip(x, y, strict=True):
            assert (
                a["text"] == b["text"]
                and max(abs(left - right) for left, right in zip(a["box"], b["box"], strict=True)) <= 0.001
            )
        report[name] = dict(base=x, rust=y, pixels=[compare_pixels(name, i + 1) for i in range(len(x))])
    for a, b in [("align", "explicit"), ("mixed", "mixed-explicit")]:
        assert len(report[a]["rust"]) == 3
        for side in ("base", "rust"):
            assert report[a][side][0]["rgb"] != report[b][side][0]["rgb"]
        assert report[a]["rust"][0]["rgb"] != report[a]["rust"][1]["rgb"]
    (P / "report.json").write_text(
        json.dumps(dict(documents=report, differences=errors), ensure_ascii=False, indent=1)
    )
    print(
        len(report),
        "documents",
        sum(len(v["rust"]) for v in report.values()),
        "pages,",
        len(errors),
        "differences",
    )
    assert not errors, errors
    ledger = ROOT / "migration/display-macos-arm64.json"
    assert ledger.is_file(), "请核实原版和本次长公式成品页的实际像素差异"
    approved = json.loads(ledger.read_bytes())
    assert set(approved) == set(report)
    for name, pair in report.items():
        row = approved[name]
        key = sha256(json.dumps(pair, sort_keys=True).encode()).hexdigest()
        assert row["decision"] and key == row["sha256"], name


if __name__ == "__main__":
    identity()
    logger.remove()
    if sys.argv[1:] == ["--check"]:
        check()
    else:
        assert not sys.argv[1:]
        capture()
    identity()
