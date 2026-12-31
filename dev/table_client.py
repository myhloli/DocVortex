"""用 SDK 说明里的代码直接消费页面、表格区和图像接口。原版只在外部验收进程运行。"""

from collections import Counter
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import shutil
import subprocess

from PIL import Image
from loguru import logger
from docvortex.document.pdf import PDFDocument
from docvortex.analyzers.pdf import PDFTableRecoveryError, prepare_table_page, recover_table_region
from offline import ROOT, digest, run, validate_guards

ORACLE = ROOT / "output/oracle"


def cases():
    """读取 v0.11.2 的原始文档与表格框。在同一页插入旋转、小区域和重复请求。"""
    records = json.loads((ORACLE / "inputs.json").read_bytes())
    for path in sorted(ORACLE.glob("reference/pdf-*/bundle/middle.json")):
        key = path.parent.parent.name
        pages = {}
        for page in json.loads(path.read_bytes())["pages"]:
            boxes = [b["bbox"] for b in page["blocks"] if b["type"] == "table"]
            if boxes:
                pages[page["page_idx"]] = [(a, b) for b in boxes for a in (0, 90, 180, 270)] + [
                    (0, [0, 0, 0.01, 0.01]),
                    (0, boxes[0]),
                ]
        if pages:
            source = ORACLE / "inputs" / records[key]["path"]
            assert digest(source) == records[key]["sha256"]
            yield key, source, pages


def compare(work, doc, index, requests, lines):
    """按相同顺序核对旧接口的 HTML、来源、可信度、原始诊断、异常与图像像素。"""
    page = doc[index]
    prepared = prepare_table_page(page, snapshot=page.get_snapshot())
    name, num, w, h, count = next(lines)
    assert (name, int(num), int(count)) == ("page", index, len(requests))
    assert (float(w), float(h)) == page.size
    width, height = page.size
    for i, (angle, box) in enumerate(requests):
        l, t, r, b = box
        point = (l * width, t * height, r * width, b * height)
        kind, pos, order, *detail = next(lines)
        assert (int(pos), int(order)) == (index, i)
        stem = work / f"p{index}-r{i}"
        try:
            table = recover_table_region(prepared, point, angle=angle)
        except PDFTableRecoveryError as exc:
            assert kind == "error" and detail == [str(exc)]
        else:
            if table is None:
                assert kind == "none" and not detail
            else:
                assert kind == "table" and len(detail) == 3
                src, confidence, size = detail
                assert (src, float(confidence), int(size)) == (
                    table.source,
                    table.confidence,
                    len(table.diagnostics),
                )
                assert stem.with_suffix(".html").read_bytes() == table.html.encode()
                assert stem.with_suffix(".txt").read_bytes() == "\n".join(table.diagnostics).encode()
        expected = doc.render_image(index, bbox=box, scale=1.25, image_format="png")
        with Image.open(BytesIO(expected.data)) as ref, Image.open(stem.with_suffix(".png")) as image:
            assert image.format == "PNG" and image.size == ref.size
            pixels = image.convert("RGB").tobytes()
            assert pixels == ref.convert("RGB").tobytes()
        yield kind, detail if kind == "error" else None, sha256(pixels).hexdigest()


def check(base, app, cmd, env, target, config):
    """在公开示例所在的同级应用中按 SDK 自带锁定配置编译，再单独复制原件逐份验收。"""
    logger.remove()
    sample = (base / "README.md").read_text().split("```rust\n")[2].split("```")[0]
    code = app / "src/bin/table-client"
    code.mkdir(parents=True)
    (code / "regions.rs").write_text(sample)
    shutil.copyfile(Path(__file__).with_suffix(".rs"), code / "main.rs")
    subprocess.run(
        [*cmd, "build", "--bin", "table-client", "--release", "--offline", "--locked", "--config", config],
        cwd=app,
        env=env,
        check=True,
    )
    binary = target / "release/table-client"
    runtime = app / "runtime"
    worker = runtime / "bin/docvortex-pdf-worker"
    validate_guards(app, [binary, worker])
    counts = Counter()
    files = {}
    errors = []
    for key, source, pages in cases():
        folder = app / "samples" / key
        folder.mkdir(parents=True)
        shutil.copyfile(source, folder / "sample.pdf")
        tasks = folder / "tasks.txt"
        tasks.write_text(
            "".join(
                f"{page}" + "".join(f" {angle} " + " ".join(map(str, box)) for angle, box in items) + "\n"
                for page, items in pages.items()
            )
        )
        output = run(folder, binary, worker, runtime, "sample.pdf")
        lines = iter(row.split("\t") for row in output.splitlines())
        crops = sha256()
        with PDFDocument(source.read_bytes()) as doc:
            for page, items in pages.items():
                counts.update(pages=1, regions=(len(items) - 2) // 4)
                for i, (kind, detail, rgb) in enumerate(compare(folder, doc, page, items, lines)):
                    counts[kind] += 1
                    crops.update(rgb.encode())
                    if detail:
                        errors.append([key, page, i, items[i][0], detail[0]])
        assert next(lines, None) is None
        files[key] = dict(
            pdf=digest(source),
            queries=digest(tasks),
            results=sha256(output.encode()).hexdigest(),
            rgb=crops.hexdigest(),
        )
    counts["documents"] = len(files)
    report = dict(
        client=digest(binary),
        example=digest(code / "regions.rs"),
        files=files,
        counts=dict(counts),
        errors=errors,
    )
    verify(report)
    print("external table and image client", report["counts"], flush=True)
    return report


def verify(report):
    """固定实测覆盖和错误位置，防止错误被合并成空结果或成为错误的高置信度表格。"""
    assert report["counts"] == dict(documents=25, pages=160, regions=193, table=462, none=629, error=1)
    assert report["errors"] == [["pdf-027", 49, 1, 90, "ambiguous cell writing direction"]]
    assert len(report["files"]) == 25
    assert {key: digest(src) for key, src, _ in cases()} == {
        key: item["pdf"] for key, item in report["files"].items()
    }
    sample = (ROOT / "docs/sdk.md").read_text().split("```rust\n")[2].split("```")[0]
    assert report["example"] == sha256(sample.encode()).hexdigest()
    return dict(
        counts=report["counts"],
        errors=report["errors"],
        example=report["example"],
        sha256=sha256(json.dumps(report, sort_keys=True).encode()).hexdigest(),
    )
