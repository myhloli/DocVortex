"""逐区域交叉检查 v0.11.2 与独立应用的返回值和裁片，开发参考进程不参与 Rust 计算。"""

from pathlib import Path
from hashlib import sha256
from collections import Counter
import json, os, shutil, sys, tempfile, subprocess
from PIL import Image

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, sandbox, validate_guards, digest, DIST

folder = Path(os.environ["CLIENT_SPACE"])
binary = folder / "应用/target/release/dv-regions"
runtime = folder / SDK / "runtime"
assert (folder / "sdk-hash").read_text() == digest(DIST / (SDK + ".tar.gz"))
worker = runtime / "bin/docvortex-pdf-worker"
out = Path("actual")
out.mkdir(exist_ok=True)


def pix(path):
    """按解码像素比较图像，允许 PNG 压缩参数不同。"""
    with Image.open(path) as im:
        return list(im.size), sha256(im.convert("RGB").tobytes()).hexdigest()


def compare(key, tasks):
    """读入同一组区域，核对每页尺寸和每次识别、诊断、错误与实际裁片。"""
    src = root / json.loads(Path("old/origins.json").read_bytes())[key]["path"]
    base = out / key
    base.mkdir(exist_ok=True)
    assert digest(src) == tasks["source"]
    rows = tasks["pages"]
    delta = []
    counts = Counter()
    records = {}
    with tempfile.TemporaryDirectory(prefix="表格 " + key + " ") as temp:
        work = Path(temp)
        shutil.copyfile(src, work / "doc.pdf")
        text = ""
        for page, row in rows.items():
            text += page
            for case in row["cases"]:
                text += f" {case['angle']} " + " ".join(map(str, case["bbox"]))
            text += "\n"
        (work / "tasks.txt").write_text(text)
        validate_guards(work, [binary, worker])
        cmd = [*sandbox([binary, worker]), binary, runtime, "doc.pdf"]
        r = subprocess.run(
            cmd,
            cwd=work,
            env={"PATH": "/nonexistent", "HOME": temp, "TMPDIR": temp},
            capture_output=True,
            text=True,
            timeout=180,
        )
        assert not r.returncode, (key, r.returncode, r.stderr[-500:])
        (base / "calls.tsv").write_text(r.stdout)
        calls = r.stdout.splitlines()
        for page, row in rows.items():
            kind, pos, w, h, num = calls.pop(0).split("\t")
            assert (kind, pos, int(num)) == ("page", page, len(row["cases"]))
            if [float(w), float(h)] != row["size"]:
                delta.append([page, "size", row["size"], [w, h]])
            for i, case in enumerate(row["cases"]):
                kind, pos, idx, *extra = calls.pop(0).split("\t")
                p = f"p{page}-r{i}"
                assert (pos, int(idx)) == (page, i) and kind in ("table", "none", "error")
                value = None
                if kind == "table":
                    source, confidence, length = extra
                    diag = (work / (p + ".txt")).read_text().splitlines()
                    assert len(diag) == int(length)
                    value = dict(
                        html=(work / (p + ".html")).read_text(),
                        diagnostics=diag,
                        source=source,
                        confidence=float(confidence),
                    )
                elif kind == "error":
                    value = dict(error=extra[0])
                    assert len(extra) == 1
                counts[kind] += 1
                if value != case["table"]:
                    a, b = case["table"] or {}, value or {}
                    diff = [k for k in sorted(set(a) | set(b)) if a.get(k) != b.get(k)]
                    delta.append([p, case["angle"], case["kind"], diff])
                png = work / (p + ".png")
                prev = Path("old") / key / png.name
                assert digest(prev) == case["png"]
                before = pix(prev)
                assert before[0] == case["crop"]
                after = pix(png)
                if before != after:
                    delta.append([p, "crop", before, after])
                    shutil.copyfile(png, base / png.name)
                else:
                    counts["rgb"] += 1
                records[p] = dict(table=value, size=after[0], rgb=after[1])
        assert not calls
    (base / "results.json").write_text(json.dumps(records, ensure_ascii=False, indent=1))
    print(key, dict(counts), len(delta), str(delta)[:152], flush=True)
    return dict(counts=dict(counts), delta=delta, results=digest(base / "results.json"))


index = json.loads(Path("old/index.json").read_bytes())
report = dict(
    sdk=digest(DIST / (SDK + ".tar.gz")),
    binary=digest(binary),
    source=digest(folder / "应用/src/regions.rs"),
    stats=index["counts"],
    cases={},
)
for key, checksum in index["inputs"].items():
    ref = Path("old") / key / "regions.json"
    assert checksum == digest(ref)
    report["cases"][key] = dict(reference=checksum, **compare(key, json.loads(ref.read_bytes())))
    (out / "report.json").write_text(json.dumps(report, indent=1))
total = Counter()
for item in report["cases"].values():
    total.update(item["counts"])
print("TOTAL", dict(total), sum(len(v["delta"]) for v in report["cases"].values()))
assert not any(c["delta"] for c in report["cases"].values())
