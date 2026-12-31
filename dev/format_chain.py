"""以跨项目原件独立重跑解析、错误、Bundle、七种输出和 PDF 逐页验收。"""

from argparse import ArgumentParser
from collections import Counter
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile
from unittest.mock import patch

from loguru import logger
from docvortex.analyzers.native.office.errors import LegacyOfficeEncryptedError

sys.path.insert(0, str(Path(__file__).resolve().parent))
from package import VERSION
import check_chain
from check_pdf import fingerprint
from oracle import ROOT, read, dump, digest
import oracle
import pdf_readback as pdf
from verify_upstream import identity


OUT = ROOT / "output"
BASE = OUT / "format-extra"
FROZEN = BASE / "frozen"
SOURCES = ROOT / "migration/format-cross-inputs.json"
LEDGER = ROOT / "migration/format-cross-macos-arm64.json"
BIN = ROOT / "target/release"


def inputs():
    """沿用外部项目原始扩展名排序，mht 以公开接口的规范后缀 mhtml 传入。"""
    rows = {}
    for i, (sha, source) in enumerate(read(SOURCES).items()):
        ext = Path(source["source"]).suffix[1:].lower()
        key = f"doc-{i:02}-{ext}"
        rows[key] = dict(
            path=key + "." + ext,
            sha256=sha,
            suffix="mhtml" if ext == "mht" else ext,
            named=False,
            context=None,
            group="additional-formats",
            options={},
        )
    assert len(rows) == 33
    return rows


def files(folder):
    """固定原文记录及整个 Bundle 目录，排除旧文件或缺少旁文件。"""
    return {
        str(f.relative_to(folder)): digest(f.read_bytes()) for f in sorted(folder.rglob("*")) if f.is_file()
    }


def capture():
    """原版采集在独立目录完成，完整后才可供复验，不覆盖 M0 的任何冻结文件。"""
    temp = Path(tempfile.mkdtemp(prefix="capture-", dir=BASE))
    (temp / "inputs").mkdir()
    rows = inputs()
    summary = {}
    with patch.object(oracle, "ORACLE", temp):
        for k, case in rows.items():
            shutil.copyfile(OUT / "native/inputs" / case["sha256"], temp / "inputs" / case["path"])
            folder = temp / "reference" / k
            folder.mkdir(parents=True)
            try:
                state = oracle.capture(case, folder, False)
            except LegacyOfficeEncryptedError as e:
                dump(
                    folder / "record.json",
                    dict(error=dict(code=e.code, message=str(e), param=getattr(e, "param", None))),
                )
                state = "error:" + e.code
            summary[k] = dict(status=state, sha256=files(folder))
    dump(temp / "inputs.json", rows)
    dump(temp / "reference/summary.json", summary)
    verify_inputs(temp)
    temp.rename(FROZEN)


def verify_inputs(root):
    """每次复验时从输入字节到基线结果逐文件核对。"""
    rows = inputs()
    assert read(root / "inputs.json") == rows
    summary = read(root / "reference/summary.json")
    assert set(summary) == set(rows)
    for k, case in rows.items():
        sha = case["sha256"]
        assert (
            digest((root / "inputs" / case["path"]).read_bytes())
            == digest((OUT / "native/inputs" / sha).read_bytes())
            == sha
        )
        assert files(root / "reference" / k) == summary[k]["sha256"]
        assert summary[k]["status"] == ("error:encrypted" if k == "doc-19-xls" else "ok")
    return rows


def run(exe, *args):
    """Rust 子进程只接收离线资源目录及不可用的程序搜索路径。"""
    subprocess.run(
        [BIN / exe, *args],
        check=True,
        cwd=ROOT,
        env={"PATH": "/nonexistent", "DOCVORTEX_RUNTIME_DIR": str(OUT / "runtime")},
    )


