"""只接受已核实的 Word 表格内边距和行内图距离变化。识别解释与两端摘要同时生效。"""

from collections import Counter
from hashlib import sha256
import json
from pathlib import Path

from lxml import etree as et

LEDGER = Path(__file__).resolve().parents[1] / "migration/docx-geometry-macos-arm64.json"
W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
WP = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
A = "{http://schemas.openxmlformats.org/drawingml/2006/main}"


def describe(before, after):
    """逐节点核实只有表格内几何变化，检查图形等比缩放的整数进位，不改写任一端 XML。"""
    roots = [
        et.fromstring(text.encode(), et.XMLParser(resolve_entities=False, no_network=True))
        for text in (before, after)
    ]
    counts = Counter()
    for a, b in zip(roots[0].iter(), roots[1].iter(), strict=True):
        assert (a.tag, a.text, a.tail, len(a)) == (b.tag, b.text, b.tail, len(b))
        if a.attrib == b.attrib:
            continue
        assert next(a.iterancestors(W + "tc"), None) is not None
        if a.tag == WP + "inline":
            assert not {"distL", "distR"}.intersection(a.attrib)
            assert dict(b.attrib) == dict(a.attrib, distL="0", distR="0")
            counts["inline"] += 1
            continue
        assert len(list(a.iterancestors(W + "tbl"))) >= 2
        if a.tag in {W + "tblW", W + "gridCol", W + "tcW"}:
            width = W + "w"
            assert 0 < int(b.get(width)) <= int(a.get(width))
            assert dict(b.attrib) == {**a.attrib, width: b.get(width)}
            counts[et.QName(a).localname] += 1
            continue
        assert a.tag in {WP + "extent", A + "ext"} and next(a.iterancestors(WP + "inline"), None) is not None
        assert set(a.attrib) == set(b.attrib) == {"cx", "cy"}
        x, y, u, v = (int(n.get(k)) for n in (a, b) for k in ("cx", "cy"))
        assert 0 < u < x and 0 < v <= y and abs(y * u - v * x) <= x
        counts[et.QName(a).localname] += 1
    assert counts and counts["ext"] == counts["extent"]
    return dict(
        before=sha256(before.encode()).hexdigest(),
        after=sha256(after.encode()).hexdigest(),
        changes=dict(counts),
    )


def reviewed(before, after):
    """几何变化必须命中同一个完整 XML 对，未登记或有其他字段变化时拒绝。"""
    result = describe(before, after)
    record = json.loads(LEDGER.read_bytes())["documents"][result["before"]]
    assert record["reason"] and record["after"] == result["after"] and record["changes"] == result["changes"]
    return result


def differences(reports):
    """登记同页双端尺寸、像素摘要和差异边框，缺页或换页不能以局部误差抵消。"""
    changed = {}
    for item in reports:
        count = len(item["rows"])
        assert count and item["pages"] == [count, count]
        rows = []
        for index, page in enumerate(item["rows"], 1):
            assert page["page"] == index and page["size"][0] == page["size"][1]
            if page["hashes"][0] != page["hashes"][1]:
                rows.append(
                    dict(page=index, size=list(page["size"][0]), rgb=page["hashes"], bbox=list(page["bbox"]))
                )
            else:
                assert page["bbox"] is None
        if rows:
            changed[item["key"]] = rows
    return changed


def verify_pages(reports, suite):
    """校验完整回读范围与逐页裁决，未发生差异的页面仍逐一比对。"""
    documents, pages = {"matrix": (72, 187), "metafiles": (6, 30)}[suite]
    assert len(reports) == len({r["key"] for r in reports}) == documents
    assert sum(len(r["rows"]) for r in reports) == pages
    reviewed = json.loads(LEDGER.read_bytes())["pages"][suite]
    assert differences(reports) == reviewed
    return dict(documents=documents, pages=pages, reviewed=sum(map(len, reviewed.values())))
