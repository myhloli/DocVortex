"""从原始分页用例捕获显式行、默认表格边距、标题和页底余量，逐页复读两端 PDF。"""

from hashlib import sha256
from concurrent.futures import ThreadPoolExecutor
from itertools import chain
from docvortex.schema import MiddleJson, PageInfo, TableBlock, Producer
from docvortex import render_artifact
from PIL import Image
import subprocess
from pathlib import Path
import json
import os
import re
import sys
import tempfile
import pytest
from pypdf import PdfReader

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity, results

OUT = ROOT / "output/flow-pages"
ROWS = []


def collect(value):
    """只提取传给分页器的明文标识、显式换行和表格参数，不读取排版后的尺寸。"""
    if hasattr(value, "_cellvalues"):
        matrix = value._cellvalues
        spans = {}
        for op, (c, r), (last, end) in value._spanCmds:
            assert op == "SPAN" and c == last and r < end
            spans[r, c] = end - r + 1
        rows = []
        for i, row in enumerate(matrix):
            cells = []
            for j, item in enumerate(row):
                if any((k, j) in spans and i < k + spans[k, j] for k in range(i)):
                    assert item == ""
                    continue
                v = item.text if item else ""
                assert re.fullmatch(r"(?:\w+|<br/>)*", v)
                cells.append(f'<td rowspan="{spans.get((i, j), 1)}">{v}</td>')
            rows.append("<tr>" + "".join(cells) + "</tr>")
        style = value._cellStyles[0][0]
        assert not value._linecmds and not value._bkgrndcmds
        assert all(s.valign == "BOTTOM" and s.leading == 12 for row in value._cellStyles for s in row)
        pad = [style.leftPadding, style.topPadding]
        assert all(
            [s.rightPadding, s.bottomPadding] == pad == [s.leftPadding, s.topPadding]
            for row in value._cellStyles
            for s in row
        )
        return dict(
            kind="table",
            html="<table>" + "".join(rows) + "</table>",
            widths=value._argW,
            pad=pad,
            repeat=value.repeatRows,
        )
    assert re.fullmatch(r"(?:\w+|<br/>)*", value.text)
    return dict(kind=value.style.name, text=value.text.replace("<br/>", "\n"))


def pytest_collection_modifyitems(items):
    """在原单测的输入边界取样，保留原有断言与调用。"""
    module = items[0].module
    protect = module._protect
    story = module._story_pdf
    pending = []

    def record(content, *, table=False):
        """在保护器合并前记录元素顺序与样式。"""
        blocks = [collect(v) for v in content]
        group = protect(content, table=table)
        pending.append((blocks, table, len(group)))
        return group

    def draw(items):
        """单独读取首段前留白，保存原版 PDF 供页归属复验。"""
        blocks, table, n = pending.pop()
        prefix = items[:-n]
        space = 0
        if prefix and isinstance(prefix[0], module.Spacer):
            space = prefix[0].height
            prefix = prefix[1:]
        request = dict(space=space, heading=[collect(v) for v in prefix], blocks=blocks, table=table)
        data = story(items)
        name = f"{len(ROWS):03}.pdf"
        (OUT / "reference" / name).write_bytes(data)
        ROWS.append(
            dict(
                suite=os.environ["PYTEST_CURRENT_TEST"].rsplit(" (", 1)[0],
                request=request,
                name=name,
                sha256=sha256(data).hexdigest(),
            )
        )
        return data

    module._protect = record
    module._story_pdf = draw


def inputs():
    """同时检查无表头、重复表头、标题、尾注、不同语言和相邻行。"""
    for count in (*range(58, 68), 70, *range(120, 130), 150, 192):
        for variant in ("plain", "header", "annotated", "cjk", "following"):
            lead = "测" if variant == "cjk" else ""
            head = variant != "plain"
            lines = "<br/>".join(f"{lead}ROW_{i:03}" for i in range(count))
            rows = "<tr><th>HEADER</th></tr>" if head else ""
            rows += "<tr><td>" + lines + "</td></tr>"
            if variant == "following":
                rows += "<tr><td>LAST</td></tr>"
            children = [dict(type="table_body", index=1, content="<table>" + rows + "</table>")]
            if variant == "annotated":
                children.insert(0, dict(type="table_caption", content=[dict(type="text", content="CAPTION")]))
                children.append(dict(type="table_footnote", content=[dict(type="text", content="NOTE")]))
            table = TableBlock(type="table", index=1, content=children)
            yield (
                count,
                variant,
                MiddleJson(
                    pages=[PageInfo(page_idx=0, blocks=[table])],
                    is_full_document=True,
                    metadata={"file_suffix": "docx", "producer": Producer(name="docvortex", version="test")},
                    extensions={},
                ),
            )


