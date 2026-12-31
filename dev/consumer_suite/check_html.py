"""对照导出正文里的显式图片和内嵌图像，核对原始问题文件在再次保存后的资产字节。"""

from pathlib import Path
from hashlib import sha256
from collections import Counter
import json, base64
from lxml import html
from urllib.parse import unquote

root = Path("capture")
cases = json.loads(Path("comparison.json").read_bytes())["results"]
results = {}
counts = Counter()
for variant, row in cases.items():
    k, kind = variant.split("-", 1)
    data = root / "inputs" / variant
    if kind == "pdf-txt":
        assert row["pages"] > 0
        pages = json.loads((root / "observed" / variant / "bundle/middle.json").read_bytes())["pages"]
        assert pages and all(pg["blocks"] for pg in pages)
        counts["pdf_pages"] += len(pages)
        continue
    if kind != "standalone":
        continue
    assert not any(s in row for s in ("bundle_error", "parse_error"))
    assert [f.name for f in data.iterdir()] == ["out.html"]
    src = root / "inputs" / (k + "-from-bundle")
    a, b = [
        html.fromstring((folder / "out.html").read_bytes().decode()).xpath("//img/@src")
        for folder in (src, data)
    ]
    assert len(a) == len(b)
    records = []
    for n, r in zip(a, b, strict=True):
        assert r.startswith("data:") and ";base64," in r
        payload = base64.b64decode(r.split(",", 1)[1], validate=True)
        original = (
            (src / unquote(n)).read_bytes()
            if not n.startswith("data:")
            else base64.b64decode(n.split(",", 1)[1], validate=True)
        )
        assert payload == original
        h = sha256(original).hexdigest()
        record = {"sha256": h, "size": len(payload)}
        if n in ("images/page_2_table_image_32_1.gif", "images/page_0_table_image_1_1.jpg") and k in (
            "docx",
            "xlsx",
        ):
            for side in ("observed", "reference"):
                directory = root / side / variant / "bundle"
                checks = json.loads((directory / "manifest.json").read_bytes())["assets"]
                matching = [s["path"] for s in checks if s["sha256"] == h and "_table_image_" in s["path"]]
                assert matching and all((directory / path).read_bytes() == original for path in matching)
                record[side] = matching
            counts["tables"] += 1
        records.append(record)
        counts["src"] += 1
    results[k] = records
    counts["html"] += 1
print(counts)
assert counts["html"] == 21 and counts["pdf_pages"] == 58 and counts["tables"] == 2
Path("images.json").write_text(json.dumps(dict(counts=counts, rows=results), indent=1) + "\n")
