"""固定显示公式的实际输入，分别验证源矢量和独立编号放置。"""

from collections import Counter
from hashlib import sha256
from pathlib import Path
import json
import math
import os
import sys
import tempfile
import pytest
from docvortex.render._internal.pdf import formula
from docvortex.render._internal.pdf.formula import DisplayFormulaFlowable as Display, FormulaRenderer

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity, results

OUT = ROOT / "output/display-options"
ROWS = []
RENDER = FormulaRenderer.render
FIT = Display.fit_to_box
SPLIT = formula._display_parts
DISPLAY = FormulaRenderer.display_rows


def vector(v):
    """用实测字形边界记录矢量。位置验证只消费原始尺寸，不复用排版结果。"""
    if v is not None:
        return [v.width, v.height, v.descent, v.axis_height, v.multiline]


def append(op, request, value):
    """将直接尺寸和实际排版调用分开编号。"""
    suite = os.environ["PYTEST_CURRENT_TEST"].rsplit(" (", 1)[0]
    ROWS.append(dict(suite=suite, op=op, request=request, result=value))


def render(self, latex, *, inline, font_size, **kwargs):
    """记录数学表达式，不保存解析树或绘图指令。"""
    v = RENDER(self, latex, inline=inline, font_size=font_size, **kwargs)
    append("vector", dict(source=latex, inline=inline, size=font_size), vector(v))
    return v


def split(mathml, latex, pages):
    """仅采集外部传入的公式和页数，分别核对每段编号、行内容与嵌套表。"""
    parts = SPLIT(mathml, latex, pages)
    if len(parts) > 1:
        groups = []
        for part in parts:
            tables = part.findall(".//{*}mtable")
            groups.append(
                dict(
                    tables=len(tables),
                    labels=[x.text for x in part.iter() if x.tag.endswith("}mtext")],
                    rows=["".join(x.itertext()) for x in tables[0].findall("./{*}mtr")],
                )
            )
        append("split", dict(source=latex, pages=pages), groups)
    return parts


def display(self, latex, vector_in, *, font_size, page_height):
    """记录实际分页后的度量。单字重音等情形的初次试排并非最终呈现。"""
    parts = DISPLAY(self, latex, vector_in, font_size=font_size, page_height=page_height)
    append("display", dict(source=latex, size=font_size, height=page_height), [vector(v) for v in parts])
    return parts


def fit(self, width, *, font_size, max_height=None):
    """保留各次试排的宽高、字号和外部限制。"""
    q = dict(
        main=vector(self.formula),
        tag=vector(self.tag),
        width=width,
        size=font_size,
        original=self.font_size,
        height=max_height,
    )
    FIT(self, width, font_size=font_size, max_height=max_height)
    append(
        "fit",
        q,
        dict(
            width=self.width,
            height=self.height,
            main=self.formula_rect,
            tag=self.tag_rect,
            sizes=[self.effective_font_size, self.effective_tag_font_size],
        ),
    )


def main():
    """使用固定源码的整文件测试，全部成功后保留逐项预期及来源。"""
    identity()
    OUT.mkdir(parents=True, exist_ok=True)
    dst = Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    Display.fit_to_box = fit
    formula._display_parts = split
    FormulaRenderer.display_rows = display
    FormulaRenderer.render = render
    code = pytest.main(
        [
            "-q",
            "--tb=short",
            "-p",
            "no:cacheprovider",
            "--junitxml",
            str(dst / "tests.xml"),
            "--basetemp",
            str(dst / "tmp"),
            "tests/unittest/test_pdf_formula_layout.py",
        ]
    )
    info = results(dst / "tests.xml")
    payload = json.dumps(ROWS, ensure_ascii=False, allow_nan=False, indent=1).encode()
    info.update(
        code=code,
        sha256=sha256(payload).hexdigest(),
        calls=Counter(r["op"] for r in ROWS),
        observed=len(set(r["suite"] for r in ROWS)),
    )
    print(info["totals"], info["calls"], info["observed"])
    assert info["totals"] == {"passed": 32} and info["observed"] == 32
    assert info["calls"] == {"fit": 28, "vector": 23, "split": 2, "display": 2}
    identity()
    if code:
        raise SystemExit(code)
    (OUT / "report.json").write_text(json.dumps(info, indent=1))
    (OUT / "index.json").write_bytes(payload)


def matches(expected, actual, tolerance):
    """数值按同一单位比较，布尔、标签、顺序、可选字段和页内行边界逐一核实。"""
    if type(expected) in (float, int):
        return type(actual) in (float, int) and math.isfinite(actual) and abs(expected - actual) <= tolerance
    if type(expected) is not type(actual):
        return False
    if isinstance(expected, dict):
        return expected.keys() == actual.keys() and all(
            matches(value, actual[k], tolerance) for k, value in expected.items()
        )
    if isinstance(expected, list):
        return len(expected) == len(actual) and all(matches(x, y, tolerance) for x, y in zip(expected, actual))
    return expected == actual


def check():
    """逐项核对真实输入重放和最终呈现，单独记录原版重音试排后才纠正的尺寸。"""
    identity()
    report = json.loads((OUT / "report.json").read_bytes())
    incoming = (OUT / "index.json").read_bytes()
    computed = (OUT / "rust.json").read_bytes()
    assert report["sha256"] == sha256(incoming).hexdigest()
    cases = json.loads(incoming)
    rendered = json.loads(computed)
    assert len(cases) == len(rendered) == 55 and report["code"] == 0
    corrected = []
    differences = []
    for i, (case, actual) in enumerate(zip(cases, rendered, strict=True)):
        op = case["op"]
        expected = case["result"]
        tolerance = {"fit": 1e-8, "split": 0.0, "vector": 0.0010001, "display": 0.0010001}[op]
        if matches(expected, actual, tolerance):
            continue
        q = case["request"]
        if (
            op == "vector"
            and not q["inline"]
            and q["source"] == r"\left(\sqrt{\bar{x}\bar{y}}\right)"
            and expected[1] > 3900
            and 10 < actual[1] < 55
        ):
            ((j, r),) = [
                (j, r)
                for j, r in enumerate(cases)
                if r["op"] == "display"
                and r["suite"] == case["suite"]
                and r["request"]["source"] == q["source"]
                and r["request"]["size"] == q["size"]
            ]
            if matches(r["result"], [actual], tolerance) and matches(rendered[j], [actual], tolerance):
                corrected.append(dict(original=i, final=j, source=q["source"], trial=expected, output=actual))
                continue
        differences.append(dict(index=i, suite=case["suite"], expected=expected, actual=actual))
    report.update(rust_sha256=sha256(computed).hexdigest(), corrected=corrected, differences=differences)
    (OUT / "report.json").write_text(json.dumps(report, ensure_ascii=False, indent=1))
    print(
        report["observed"],
        "tests,",
        len(cases),
        "calls,",
        len(corrected),
        "direct final dimensions,",
        len(differences),
        "differences",
    )
    assert not differences, differences[:1]
    identity()


if __name__ == "__main__":
    if sys.argv[1:] == ["--check"]:
        check()
    else:
        assert not sys.argv[1:]
        main()
