"""仅用于本机开发验收，使用实际 CLI 核对 M8 之后的五项行为和同机反序测量。"""
import argparse
import collections
import hashlib
import io
import json
from pathlib import Path
import re
import sys
import statistics
import subprocess
import tempfile
from zipfile import ZipFile

from PIL import Image
import pypdfium2 as pdfium
import docvortex as oracle

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "dev"))
from package import VERSION
OUTPUT = ROOT / "output"
DRAW = OUTPUT / "m8-final/draw-uri"
FORMATS = {"markdown": "md", "html": "html", "structured_content": "json", "latex": "tex",
           "docx": "docx", "epub": "epub", "pdf": "pdf"}


def digest(path):
    """按原始字节比较同一路径对应的图片。"""
    return hashlib.sha256(path.read_bytes()).hexdigest()


def files(directory):
    """返回目录实际写出的文件数与总字节数。"""
    sizes = [p.stat().st_size for p in directory.rglob("*") if p.is_file()]
    return {"files": len(sizes), "bytes": sum(sizes)}


def manifest(directory):
    """逐个复算真实文件的大小与摘要，独立还原所有逻辑路径。"""
    raw = json.loads((directory / "manifest.json").read_bytes())
    table = {}
    for asset in raw["assets"]:
        path = directory / asset["path"]
        assert path.stat().st_size == asset["size"] and digest(path) == asset["sha256"]
        for name in [asset["path"], *asset.get("aliases", [])]:
            assert name not in table
            table[name] = asset["sha256"]
    return table


def check(cli, work):
    """使用原始 Numbers、旧 DOC、21 份 HTML 和整本 Draw，校验输出内容和图片。"""
    def run(*args):
        """运行本地工具，产品进程无法通过 PATH 查找解释器。"""
        return subprocess.run([cli, *args], check=True, env=env, capture_output=True).stdout.splitlines()

    env = {"PATH": "/nonexistent", "HOME": str(work)}
    if not (cli.parent.parent / "resources").is_dir():
        env["DOCVORTEX_RUNTIME_DIR"] = str(OUTPUT / "runtime")
    results = {"executable": digest(cli)}
    numbers = work / "sample.numbers"
    numbers.write_bytes((OUTPUT / "native/inputs/081987cb5389875a227f2a828a7758a1eeb087d9c1edc2bb17bd23843dbf5fd5").read_bytes())
    word = work / "numbers.docx"
    run("convert", numbers, "--format", "docx", "-o", word)
    with ZipFile(word) as z, ZipFile(OUTPUT / "M5-iwork-corpus/failures/unsupported-icc-docx/out.docx") as before:
        data = z.read("word/media/image3.jpg")
        assert data == before.read("word/media/image3.jpg") and data[6:17] == b"ICC_PROFILE"
        with Image.open(io.BytesIO(data)) as img:
            img.load()
            assert img.size == (291, 194)
        results["icc_bytes"] = len(data)
    run("bundle", OUTPUT / "interop/writer/real-odt.doc", "-o", work / "formula")
    middle = (work / "formula/middle.json").read_text()
    assert "𝒙" in middle and not any(0xfd800 <= ord(c) <= 0xfdfff for c in middle)
    results["doc_math_x"] = middle.count("𝒙")
    # 仅改动临时副本中的两个低代理码元，确认预览仅替换受损的两处公式。
    raw = (OUTPUT / "interop/writer/real-odt.doc").read_bytes()
    pair = bytes.fromhex("028135d8028199dc")
    assert raw.count(pair) == 2
    broken = work / "orphan.doc"
    broken.write_bytes(raw.replace(pair, pair[:-1] + b"\x00"))
    run("bundle", broken, "-o", work / "orphan")
    fallback = (work / "orphan/middle.json").read_text()
    assert middle.count("equation_inline") - fallback.count("equation_inline") == 2
    assert fallback.count("image_body") - middle.count("image_body") == 2
    results["fallback_previews"] = 2
    results["html"] = {}
    for source in sorted((OUTPUT / "m8-reopen-sdk/capture/inputs").glob("*-to-html/*.html")):
        bundle = work / source.stem
        run("bundle", source, "-o", bundle)
        actual = set(manifest(bundle).values())
        if source.stem in ("docx-to-html", "xlsx-to-html"):
            assert actual == {digest(p) for p in (source.parent / "images").iterdir() if p.is_file()}
        out = work / ("exports-" + source.stem)
        assert len(run("export", bundle, "--formats", ",".join(FORMATS), "-o", out)) == len(FORMATS)
        for ext in FORMATS.values():
            assert (out / ("document." + ext)).stat().st_size
        for ext in ("docx", "epub"):
            with ZipFile(out / ("document." + ext)) as z:
                assert z.testzip() is None
        with pdfium.PdfDocument(out / "document.pdf") as pdf:
            assert len(pdf) > 0
        results["html"][source.stem] = len(actual)
    assert len(results["html"]) == 21
    pdf = work / "Draw Guide 7.5.pdf"
    pdf.write_bytes((OUTPUT / "native/pdf/public/draw.pdf").read_bytes())
    assert digest(pdf) == "acc41bb2ddd44224d6baac834311cd92b254a8f59ed244a1eab55b97984fd5c4"
    bundle = work / "draw"
    run("bundle", pdf, "--parse-mode", "txt", "-o", bundle)
    # 旧版读取器必须能打开显式导出的 2.0，并看到所有原始文件和模型路径。
    assert oracle.__version__ == "0.11.2"
    legacy = work / "legacy"
    run("bundle", pdf, "--parse-mode", "txt", "--legacy-bundle", "-o", legacy)
    pdf.unlink()
    reopened = oracle.load_bundle(legacy)
    prior = oracle.load_bundle(DRAW / "bundle")
    for current, frozen in [(reopened.middle_json, prior.middle_json), (reopened.model_json, prior.model_json)]:
        actual, expected = (v.to_dict(skip_defaults=False) for v in (current, frozen))
        assert actual["metadata"]["producer"]["version"] == VERSION
        assert expected["metadata"]["producer"]["version"] == "0.1.0"
        actual["metadata"]["producer"]["version"] = "0.1.0"
        assert actual == expected
    assert dict(reopened.assets) == dict(prior.assets)
    results["legacy_assets"] = len(reopened.assets)
    for name in ("model.json", "middle.json"):
        assert (bundle / name).read_bytes() == (legacy / name).read_bytes()
    logical = manifest(bundle)
    assert logical == manifest(DRAW / "bundle") and len(logical) == 869
    assert len(set(logical.values())) == len(list((bundle / "images").iterdir())) == 420
    batch = work / "new"
    run("export", bundle, "--formats", "markdown,html,structured_content", "-o", batch)
    used = set()
    counts = {}
    for fmt, ext in list(FORMATS.items())[:3]:
        single = work / fmt / ("document." + ext)
        run("export", legacy, "--format", fmt, "-o", single)
        output = batch / single.name
        assert single.read_bytes() == output.read_bytes()
        names = set(re.findall(r"images/page_[a-z0-9_]+\.webp", output.read_text()))
        assert names == {"images/" + p.name for p in (single.parent / "images").iterdir()}
        assert all(digest(batch / name) == digest(single.parent / name) == logical[name] for name in names)
        used.update(names)
        counts[fmt] = len(names)
        if fmt in ("markdown", "html"):
            old = (DRAW / fmt / ("guide." + ext)).read_text()
            pattern = re.compile(r"images/page_[a-z0-9_]+\.webp")
            assert pattern.sub(lambda m: logical[m[0]], old) == pattern.sub(lambda m: logical[m[0]], output.read_text())
    assert used == {"images/" + p.name for p in (batch / "images").iterdir()}
    results["draw"] = {"original": files(DRAW / "bundle"), "compact": files(bundle),
                       "batch": files(batch), "unique_images": counts}
    return results, bundle, env