def verify_pdf(folder, key, binary, source, totals):
    """核验页面几何、逐字回读和链接热区。原版空码位或截断的代理对必须回指两侧协议。"""
    assert binary["metadata"] and binary["counts"][0] == binary["counts"][1] == len(binary["pages"])
    docs = []
    for sha, name in zip(binary["sha"], ("reference.pdf", "pdf/out.pdf"), strict=True):
        assert digest((folder / "products" / key / name).read_bytes()) == sha
        docs.append(read(pdf.CACHE / sha / "record.json"))
    pages = []
    for i, (p, left, right) in enumerate(zip(binary["pages"], *(d["pages"] for d in docs), strict=True)):
        assert p["index"] == i
        for name in ("size", "pixels", "rotation", "images"):
            assert left[name] == right[name], (key, name)
        for a, b in zip(left["links"], right["links"], strict=True):
            if isinstance(a[0], list):
                assert a[0][:2] == b[0][:2] and a[0][4:] == b[0][4:] and a[0][1] == "/XYZ"
                assert max(abs(u - v) for u, v in zip(a[0][2:4], b[0][2:4], strict=True)) < 0.0001
            else:
                assert a[0] == b[0]
            assert max(abs(x - y) for x, y in zip(a[1], b[1], strict=True)) < 0.0001, (
                key,
                a,
                b,
            )
            totals["links"] += 1
        for a, b in zip(left["visible"], right["visible"], strict=True):
            if a != b:
                assert (key, a, b) in {
                    ("doc-08-mht", "ὤ", "🙃"),
                    ("doc-08-mht", "\0", "🎉"),
                    ("doc-32-doc", "\0", "𝛼"),
                }
                assert all(
                    b in json.dumps(read(path)[part]["pages"], ensure_ascii=False)
                    for path in (
                        FROZEN / "reference" / key / "record.json",
                        folder / "parse" / key / "record.json",
                    )
                    for part in ("model", "middle")
                )
                totals["unicode"] += 1
        totals["pages"] += 1
        totals["chars"] += len(left["visible"])
        totals["exact_rgb"] += p["rgb"]
        pages.append(dict(index=i, exact_rgb=p["rgb"], inspection=fingerprint([p, left, right])))
    return dict(source=source, sha=binary["sha"], pages=pages)


def check(folder, rows):
    """所有成功文档都必须从 Rust Bundle 重导七种产物，二进制留存逐项回读记录。"""
    result = read(folder / "compare.json")
    raw = read(folder / "parse/summary.json")
    assert raw["count"] == result["matched"] == result["total"] == len(rows)
    assert set(raw["cases"]) == {v["case"] for v in result["records"]} == set(rows)
    assert raw["mismatches"] == [] and all(v["differences"] == 0 for v in result["records"])
    keys = read(folder / "products/index.json")
    assert len(keys) == 32 and set(rows) - set(keys) == {"doc-19-xls"}
    assert read(folder / "parse/doc-19-xls/record.json") == read(FROZEN / "reference/doc-19-xls/record.json")
    totals = Counter(inputs=len(rows), rejected=1, bundles=len(keys))
    records = {}
    checks = {}
    for k in keys:
        ref = FROZEN / "reference" / k / "record.json"
        row = check_chain.check((folder, k, ref, False, "additional-formats"))
        records[k] = row
        for fmt, p in row["formats"].items():
            assert "diff" not in p and "error" not in p and not p.get("binary", {}).get("differences"), (
                k,
                fmt,
            )
            totals["exports"] += 1
        checks[k] = verify_pdf(folder, k, row["formats"]["pdf"]["binary"], rows[k]["sha256"], totals)
    dump(folder / "results.json", records)
    dump(folder / "readback.json", checks)
    manual = read(LEDGER)
    assert checks == manual["documents"] and manual["counts"] == totals
    reviewed = {f"{k}/{p['index'] + 1}" for k, v in checks.items() for p in v["pages"] if not p["exact_rgb"]}
    assert set(manual["decisions"]) == reviewed and all(manual["decisions"].values())
    assert totals["exports"] == 224 and totals["pages"] == 41 and totals["unicode"] == 3
    return totals


def main():
    """复验结果和所有原始产物按运行编号独立保存，只有全部通过才更新最近成功记录。"""
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--capture", action="store_true")
    args = parser.parse_args()
    logger.remove()
    identity()
    BASE.mkdir(exist_ok=True)
    if args.capture:
        if not FROZEN.exists():
            capture()
        print("frozen", len(verify_inputs(FROZEN)))
        return
    rows = verify_inputs(FROZEN)
    accepted = OUT / "accepted"
    accepted.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="M8-foreign-", dir=accepted))
    print(folder, flush=True)
    run("examples/replay", "--oracle", FROZEN, "--output", folder / "parse")
    run(
        "xtask",
        "compare",
        FROZEN / "reference",
        folder / "parse",
        "--report",
        folder / "compare.json",
        "--rust-version",
        VERSION,
    )
    run("examples/check_chain", "--root", folder)
    counts = check(folder, rows)
    identity()
    evidence = {
        f: digest((folder / f).read_bytes())
        for f in (
            "compare.json",
            "parse/summary.json",
            "products/index.json",
            "readback.json",
            "results.json",
        )
    }
    entry = dict(
        folder=folder.relative_to(ROOT).as_posix(),
        counts=counts,
        checks=evidence,
        ledger=digest(LEDGER.read_bytes()),
        reference=digest((FROZEN / "reference/summary.json").read_bytes()),
    )
    dump(folder / "report.json", entry)
    staging = BASE / (folder.name + ".json")
    dump(staging, entry)
    staging.replace(BASE / "current.json")
    print(counts)


if __name__ == "__main__":
    main()
