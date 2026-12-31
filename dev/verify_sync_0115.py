"""增量验收。在隔离环境使用固定标签的编码器与断言，产品只运行 Rust CLI。"""
import argparse
import os
from collections import Counter
from hashlib import sha256
from io import BytesIO
import json
import math
from pathlib import Path
from random import Random
import re
import shutil
import statistics
import subprocess
import sys
import tarfile
from zipfile import ZipFile

from lxml import etree, html
from PIL import Image, ImageChops, ImageStat
from pypdf import PdfReader

ROOT = Path(__file__).resolve().parents[1]
REV = "6fb751d6a10ea9717252df7baf899c6420a66562"
BUNDLE = ROOT / "output/post-m8/draw"


def oracle(out):
    """仅从本地 Git 对象复制已发布源码与测试，沿用二进制接口未变化的原生模块。"""
    repo = Path(os.environ.get("DOCVORTEX_HISTORY", ROOT))
    assert subprocess.check_output(["git", "rev-parse", "v0.11.5^{commit}"], cwd=repo, text=True).strip() == REV
    archive = subprocess.check_output(["git", "archive", REV, "src/docvortex", "tests/unittest/_mtef_test_utils.py"], cwd=repo)
    with tarfile.open(fileobj=BytesIO(archive)) as tar:
        tar.extractall(out, filter="data")
    native, = Path(sys.prefix).glob("lib/python*/site-packages/docvortex/_native*.so")
    shutil.copy2(native, out / "src/docvortex")
    sys.path[:0] = [str(out / name) for name in ("src", "tests/unittest")]
    import docvortex
    assert docvortex.__version__ == "0.11.5" and Path(docvortex.__file__).is_relative_to(out)


def exports(folder, ext):
    """收集实际嵌入流、尺寸与独立文本，PDF 逐页检查解压后的绘制指令。"""
    path = folder / ("document." + ext)
    size = path.stat().st_size
    images, dimensions = set(), Counter()

    def collect(blob):
        """验证图片能解码，并按实际内容计数。"""
        with Image.open(BytesIO(blob)) as im:
            im.load()
            dimensions[im.size] += 1
        images.add(sha256(blob).hexdigest())

    if ext in ("docx", "epub"):
        with ZipFile(path) as archive:
            assert archive.testzip() is None
            for item in archive.namelist():
                if item.startswith(("word/media/", "EPUB/assets/")) and item.endswith((".png", ".jpg")):
                    collect(archive.read(item))
            body = ["".join(etree.fromstring(archive.read(name)).itertext())
                    for name in sorted(archive.namelist()) if name == "word/document.xml" or name.endswith(".xhtml")]
    elif ext == "tex":
        body = re.sub(r"\.(png|jpg)\}", ".IMG}", path.read_text())
        for f in (folder / "images").iterdir():
            if f.suffix.lower() in {".jpg", ".png"}:
                size += f.stat().st_size
                collect(f.read_bytes())
    else:
        doc = PdfReader(path)
        body = []
        seen = set()
        for page in doc.pages:
            body.append(sha256(page.get_contents().get_data()).hexdigest())
            objects = page["/Resources"].get("/XObject")
            for ref in objects.get_object().values() if objects else ():
                obj = ref.get_object()
                if ref.idnum in seen or obj.get("/Subtype") != "/Image":
                    continue
                seen.add(ref.idnum)
                if obj["/Filter"] == "/DCTDecode":
                    collect(obj.get_data())
                else:
                    assert obj["/Filter"] == "/FlateDecode"
                    dimensions[obj["/Width"], obj["/Height"]] += 1
    return size, body, dimensions, images


def equations(run, out):
    """在含 Equation Native 和图片预览的真实 DOC 容器中同时检验成功与失败路径。"""
    from _mtef_test_utils import (build_equation_doc, mtef_char, mtef_equation, mtef_line,
                                  mtef_null_line, mtef_template, mtef_text)
    numerator = bytes.fromhex("32 83 49 00 06 06 00 00")
    prime = bytes.fromhex("32 83 78 00 06 05 00 00")
    frac = mtef_template(14, mtef_line(numerator), mtef_line(mtef_text("n")))
    sub = mtef_template(15, mtef_line(mtef_text("i")), mtef_null_line(), variation=1)
    items = [mtef_equation(frac, mtef_text("-"), prime, sub, mtef_text("+1")),
             mtef_equation(mtef_char("x", embellishments=(9, 5)), mtef_text("+1")),
             mtef_equation(numerator[:-1]), mtef_equation(mtef_char("x", embellishments=(9,) * 65))]
    sample = out / "equation.doc"
    sample.write_bytes(build_equation_doc(list(enumerate(items, 1000)), preview_storage_ids=set(range(1000, 1004))))
    run("convert", sample, "-o", out / "equation.md")
    text = (out / "equation.md").read_text()
    expected = [r"\frac{I''}{n}-x'_{i}+1", r"\widehat{x}'+1"]
    assert re.findall(r"\$\$\n(.*?)\n\$\$", text) == expected
    assert text.count("![](") == 2
    return {"latex": expected, "fallback": 2}


