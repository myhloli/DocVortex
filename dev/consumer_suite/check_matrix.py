"""把真实 SDK 纯字节入口依次与原始模型、外置后的两次 Bundle 和相同语料的渲染实物比较。"""

from collections import Counter
from datetime import datetime
from hashlib import sha256
import json, os, re, sys, zipfile
from pathlib import Path
from docvortex.assets import AssetStore
from docvortex.export.bundle import _externalize_model
import docvortex as dv

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, DIST, digest


def read(path):
    """读取完整协议或证据文件，不跳过空值和默认值。"""
    return json.loads(path.read_bytes())


def files(folder):
    """按原路径枚举主件、旁件和归档，拒绝额外或缺失的文件。"""
    return {str(p.relative_to(folder)): digest(p) for p in sorted(folder.rglob("*")) if p.is_file()}


def compare_archive(a, b, kind):
    """核验每个条目的压缩方法和解压字节，仅比较可变生成时间字段的形状和合法性。"""
    with zipfile.ZipFile(a) as x, zipfile.ZipFile(b) as y:
        assert x.testzip() is y.testzip() is None
        assert x.namelist() == y.namelist() and len(set(x.namelist())) == len(y.namelist())
        for n in x.namelist():
            assert x.getinfo(n).compress_type == y.getinfo(n).compress_type
            old, new = x.read(n), y.read(n)
            if kind == "epub" and n == "EPUB/package.opf":
                rx = rb'(<meta property="dcterms:modified">)([^<>]+)(</meta>)'
                for data in (old, new):
                    (match,) = re.findall(rx, data)
                    datetime.strptime(match[1].decode(), "%Y-%m-%dT%H:%M:%SZ")
                old, new = [re.sub(rx, rb"\1\3", data) for data in (old, new)]
            assert old == new, (a, n)
        return len(x.namelist())


assert not sys.flags.optimize
app = read(Path("app.json"))
assert app["sdk"] == digest(DIST / (SDK + ".tar.gz")) and app["source"] == digest(
    Path(__file__).parent / "bin/matrix.rs"
)
m = read(root / "migration/format-evidence.json")["cases"]
totals = Counter()
rows = {}
for k, row in sorted(app["inputs"].items()):
    name = "matrix-" + k
    case = m[name]
    assert case["input"] == row["sha256"]
    products = Path(app["folder"]) / "products" / k
    source = root / case["folder"]
    first = source / "parse" / name
    reference = source / "products" / name
    expected = read(first / "record.json")
    for which in ("model", "middle"):
        assert read(products / ("raw_" + which + ".json")) == expected[which], (k, which)
        totals[which] += 1
    archived = products / "bundle"
    bundle = files(archived)
    assert bundle == files(first / "bundle") == files(products / "roundtrip"), k
    totals["bundles"] += 1
    totals["bundle_files"] += len(bundle)
    old = dv.load_bundle(archived)
    assert old.middle_json.to_dict(skip_defaults=False) == expected["middle"]
    original = AssetStore({n: (archived / n).read_bytes() for n in expected["assets"]})
    assert {n: sha256(v).hexdigest() for n, v in original.items()} == expected["assets"]
    assets = AssetStore(dict(original))
    model = _externalize_model(expected["model"], assets)
    assert read(archived / "model.json") == model == old.model_json.to_dict(skip_defaults=False), k
    assert dict(assets) == dict(old.assets)
    totals["externalized_models"] += int(model != expected["model"])
    totals["original"] += len(original)
    totals["externalized"] += len(assets) - len(original)
    ref = read(reference / "renders.json")
    renders = {}
    assert set(case["exports"]) == set(ref) and len(ref) == 7
    for kind, sha in case["exports"].items():
        folder = products / kind
        present = files(folder)
        actual = present.pop("primary")
        assert ref[kind]["sha256"] == sha
        if kind in ("docx", "epub"):
            packed = reference / kind / ("out." + kind)
            assert digest(packed) == sha
            totals[kind + "_parts"] += compare_archive(folder / "primary", packed, kind)
        else:
            assert sha == actual, (k, kind)
            totals["literal_primary"] += 1
        if kind in ("pdf", "docx", "epub"):
            assert present == ref[kind]["assets"] == {}
        else:
            known = ref[kind]["assets"]
            extra = {s: v for s, v in known.items() if s not in present}
            assert all(
                s in assets and s not in original and sha256(assets[s]).hexdigest() == v
                for s, v in extra.items()
            )
            assert known == {**present, **extra}, (k, kind)
            totals["bundle_extra"] += len(extra)
            totals["sidecars"] += len(present)
        renders[kind] = dict(primary=actual, files=present)
        totals["products"] += 1
    rows[k] = dict(
        folder=case["folder"],
        model=digest(products / "raw_model.json"),
        middle=digest(products / "raw_middle.json"),
        bundle=bundle,
        products=renders,
    )
print("verified", dict(totals))
assert totals["products"] == 147 and totals["bundles"] == 21
Path("verified.json").write_text(
    json.dumps(dict(app=app, verified=dict(totals), rows=rows), ensure_ascii=False, indent=1) + "\n"
)