def columns():
    """同一行的两列分别包含中西文，换行位置、字形及内容长度可以不同。"""
    for a, b in [
        (7, 150),
        (150, 7),
        (125, 126),
        (150, 150),
        (170, 140),
        (0, 130),
        (132, 0),
        (66, 65),
        (62, 82),
        (140, 190),
    ]:
        for variant in ("dual", "mixed", "wide"):

            def values(prefix, n):
                """每行用独立标识，检查列内和跨页的重复、错位及丢字。"""
                return "<br/>".join(f"{prefix}_{i:03}" for i in range(n))

            start = values("ALPHA", a)
            end = values("中BETA" if variant == "mixed" else "BETA", b)
            rows = "" if variant == "wide" else "<tr><th>COLA</th><th>COLB</th></tr>"
            rows += f"<tr><td>{start}</td><td>{end}</td></tr>"
            rows += "<tr><td>LASTA</td><td>LASTB</td></tr>"
            children = [
                dict(type="table_body", index=1, content="<table>" + rows + "</table>"),
                dict(type="table_footnote", content=[dict(type="text", content="NOTE")]),
            ]
            block = TableBlock(type="table", index=1, content=children)
            yield (
                a,
                variant + str(b),
                MiddleJson(
                    pages=[PageInfo(page_idx=0, blocks=[block])],
                    is_full_document=True,
                    metadata={"file_suffix": "docx", "producer": Producer(name="docvortex", version="test")},
                    extensions={},
                ),
            )


def capture():
    """确认固定版整份测试通过，再提交与用例编号绑定的输入快照。"""
    identity()
    for folder in ["reference", "rust"]:
        (OUT / folder).mkdir(parents=True, exist_ok=True)
    (OUT / "report.json").unlink(missing_ok=True)
    d = Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    code = pytest.main(
        [
            "-q",
            "--tb=short",
            "-p",
            "no:cacheprovider",
            "--junitxml",
            str(d / "tests.xml"),
            "--basetemp",
            str(d / "tmp"),
            "tests/unittest/test_render_pdf_pagination.py",
        ],
        plugins=[sys.modules[__name__]],
    )
    report = results(d / "tests.xml")
    print(report["totals"], len(ROWS))
    assert not code and report["totals"] == {"passed": 30}
    assert len({r["suite"] for r in ROWS}) == len(ROWS) == 15
    identity()
    (OUT / "index.json").write_text(json.dumps(ROWS, indent=1))

    cases = []
    for count, name, m in chain(inputs(), columns()):
        a = render_artifact(m, "pdf")
        assert not a.diagnostics, (name, count, a.diagnostics)
        key = f"{name}-{count}.pdf"
        (OUT / "reference" / key).write_bytes(a.content)
        cases.append(dict(name=key, request=m.model_dump(mode="json"), sha256=sha256(a.content).hexdigest()))
    assert len(cases) == 145
    (OUT / "public.json").write_text(json.dumps(cases))
    for item in ROWS + cases:
        (OUT / "rust" / item["name"]).unlink(missing_ok=True)
    print("public", len(cases))


def drawings(row):
    """分别读回每个分页成品，正文含空白严格匹配，再用 Poppler 比对整页 RGB。"""
    name = row["name"]
    assert Path(name).name == name and name.endswith(".pdf")
    files = [OUT / side / name for side in ["reference", "rust"]]
    hashes = [sha256(f.read_bytes()).hexdigest() for f in files]
    assert hashes[0] == row["sha256"], name
    pages = [PdfReader(f).pages for f in files]
    assert len(pages[0]) == len(pages[1]) > 0, name
    result = []
    with tempfile.TemporaryDirectory(dir=OUT) as tmp:
        prefixes = [Path(tmp) / f.parent.name for f in files]
        for f, prefix in zip(files, prefixes, strict=True):
            subprocess.run(["pdftoppm", "-png", "-r", "96", str(f), str(prefix)], check=True)
        for i, (a, b) in enumerate(zip(*pages, strict=True), 1):
            aa, bb = a.extract_text(), b.extract_text()
            assert aa == bb, (name, i, "text")
            left, right = [f"{prefix}-{i}.png" for prefix in prefixes]
            with Image.open(left) as x, Image.open(right) as y:
                assert x.mode == y.mode == "RGB" and x.size == y.size, (name, i, "size")
                pixels = x.tobytes()
                assert pixels == y.tobytes(), (name, i, "pixels")
                result.append(
                    dict(size=x.size, rgb=sha256(pixels).hexdigest(), text=sha256(aa.encode()).hexdigest())
                )
    return name, dict(sha256=hashes, pages=result)


def check():
    """核对输入与成品身份、整体页数，不将人工扩展输入计入上游用例覆盖。"""
    direct, public = [OUT / n for n in ("index.json", "public.json")]
    a, b = [json.loads(f.read_bytes()) for f in (direct, public)]
    assert len(a) == 15 and len(b) == 145
    with ThreadPoolExecutor(max_workers=3) as pool:
        rows = dict(pool.map(drawings, a + b))
    pages = sum(len(v["pages"]) for v in rows.values())
    assert len(rows) == 160 and pages == 376
    report = dict(
        direct=len(a),
        public=len(b),
        pages=pages,
        sha256=sha256(direct.read_bytes()).hexdigest(),
        public_sha256=sha256(public.read_bytes()).hexdigest(),
        records=rows,
    )
    (OUT / "report.json").write_text(json.dumps(report, sort_keys=True, indent=1))
    print(len(rows), "cases", pages, "pages, text and RGB exact")


if __name__ == "__main__":
    if sys.argv[1:] == ["--check"]:
        check()
    else:
        assert not sys.argv[1:]
        capture()