def tables(run, out):
    """按物理页核对模型、语义层、公共 HTML 的文字及行列跨度。"""
    import docvortex
    src = ROOT / "crates/docvortex-flash/tests/fixtures/filled.pdf"
    run("bundle", src, "-o", out / "filled")
    run("export", out / "filled", "--formats", "html,markdown,pdf", "-o", out / "public")
    model = json.loads((out / "filled/model.json").read_bytes())["pages"]
    middle = json.loads((out / "filled/middle.json").read_bytes())["pages"]
    public = html.parse(str(out / "public/document.html")).xpath("//table")
    reference = docvortex.parse(src).middle_json.to_dict()["pages"]
    assert len(model) == len(middle) == len(public) == len(reference) == 8

    def cells(table):
        """只用独立 HTML 解析器提取单元内容和实际跨度。"""
        return [[(c.text_content(), c.get("rowspan"), c.get("colspan")) for c in row] for row in table.xpath(".//tr")]

    rows = []
    for m, doc, table, ref in zip(model, middle, public, reference):
        body = doc["blocks"][0]["content"][0]
        expected = ref["blocks"][0]["content"][0]["content"]
        assert m[0]["content"] == body["content"]
        assert cells(table) == cells(html.fromstring(expected)) == cells(html.fromstring(body["content"]))
        assert table.text_content().count("A-000") == 1
        rows.append(len(cells(table)))
    assert rows == [5] * 4 + [4] * 4
    return rows


def check_images(run, out, bench):
    """逐一核对整本插图、噪点回归及实际四种写入器的 JPEG 载荷。"""
    from docvortex.foundation.image_encoding import encode_webp_for_export
    fixture = out / "images-test"
    fixture.mkdir()
    noise = fixture / "noise.webp"
    Image.frombytes("RGB", (320, 240), Random(0).randbytes(320 * 240 * 3)).save(noise, "WEBP", quality=90, method=0)
    source = fixture / "sample.html"
    source.write_text('<html><body><table><tr><td><img src="noise.webp"></td></tr></table></body></html>')
    run("convert", source, "--formats", "markdown,html,structured_content,latex,docx,epub,pdf", "-o", out / "noise")
    assert next((out / "noise/images").glob("*.webp")).read_bytes() == noise.read_bytes()
    formats = ("docx", "pdf", "epub", "tex")
    with Image.open(noise) as im:
        expected = encode_webp_for_export(im, noise.read_bytes()).data
    for ext in formats:
        _, _, dim, data = exports(out / "noise", ext)
        assert dim == {(320, 240): 1} and data == {sha256(expected).hexdigest()}, ext
    assets = sorted((BUNDLE / "images").glob("*.webp"))
    assert len(assets) == 420
    for f in assets:
        shutil.copyfile(f, fixture / f.name)
    source.write_text("<html><body>" + "".join(f'<p><img src="{p.name}"></p>' for p in assets) + "</body></html>")
    run("convert", source, "--format", "latex", "-o", out / "all/guide.tex")
    reference, scores = set(), []
    for path in assets:
        with Image.open(path) as im:
            jpeg = encode_webp_for_export(im, path.read_bytes()).data
            reference.add(sha256(jpeg).hexdigest())
            with Image.open(BytesIO(jpeg)) as decoded:
                assert decoded.size == im.size and all(v[1:3] == (1, 1) for v in decoded.layer)
                diff = ImageChops.difference(decoded, im)
                mse = sum(ImageStat.Stat(diff).sum2) / (im.width * im.height * 3)
                scores.append((10 * math.log10(255**2 / mse) if mse else math.inf, path.name))
    actual = {sha256(p.read_bytes()).hexdigest() for p in (out / "all/images").glob("*.jpg")}
    assert actual == reference
    result = {"unique_images": len(actual), "noise_jpeg_bytes": len(expected), "psnr_min": min(scores),
              "psnr_median": statistics.median(s for s, _ in scores)}
    if bench:
        for ext in formats:
            old, before, dims, _ = exports(bench / "old", ext)
            new, after, sizes, images = exports(bench / "new", ext)
            assert before == after and dims == sizes and images <= reference and len(images) == sum(sizes.values()), ext
            if ext == "pdf":
                assert len(before) == 392
            result[ext] = dict(old=old, new=new, count=len(images), reduction=round(100*(1-new/old), 2))
    return result


def main():
    """使用新建的独立目录存放核对结果，避免读取其他版本的输出。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--bench", type=Path)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True)
    oracle(out / "oracle")
    env = {"PATH": "/nonexistent", "HOME": str(out)}
    if not (args.cli.resolve().parents[1] / "lib").is_dir():
        env["DOCVORTEX_RUNTIME_DIR"] = str(ROOT / "output/runtime")

    def run(*argv):
        """产品运行时只允许本机原生依赖。"""
        subprocess.run([args.cli.resolve(), *argv], check=True, env=env, stdout=subprocess.DEVNULL)

    report = {"tag": REV, "cli": sha256(args.cli.read_bytes()).hexdigest()}
    if args.bench:
        assert json.loads((args.bench / "runs.json").read_text())["cli"]["new"] == report["cli"]
    report["equations"] = equations(run, out)
    report["rows"] = tables(run, out)
    report["images"] = check_images(run, out, args.bench)
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
