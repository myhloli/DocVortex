"""只在冻结验收工作区运行。将发行归档与已同步 v0.11.5 的原生实现逐项比较。"""
from datetime import datetime
from pathlib import Path
import json
import shutil
import sys
from uuid import UUID
from lxml import etree
import tempfile
from zipfile import ZipFile

import pypdfium2 as pdfium
from pypdf import PdfReader

sys.path.insert(0, str(Path(__file__).resolve().parent))
import docvortex
import cli_arguments
from offline import ROOT, NAME, run, unpack, validate_guards
from package import VERSION, digest, DIST


def files(folder):
    """保留所有相对路径与精确字节，避免遗漏未被正文引用的旁文件。"""
    return {p.relative_to(folder): p for p in folder.rglob("*") if p.is_file()}


def compare(old, new):
    """仅规范化明确的生产者版本。PDF 额外检查所有页面绘制、文本和像素。"""
    expected, actual = files(old), files(new)
    assert expected.keys() == actual.keys(), (expected.keys() ^ actual.keys())
    pages = 0
    for name, path in actual.items():
        ref = expected[name]
        if name.suffix == ".pdf":
            a, b = (PdfReader(p, strict=True) for p in (ref, path))
            assert a.metadata.producer == "DocVortex-RS 0.1.0"
            assert dict(b.metadata) == {**a.metadata, "/Producer": f"DocVortex-RS {VERSION}"}
            with pdfium.PdfDocument(ref) as first, pdfium.PdfDocument(path) as second:
                assert len(first) == len(second) == len(a.pages) == len(b.pages) > 0
                for i, (x, y) in enumerate(zip(a.pages, b.pages)):
                    assert x.get_contents().get_data() == y.get_contents().get_data()
                    assert x.extract_text() == y.extract_text()
                    assert first[i].render().to_pil().tobytes() == second[i].render().to_pil().tobytes()
                    pages += 1
        elif name.suffix in (".docx", ".epub"):
            # 内容 UUID 的种子包含生产者版本，其他字段、顺序及所有独立条目完全一致。
            with ZipFile(ref) as a, ZipFile(path) as b:
                assert a.namelist() == b.namelist() and b.testzip() is None
                for entry in a.namelist():
                    x, y = a.read(entry), b.read(entry)
                    if entry == "EPUB/package.opf" and x != y:
                        trees = [etree.fromstring(v) for v in (x,y)]
                        ids = [t.findtext(".//{http://purl.org/dc/elements/1.1/}identifier") for t in trees]
                        times = [t.findtext(".//{*}meta[@property='dcterms:modified']") for t in trees]
                        for stamp in times:
                            datetime.strptime(stamp, "%Y-%m-%dT%H:%M:%SZ")
                        y = y.replace(times[1].encode(),times[0].encode(),1)
                        assert all(UUID(u).version == 5 for u in ids)
                        y = y.replace(ids[1].encode(), ids[0].encode(), 1)
                    assert x == y, (name,entry)
        elif name.suffix == ".json" and digest(path) != digest(ref):
            a, b = [json.loads(p.read_bytes()) for p in (ref, path)]
            assert a["metadata"]["producer"] == {"name": "docvortex", "version": "0.1.0"}
            assert b["metadata"]["producer"] == {"name": "docvortex", "version": VERSION}
            b["metadata"]["producer"]["version"] = "0.1.0"
            assert a == b, name
        else:
            assert digest(path) == digest(ref), name
    return dict(files=len(actual), pages=pages)


def verify(work):
    """在沙箱中使用完全相同的路径和原件，删除输入之后测试两代包的七格式复用。"""
    assert docvortex.__version__ == "0.11.5"
    baseline = json.loads((ROOT / "migration/sync-0.11.5-macos-arm64.json").read_bytes())
    old = unpack(work, "docvortex-rs-0.1.0-macos-arm64")
    new = unpack(work, NAME)
    assert digest(old / "bin/docvortex-rs") == baseline["cli_sha256"]
    programs = [[root / "bin/docvortex-rs", root / "bin/docvortex-pdf-worker"] for root in [old, new]]
    validate_guards(work, programs[1])
    record = dict(archive=digest(DIST / (NAME + ".tar.gz")), cases={})
    base = ROOT / "output/oracle"
    for key, item in json.loads((base / "inputs.json").read_bytes()).items():
        if item["group"] not in ("named", "matrix"):
            continue
        src = work / item["path"]
        shutil.copyfile(base / "inputs" / item["path"], src)
        assert digest(src) == item["sha256"]
        roots = [work / key / x for x in ["before", "after"]]
        fmt = "markdown,html,structured_content,docx,epub,latex,pdf" if item["group"] == "matrix" else "markdown"
        for root, app in zip(roots, programs):
            run(work, *app, "bundle", src, "-o", root / "bundle")
            run(work, *app, "convert", src, "--formats", fmt, "-o", root / "direct")
        src.unlink()
        shutil.copytree(base / "reference" / key / "bundle", work / key / "legacy")
        for root, app in zip(roots, programs):
            for label, source in [("reuse", root / "bundle"), ("legacy", work / key / "legacy")]:
                run(work, *app, "export", source, "--formats", fmt, "-o", root / label)
        record["cases"][key] = compare(*roots)
        print(key, record["cases"][key], flush=True)
    assert len(record["cases"]) == 52
    record["arguments"] = cli_arguments.verify(work, *programs[1])
    return record


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="交付 验收 ") as folder:
        report = verify(Path(folder).resolve())
    (ROOT / "output/release-regression.json").write_text(json.dumps(report, indent=2))
