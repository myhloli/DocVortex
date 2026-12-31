"""将冻结图元分批置于一份多图文档，检查离开原件后所有导出端对矢量、回退图和素材序号的处理。"""

import sys
import tempfile
import os
import shutil
import copy
from pathlib import Path
from zipfile import ZipFile
from io import BytesIO

from hashlib import sha256
from lxml import etree

base = Path(__file__).resolve().parent
sys.path.insert(0, str(base))
from offline import ROOT, NAME, digest, run, unpack, validate_guards, DIST
from oracle import read, dump
from verify_upstream import identity, BASE
from check_delivery import TYPES, check_artifact, dv, logger
import pdf_readback as pdf

sys.path.insert(0, str(BASE / "tests/unittest"))
from test_docx_table_metafiles import _docx_with_image
from test_flash_office_metafile import build_image_docx

MF = ROOT.parent / "metafile-render/review-artifacts/rust-port"
STORE = ROOT / "output/m8-metafiles"
REVIEW = ROOT / "migration/metafile-pages-macos-arm64.json"

R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"


def raw(r):
    """读取并核对一份图元原件。"""
    b = (MF / "corpus" / r["file"]).read_bytes()
    assert sha256(b).hexdigest() == r["id"]
    return b


def compose(items, ext):
    """复制旧版创建的普通正文或嵌套表格结构，每个绘制对象独占一个关系和素材部件。"""
    first = raw(items[0])
    table = ext == "wmf"
    sample = (
        _docx_with_image(first, extension=ext, content_type="image/" + ext, nested=True)
        if table
        else build_image_docx(first)
    )
    with ZipFile(BytesIO(sample)) as z:
        files = {k: z.read(k) for k in z.namelist()}
    doc = etree.fromstring(files["word/document.xml"])
    rels = etree.fromstring(files["word/_rels/document.xml.rels"])
    types = etree.fromstring(files["[Content_Types].xml"])
    for el in types:
        if el.get("Extension") == "png":
            el.set("Extension", ext)
            el.set("ContentType", "image/" + ext)
    (relation,) = [e for e in rels if e.get("Type", "").endswith("/image")]
    rels.remove(relation)
    del files["word/" + relation.get("Target")]
    body = doc.find(W + "body")
    original = body.find(W + ("tbl" if table else "p"))
    assert original is not None
    body.remove(original)
    for n, item in enumerate(items):
        elem = copy.deepcopy(original)
        rel = copy.deepcopy(relation)
        rel.set("Id", "rMulti" + str(n))
        rel.set("Target", f"media/item{n}.{ext}")
        files["word/" + rel.get("Target")] = raw(item)
        rels.append(rel)
        (picture,) = elem.findall(".//{*}blip")
        picture.set(R + "embed", rel.get("Id"))
        for prop in elem.findall(".//{*}docPr"):
            prop.set("id", str(n + 1))
            prop.set("descr", "图形 " + str(n + 1))
        body.insert(n, elem)
    for name, e in [
        ("word/document.xml", doc),
        ("word/_rels/document.xml.rels", rels),
        ("[Content_Types].xml", types),
    ]:
        files[name] = etree.tostring(e, encoding="UTF-8", xml_declaration=True)
    stream = BytesIO()
    with ZipFile(stream, "w", compression=8) as z:
        for k, b in files.items():
            z.writestr(k, b)
    return stream.getvalue()


def compare_pages(group, goal, doc):
    """在同一图元 Bundle 上独立写两份 PDF，核对所有图片原始像素、页码、文字和坐标。"""
    ref = group / "reference.pdf"
    ref.write_bytes(dv.render_artifact(doc.middle_json, "pdf", assets=doc.assets).content)
    keys = [pdf.capture((x, digest(x))) for x in [ref, goal]]
    check = pdf.compare(keys)
    dump(group / "pages.json", check)
    count = check["counts"][0]
    assert check["metadata"] and count == check["counts"][1] > 0
    assert check["reading"] is check["content"] is None
    diffs = []
    records = [read(pdf.CACHE / key / "record.json")["pages"] for key in keys]
    for page in check["pages"]:
        assert not {k for k in page if k.endswith("_diff")} - {"images_diff"}, page["index"]
        assert all(a == b for a, b in (page["chars"], page["images"], page["paths"], page["links"]))
        if "coords" in page:
            assert page["coords"][0] <= 0.01
        if "images_diff" in page:
            for a, b in zip(*page["images_diff"], strict=True):
                assert a[:2] == b[:2]
                assert all(abs(x - y) <= 0.01 for x, y in zip(a[2], b[2], strict=True))
        if not page["rgb"]:
            n = page["index"]
            diffs.append(dict(page=n, rgb=[row[n]["rgb"] for row in records], visual=page["visual"]))
    return dict(sha256=keys[1], reference=keys[0], pages=count, exact=count - len(diffs), review=diffs)


