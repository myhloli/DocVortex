"""按完整协议和原始消息对照判型和错误行为，只接受 M5 固定的编码对。"""

from collections import Counter
from dataclasses import asdict
from pathlib import Path
from hashlib import sha256
import os, sys, json
from loguru import logger
import docvortex as dv

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from package import VERSION
from offline import digest, SDK, DIST
from check_chain import align_bundle

logger.remove()
assert dv.__version__ == "0.11.2" and not sys.flags.optimize
folder = Path("capture")
app = json.loads(Path("app.json").read_bytes())
assert app["sdk"] == digest(DIST / (SDK + ".tar.gz")) and app["source"] == digest(
    Path(__file__).parent / "bin/retryread.rs"
)
stats = Counter()
rows = {}
issues = []


def load(p):
    """按 UTF-8 完整读取清单。"""
    return json.loads(p.read_bytes())


def evidence(doc):
    """按真实回读后的对象比较素材、声明和完整协议。"""
    return dict(
        model=doc.model_json.to_dict(skip_defaults=False),
        middle=doc.middle_json.to_dict(skip_defaults=False),
        assets={n: sha256(v).hexdigest() for n, v in doc.assets.items()},
        diagnostics=[asdict(x) for x in doc.diagnostics],
    )


def compare(a, b, field):
    """报告首次不一致的字段，不将超长正文输出到控制台。"""
    if a == b:
        return
    if isinstance(a, dict) and isinstance(b, dict) and a.keys() == b.keys():
        key = next(k for k in a if a[k] != b[k])
        return compare(a[key], b[key], field + "." + key)
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        idx = next(i for i in range(len(a)) if a[i] != b[i])
        return compare(a[idx], b[idx], field + "." + str(idx))
    issues.append([label, field, str(a)[:165], str(b)[:165]])


def producer(a, b):
    """版本值只允许固定版和实际 SDK 各自的真实版本，名称仍逐项检查。"""
    assert a["producer"]["version"] == "0.11.2" and b["producer"]["version"] == VERSION
    b["producer"]["version"] = "0.11.2"


def diags(items):
    """从原始诊断的三个字段产生对应不省略的序列。"""
    return "".join(
        str(x["code"])
        + "\0"
        + ("" if x["page_index"] is None else str(x["page_index"]))
        + "\0"
        + x["message"]
        + "\0"
        for x in items
    )


tasks = [r.split("\t") for r in (folder / "tasks.tsv").read_text().splitlines()]
assert len(tasks) == len(app["jobs"]) == {"inputs": 205, "reopen": 105, "html": 84}[Path.cwd().name]
for label, file, *params in tasks:
    assert app["jobs"][label] == digest(
        folder / "inputs" / ("" if Path.cwd().name == "inputs" else label) / Path(file).name
    )
    ref = folder / "reference"
    oracle = load(ref / (label + ".json"))
    observed = folder / "observed" / label
    r = dict(options=params)
    for kind in ["metadata", "parse"]:
        k = kind + "_error"
        err = observed / k
        if k in oracle or err.exists():
            text = err.read_text() if err.exists() else None
            msg = oracle.get(k)
            expected = None if msg is None else "\0".join([msg["code"], msg["param"] or "", msg["message"]])
            compare(expected, text, k)
            r[k] = msg
            stats[k] += 1
            continue
        if kind == "metadata":
            md = load(observed / "metadata")
            producer(oracle["metadata"], md)
            compare(oracle["metadata"], md, kind)
            compare(oracle["suffix"] or "", (observed / "suffix").read_text(), "suffix")
            compare(diags(oracle["diagnostics"]), (observed / "diagnostics").read_text(), "diagnostics")
            r["metadata"] = md["file_suffix"]
            r["original_suffix"] = oracle["suffix"]
        else:
            if "bundle_error" in oracle or (observed / "bundle_error").exists():
                assert oracle["bundle_error"]["kind"] == "ValueError"
                e = (observed / "bundle_error").read_text().split(chr(0))
                compare(["invalid_data", "", oracle["bundle_error"]["message"]], e, "bundle_error")
                a = oracle["raw"]
                assets = (observed / "raw_assets").read_text()
                b = dict(
                    model=load(observed / "raw_model"),
                    middle=load(observed / "raw_middle"),
                    assets={
                        n: digest(observed / ("asset-" + str(i)))
                        for i, n in enumerate(assets.split(chr(0)) if assets else [])
                    },
                )
                r["bundle_error"] = e
                stats["bundle_error"] += 1
            else:
                a = evidence(dv.load_bundle(ref / label / "bundle"))
                b = evidence(dv.load_bundle(observed / "bundle"))
                compare(oracle["parse_diagnostics"], a["diagnostics"], "original_diagnostics")
                stats["bundle_ok"] += 1
            compare(
                diags(oracle["parse_diagnostics"]),
                (observed / "parse_diagnostics").read_text(),
                "parse_diagnostics",
            )
            if a["assets"] != b["assets"]:
                print("media", label, len(a["assets"]), len(b["assets"]), flush=True)
                align_bundle(
                    a,
                    b["assets"],
                    "ofd-real" if a["model"]["metadata"]["file_suffix"] == "ofd" else "office-parts",
                )
                stats["media_reviewed"] += 1
            for fld in ["model", "middle"]:
                producer(a[fld]["metadata"], b[fld]["metadata"])
            compare(a, b, "protocol")
            r["files"] = {
                str(q.relative_to(observed)): digest(q) for q in sorted(observed.rglob("*")) if q.is_file()
            }
            r["pages"] = len(b["middle"]["pages"])
            stats["assets"] += len(b["assets"])
            stats["pages"] += r["pages"]
        stats[kind] += 1
    rows[label] = r
print(dict(stats), "differences", len(issues))
for item in issues[:10]:
    print(str(item)[:190])
Path("comparison.json").write_text(
    json.dumps(dict(app=app, calls=dict(stats), issues=issues, results=rows), ensure_ascii=False, indent=1)
    + "\n"
)
assert not issues
