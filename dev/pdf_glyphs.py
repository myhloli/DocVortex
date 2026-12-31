"""核对 PDF 实际嵌入的字形、源字串、绘制轮廓以及不同读端的混排复制结果。"""

from collections import Counter, defaultdict
from io import BytesIO
from pathlib import Path
import re
import subprocess
import sys

from fontTools.ttLib import TTFont
from pypdf import PdfReader

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pdf_readback as pdf
from link_boxes import ROOT, PROGRAM, identity, model, render
from oracle import read, dump, digest


OUT = ROOT / "output"
BASE = OUT / "glyph-check"
LEDGER = ROOT / "migration/glyph-macos-arm64.json"


def products():
    """枚举实际导出的全部文档，包括直接调用、场景专项及跨项目原件。"""
    for key, variant, a, b, kind in pdf.documents():
        if kind != "pending" and "error" not in a[1] and "error" not in b[1]:
            yield "exports", key + "." + variant, b[0]
    for row in read(OUT / "exports/layout-cases/rust/pdf.json"):
        yield "layout", row["id"], OUT / "exports/layout-cases/rust/pdf" / row["id"]
    last = read(OUT / "format-extra/current.json")
    for name in ("illustrated", "M6-ofd-corpus", "M5-iwork-corpus", "foreign"):
        corpus = (ROOT / last["folder"] if name == "foreign" else OUT / name) / "products"
        for key in read(corpus / "index.json"):
            yield name, key, corpus / key / "pdf/out.pdf"
    for name in ("cjk", "semantic-assertions"):
        for item in read(OUT / name / "index.json"):
            if item["op"] == "pdf":
                key = item["key"]
                yield name, key, OUT / name / "artifacts" / key / "rust.pdf"


def mappings(data, wanted):
    """同时读取 ToUnicode、CIDToGIDMap 与嵌入的字库。非零编号也须指向存在的字形。"""
    missing = set()
    painted = set()
    if b"DVRSTU+" not in data:
        return missing, painted
    seen = set()
    for page in PdfReader(BytesIO(data), strict=True).pages:
        for ref in page["/Resources"]["/Font"].values():
            if ref.idnum in seen:
                continue
            seen.add(ref.idnum)
            src = ref.get_object()
            if not str(src["/BaseFont"]).startswith("/DVRSTU+"):
                continue
            codes = src["/ToUnicode"].get_data()
            sub = src["/DescendantFonts"][0].get_object()
            gids = sub["/CIDToGIDMap"].get_data()
            face = TTFont(BytesIO(sub["/FontDescriptor"]["/FontFile2"].get_data()))
            order = face.getGlyphOrder()
            ids = []
            for cid, encoded in re.findall(rb"^<([0-9A-F]{4})> <([0-9A-F]+)>$", codes, re.M):
                n = int(cid, 16)
                if n == 0:
                    continue
                ids.append(n)
                glyph = int.from_bytes(gids[2 * n : 2 * n + 2], "big")
                assert glyph < len(order)
                text = bytes.fromhex(encoded.decode()).decode("utf-16-be")
                if not glyph:
                    missing.add(text)
                elif wanted.intersection(text):
                    assert face["glyf"][order[glyph]].numberOfContours != 0
                    painted.update(set(text) & wanted)
            assert ids == list(range(1, len(sub["/W"][1]) + 1)) and len(gids) == 2 * (len(ids) + 1)
            face.close()
    return missing, painted