def bench(cli, work, bundle, env):
    """同一程序、同一个压缩包、独立新目录，正反顺序对照三个单独进程和一次批量调用。"""
    rows = collections.defaultdict(list)
    for i, order in enumerate(("single,batch", "batch,single") * 3):
        for mode in order.split(","):
            out = work / f"bench-{i}-{mode}"
            elapsed = rss = 0
            commands = [["--formats", "markdown,html,structured_content", "-o", out]]
            if mode == "single":
                commands = [["--format", fmt, "-o", out / ("document." + ext)]
                            for fmt, ext in list(FORMATS.items())[:3]]
            for args in commands:
                r = subprocess.run(["/usr/bin/time", "-l", cli, "export", bundle, *args],
                                   env=env, capture_output=True, text=True, check=True)
                elapsed += float(re.search(r"([\d.]+) real", r.stderr)[1])
                rss = max(rss, int(re.search(r"(\d+)  maximum resident set size", r.stderr)[1]))
            rows[mode].append([round(elapsed, 3), rss])
        single = work / f"bench-{i}-single"
        batch = work / f"bench-{i}-batch"
        assert {p.relative_to(single): digest(p) for p in single.rglob("*") if p.is_file()} == {
            p.relative_to(batch): digest(p) for p in batch.rglob("*") if p.is_file()}
    return {"runs_seconds_bytes": rows, "medians": {m: list(map(statistics.median, zip(*runs)))
                                                for m, runs in rows.items()}}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--bench", action="store_true")
    args = parser.parse_args()
    exe = args.cli.resolve()
    with tempfile.TemporaryDirectory(dir=OUTPUT, prefix="compact-") as tmp:
        path = Path(tmp)
        report, package, environment = check(exe, path)
        if args.bench:
            report["bench"] = bench(exe, path, package, environment)
        print(json.dumps(report, indent=2))