def render(work, cli, worker, items, name, out):
    """通过离线归档创建多图 Bundle，移除原文件后独立检查七个写入器。"""
    source = work / (name + ".docx")
    group = out / name
    group.mkdir()
    source.write_bytes(compose(items, name.split("-")[0]))
    folder = work / name
    run(work, cli, worker, "bundle", source, "-o", folder / "bundle")
    source.unlink()
    shutil.copytree(folder / "bundle", group / "bundle")
    doc = dv.load_bundle(folder / "bundle")
    expected = {r["svg"] for r in items if "svg" in r}
    actual = {sha256(b).hexdigest() for k, b in doc.assets.items() if k.endswith(".svg")}
    assert expected == actual
    result = dict(cases=[r["id"] for r in items], images=sorted(actual), outputs={})
    for fmt, ext in TYPES.items():
        goal = folder / fmt / ("文档." + ext)
        run(work, cli, worker, "export", folder / "bundle", "--format", fmt, "-o", goal)
        shutil.copytree(goal.parent, group / fmt)
        if fmt == "pdf":
            check = compare_pages(group, goal, doc)
        else:
            check = check_artifact(goal, doc, fmt, name, "bundle")
            if fmt == "docx":
                shutil.copyfile(goal.parent / "reference.docx", group / "reference.docx")
        result["outputs"][fmt] = check
        dump(group / "progress.json", result)
    print(name, len(actual), len(result["outputs"]), result["outputs"]["pdf"]["pages"], flush=True)
    return result


def main():
    """只接受与独立图元验收相同的归档，所有差异的像素摘要都需要独立复核。"""
    assert not sys.flags.optimize
    logger.remove()
    identity()
    source = STORE / "result.json"
    summary = read(source)
    assert summary["archive"] == digest(DIST / (NAME + ".tar.gz"))
    cases = summary["rows"]
    assert len(cases) == len({c["id"] for c in cases}) == 90
    out = Path(tempfile.mkdtemp(dir=STORE, prefix="exports-"))
    print(out, flush=True)
    pdf.CACHE = out / "pdf"
    pdf.CACHE.mkdir()
    result = dict(folder=out.name, input=digest(source), groups={})
    with tempfile.TemporaryDirectory(prefix="图形复用 ") as tmp:
        work = Path(tmp).resolve()
        release = unpack(work, NAME)
        cli, worker = [release / "bin" / f for f in ["docvortex-rs", "docvortex-pdf-worker"]]
        validate_guards(work, [cli, worker])
        assert digest(cli) == summary["program"] and digest(worker) == summary["worker"]
        for ext in ("wmf", "emf"):
            rows = [c for c in cases if c["file"].endswith("." + ext)]
            for i in range(0, len(rows), 15):
                name = f"{ext}-{i:02}"
                group = render(work, cli, worker, rows[i : i + 15], name, out)
                result["groups"][name] = group
                dump(out / "checks.json", result)
    import word_visual

    word_visual.DEST = out / "word"
    items = [
        (name, out / name / "reference.docx", out / name / "docx/文档.docx") for name in result["groups"]
    ]
    result["word"] = word_visual.compare(items, "metafiles")
    dump(out / "checks.json", result)
    identity()
    diffs = {
        k: v["outputs"]["pdf"]["review"] for k, v in result["groups"].items() if v["outputs"]["pdf"]["review"]
    }
    dump(out / "page-differences.json", diffs)
    assert len(result["groups"]) == 6 and len(TYPES) == 7
    assert diffs == read(REVIEW), out / "page-differences.json"
    dump(STORE / "exports.tmp", result)
    os.replace(STORE / "exports.tmp", STORE / "exports.json")
    print("verified", digest(STORE / "exports.json"), flush=True)


if __name__ == "__main__":
    main()