def audit():
    """记录每份实际文件指纹。补字页必须命中同一份人工复核结果，未覆盖项只允许登记的私用码位。"""
    manual = read(LEDGER)
    wanted = set("".join(manual["decisions"]))
    assert len(wanted) == 17 and all(manual["decisions"].values())
    counts = Counter()
    missing = defaultdict(list)
    observed = set()
    index = {}
    results = {}
    for group, key, path in products():
        case = group + "/" + key
        raw = path.read_bytes()
        sha = digest(raw)
        assert case not in index
        counts[group] += 1
        index[case] = sha
        if sha not in results:
            results[sha] = mappings(raw, wanted)
        lost, actual = results[sha]
        for c in lost:
            missing[c].append(case)
        if case in manual["products"]:
            assert manual["products"][case] == sha and actual, (case, sha)
            observed.update(actual)
    assert counts == manual["counts"] and set(manual["products"]) <= index.keys()
    assert observed == wanted and {k: sorted(v) for k, v in missing.items()} == manual["missing"]
    pairs = manual["pairs"]
    assert len(pairs) == 23 and set(pairs) == set(manual["products"].values())
    for sha, pair in pairs.items():
        record = read(pdf.CACHE / sha / "record.json")
        assert record["sha256"] == sha and len(record["pages"]) == pair["pages"]
        for row in pair["reviewed"]:
            page = record["pages"][row["page"] - 1]
            assert page["rgb"] == row["rgb"] and set(row["chars"]) <= set(page["visible"])
    dump(BASE / "index.json", dict(sorted(index.items())))
    return dict(
        files=len(index),
        unique=len(results),
        improved=len(manual["products"]),
        restored=len(observed),
        private=len(missing),
        affected=len({s for v in missing.values() for s in v}),
    )


def copy_cases():
    """逐个在相同文字两侧加入英文、中文、希腊字母或图标，不允许复制时新增空格和换行。"""
    clusters = [
        "￥",
        "℃",
        "ㄨ",
        "￨",
        "🎉",
        "⭐",
        "🧑🏽‍💻",
        "👨‍💻",
        "🏳️‍🌈",
        "👩‍👩‍👧‍👧",
        "🙂",
        "𝛼",
        "📚",
        "🚀",
        "🇨🇳",
        "👩🏻‍🎨",
        "😎",
        "🧾",
        "🎨",
    ]
    for left, right in [("A", "B"), ("中", "文"), ("Ω", "α"), ("🎉", "✨"), ("🧑🏽‍💻", "🏳️‍🌈")]:
        for center in clusters:
            yield left + center + right
    yield "人民币￥125000"
    yield "Ω￥ㄧㄨ￨⭐🙂🧾📚🤖🖌🎨👨‍💻🚀✅🎉𝛼Ω"


def readers():
    """让三个读端各自决定字间距及顺序，同时核实组合字素内容来自真正的 PDF 对象。"""
    pdf.initialize_pdfium_runtime()
    rows = []
    for i, source in enumerate(copy_cases()):
        raw = render(model([dict(type="text", content=source)]))
        (BASE / f"{i}.pdf").write_bytes(raw)
        result = PdfReader(BytesIO(raw), strict=True)
        assert len(result.pages) == 1
        values = dict(pypdf=result.pages[0].extract_text())
        with pdf.pdfium.PdfDocument(raw) as doc:
            pg = doc[0]
            tp = pg.get_textpage()
            values["pdfium"] = tp.get_text_range()
            values["objects"] = "".join(
                obj.extract() for obj in pg.get_objects(textpage=tp) if obj.type == pdf.raw.FPDF_PAGEOBJ_TEXT
            )
            tp.close()
            pg.close()
        values["poppler"] = subprocess.check_output(
            ["pdftotext", "-raw", "-nopgbrk", "-", "-"], input=raw
        ).decode()
        assert set(values.values()) == {source}, (source, values)
        rows.append(dict(source=source, sha256=digest(raw), readers=values))
    assert len(rows) == 97
    dump(BASE / "mixed.json", rows)
    return len(rows)


def main():
    """回归检查固定原件和按需构建的混排文本，供交付索引按摘要独立复算。"""
    identity()
    BASE.mkdir(exist_ok=True)
    result = audit()
    result.update(
        mixed=readers(),
        program=digest(PROGRAM.read_bytes()),
        ledger=digest(LEDGER.read_bytes()),
        index=digest((BASE / "index.json").read_bytes()),
        cases=digest((BASE / "mixed.json").read_bytes()),
    )
    identity()
    dump(BASE / "report.json", result)
    print(result)


if __name__ == "__main__":
    main()
