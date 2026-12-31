"""独立 SDK 的区域回读以排除主批次 25 份原件后的独立表格样本为准，原件和识别结果均只读。"""

from pathlib import Path
from hashlib import sha256
import zlib
from collections import Counter
from dataclasses import asdict
import os, sys, json
import docvortex as dv
from docvortex.document.pdf import PDFDocument
from docvortex.analyzers.pdf import prepare_table_page, recover_table_region, PDFTableRecoveryError
from loguru import logger

logger.remove()
assert dv.__version__ == "0.11.2" and Path(dv.__file__).is_relative_to(Path(sys.prefix))
base = Path(os.environ["PROJ"]) / "output/oracle"
ref = json.loads((base / "inputs.json").read_bytes())
inputs = {}
corpus = base.parent / "native/pdf/models"
out = Path("old")
counts = Counter()


def save(path, value):
    """每份文档落盘后才完成检查点，缺项或重复项均需显式处理。"""
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False, indent=1))
    tmp.replace(path)


def digest(raw):
    """保留原始输入和解码资源的内容摘要。"""
    return sha256(raw).hexdigest()


def capture(key, pages):
    """每页只提取一次真实快照。除 4 个角度，还包含小裁片和首个区域的重复调用。"""
    folder = out / key
    folder.mkdir(parents=True, exist_ok=True)
    original = (base.parents[1] / inputs[key]["path"]).read_bytes()
    assert digest(original) == inputs[key]["sha256"]
    result = dict(source=digest(original), pages={})
    with PDFDocument(original) as doc:
        for row in pages:
            boxes = row["blocks"]
            if not boxes:
                continue
            pi = row["page_idx"]
            page = doc[pi]
            w, h = page.size
            cases = []
            prepared = prepare_table_page(page, snapshot=page.get_snapshot())
            for i, (box, a, kind) in enumerate(
                [
                    *(
                        (b, a, "source" if a in row["blocks"][b] else "turn")
                        for b in boxes
                        for a in (0, 90, 180, 270)
                    ),
                    ([0, 0, 0.01, 0.01], 0, "corner"),
                    (next(iter(boxes)), 0, "replay"),
                ]
            ):
                l, t, r, b = box
                assert 0 <= l < r <= 1 and 0 <= t < b <= 1
                try:
                    table = recover_table_region(prepared, (l * w, t * h, r * w, b * h), angle=a)
                    result_table = None if table is None else asdict(table)
                except PDFTableRecoveryError as exc:
                    result_table = dict(error=str(exc))
                    print("recovery_error", key, pi, i, box, a, str(exc), flush=True)
                name = folder / f"p{pi}-r{i}.png"
                preview = doc.render_image(pi, bbox=box, scale=1.25, image_format="png")
                name.write_bytes(preview.data)
                cases.append(
                    dict(
                        bbox=box,
                        angle=a,
                        kind=kind,
                        table=result_table,
                        crop=[preview.width, preview.height],
                        png=digest(preview.data),
                    )
                )
            assert cases[0]["table"] == cases[-1]["table"] and cases[0]["png"] == cases[-1]["png"]
            result["pages"][str(pi)] = dict(size=[w, h], cases=cases)
    save(folder / "regions.json", result)
    return result


index = {}
seen = {r["sha256"] for r in ref.values() if r["group"] == "pdf"}
grouped = {}
for row in json.loads((corpus / "index.json").read_bytes()):
    if "records" not in row or row["sha"] in seen:
        continue
    file = corpus / row["key"] / "model.json.zlib"
    raw = zlib.decompress(file.read_bytes())
    assert digest(raw) == row["records"]["model"]
    for pi, blocks in enumerate(json.loads(raw)):
        for block in blocks:
            if block["type"] != "table":
                continue
            entry = grouped.setdefault(
                row["sha"], dict(key=row["key"], path=row["path"], pages={}, records=[])
            )
            entry["records"].append([row["key"], pi, block["bbox"], block.get("angle", 0)])
            entry["pages"].setdefault(pi, {}).setdefault(tuple(block["bbox"]), set()).add(
                block.get("angle", 0)
            )
for sha, entry in grouped.items():
    key = entry["key"]
    inputs[key] = dict(path=entry["path"], sha256=sha, records=entry["records"])
    pages = [dict(page_idx=n, blocks=p) for n, p in sorted(entry["pages"].items())]
    dest = out / key / "regions.json"
    result = capture(key, pages)
    index[key] = digest(dest.read_bytes())
    counts.update(documents=1, pages=len(result["pages"]))
    for p in result["pages"].values():
        for c in p["cases"]:
            counts[c["kind"]] += 1
            if c["table"] is not None:
                counts[c["kind"] + ("_error" if "error" in c["table"] else "_table")] += 1
    print(key, dict(counts), flush=True)
assert counts["documents"] == len(grouped)
save(out / "index.json", dict(inputs=index, counts=dict(counts)))
save(out / "origins.json", inputs)
