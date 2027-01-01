"""用已安装的 DocVortex 对真实语料做解析、导出和 Bundle 回读，按文档记录耗时和峰值内存。"""

from __future__ import annotations

import argparse
import gzip
import json
import platform
import statistics
import subprocess
import sys
import time
from base64 import b64decode
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory

import docvortex
from docvortex.errors import DocumentError

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "tests/fixtures/regression_manifest.json"


def corpus() -> dict:
    """核对受版本控制的样本集合，文件缺失或新增时要求同步核实预期。"""
    expected = json.loads(MANIFEST.read_bytes())
    inputs = {
        p for p in (ROOT / "demo").glob("*/*") if p.is_file() and p.suffix not in {".md", ""} and p.parent.name != "output"
    }
    inputs.update((ROOT / "tests").rglob("*.pdf"))
    paths = {p.relative_to(ROOT).as_posix() for p in inputs}
    if missing := paths.symmetric_difference(expected):
        raise ValueError(f"样本清单与仓库不一致 {sorted(missing)}")
    return expected


def peak_bytes() -> int:
    """测量单文档子进程的峰值驻留内存，统一 Linux、macOS 和 Windows 的单位。"""
    if sys.platform == "win32":
        import psutil

        return psutil.Process().memory_info().peak_wset
    import resource

    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * (1 if sys.platform == "darwin" else 1024)


def verify_payload(original, loaded, assets) -> None:
    """Bundle 会将内嵌图片改为素材引用，按内容比对并严格检查其他字段。"""
    if original == loaded:
        return
    if isinstance(original, list) and isinstance(loaded, list):
        for left, right in zip(original, loaded, strict=True):
            verify_payload(left, right, assets)
    elif isinstance(original, str) and isinstance(loaded, str) and "data:image/" in original:
        from bs4 import BeautifulSoup

        # 富文本中的图片也会外置，逐项核对目标字节，标签及其余字符必须原样保留。
        left = BeautifulSoup(original, "html.parser").find_all("img", src=True)
        right = BeautifulSoup(loaded, "html.parser").find_all("img", src=True)
        for src, dest in zip(left, right, strict=True):
            uri = src["src"]
            if uri.startswith("data:image/"):
                if b64decode(uri.split(",", 1)[1], validate=True) != assets[dest["src"]]:
                    raise ValueError("富文本回读图片不一致")
                original = original.replace(uri, dest["src"])
        if original != loaded:
            raise ValueError("富文本回读内容不一致")
    elif isinstance(original, dict) and isinstance(loaded, dict):
        if original.get("image_base64") and loaded.get("image_path"):
            encoded = original.pop("image_base64")
            if b64decode(encoded.split(",", 1)[-1], validate=True) != assets[loaded.pop("image_path")]:
                raise ValueError("内嵌图片与回读素材不一致")
        if original.keys() != loaded.keys():
            raise ValueError(f"回读字段不一致 {original.keys() ^ loaded.keys()}")
        for key in original:
            verify_payload(original[key], loaded[key], assets)
    else:
        raise ValueError("回读内容不一致")


def convert(path: Path, expected: dict, replay: Path | None) -> dict:
    """对照已发布版本的页数及 OCR 拒绝行为，逐字节复核回读的 Markdown 和素材。"""
    digest = sha256(path.read_bytes()).hexdigest()
    if digest != expected["sha256"]:
        raise ValueError(f"输入文件指纹变化 {path}")
    start = time.perf_counter()
    try:
        result = docvortex.parse(path, keep_model_json=True)
    except DocumentError as exc:
        if expected.get("error") != "ocr" or exc.code != "pdf_ocr_unsupported":
            raise
        return {"sha256": digest, "error": "ocr"}
    parsed = time.perf_counter()
    count = len(result.middle_json.pages)
    if count != expected.get("pages") or result.model_json is None:
        raise ValueError(f"{path} 实际页数 {count}，预期 {expected}")
    with TemporaryDirectory() as tmp:
        work = Path(tmp)
        md = result.export(work / "out.md").path.read_bytes()
        exported = time.perf_counter()
        bundle = work / "result.docvortex"
        result.save_bundle(bundle)
        restored = docvortex.load_bundle(bundle)
        if not md or restored.export(work / "copy/out.md").path.read_bytes() != md:
            raise ValueError(f"Markdown 为空或回读不一致 {path}")
        if restored.model_json is None:
            raise ValueError(f"Bundle 遗失 ModelJson {path}")
        verify_payload(result.model_json.to_dict(), restored.model_json.to_dict(), restored.assets)
        verify_payload(result.middle_json.to_dict(), restored.middle_json.to_dict(), restored.assets)
        if any(restored.assets[key] != data for key, data in result.assets.items()):
            raise ValueError(f"原有素材回读不一致 {path}")
        checked = time.perf_counter()
    if replay is not None:
        folder = replay / "documents" / f"d-{digest[:16]}"
        folder.mkdir(parents=True, exist_ok=True)
        with gzip.open(folder / "middle.json.gz", "wb", compresslevel=1) as stream:
            stream.write(result.middle_json.to_json().encode())
        (folder / "status.json").write_text(json.dumps({"status": "complete", "sha256": digest}), encoding="utf-8")
    return {
        "sha256": digest,
        "pages": count,
        "markdown_sha256": sha256(md).hexdigest(),
        "assets": len(result.assets),
        "parse_ms": (parsed - start) * 1000,
        "export_ms": (exported - parsed) * 1000,
        "bundle_ms": (checked - exported) * 1000,
        "peak_bytes": peak_bytes(),
    }


def measure(path: str, expected: dict, runs: int, replay: Path | None) -> dict:
    """每轮单独启动解释器，避免前一个样本的峰值或缓存污染后一个样本。"""
    command = [sys.executable, "-IB", __file__, "--worker", path, json.dumps(expected)]
    samples = []
    for index in range(runs):
        extra = ["--replay", str(replay)] if replay and not index else []
        output = subprocess.run(command + extra, capture_output=True, timeout=600, check=False)
        if output.returncode:
            raise RuntimeError(f"exit={output.returncode} {output.stderr.decode(errors='replace')[-1600:]}")
        samples.append(json.loads(output.stdout))
    record = samples[0]
    if any(r.get("markdown_sha256") != record.get("markdown_sha256") for r in samples):
        raise ValueError("相同输入多轮 Markdown 内容不同")
    if "error" not in record:
        for key in ("parse_ms", "export_ms", "bundle_ms", "peak_bytes"):
            record[key] = statistics.median(row[key] for row in samples)
    return record


def main() -> None:
    """选择单份、示例或全部输入，保存失败清单并将回归失败传给 CI。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", nargs=2, help=argparse.SUPPRESS)
    parser.add_argument("--output", type=Path, help="新报告的文件名")
    parser.add_argument("--replay", type=Path, help="保存版面评分所需的中间结果")
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--suite", choices=("all", "demo", "pdf"), default="all")
    parser.add_argument("--path", help="单独复验清单中相对仓库根目录的文件")
    args = parser.parse_args()
    if args.worker:
        path, expected = args.worker
        print(json.dumps(convert(ROOT / path, json.loads(expected), args.replay)))
        return
    if args.replay and args.replay.exists():
        parser.error("--replay 必须指向新目录，避免混用历史数据")
    if not args.output or args.output.exists() or args.runs < 1:
        parser.error("请提供未使用的 --output 报告文件名和正整数 --runs")
    cases = corpus()
    if args.path:
        if args.path not in cases or args.suite != "all":
            parser.error("--path 仅接受清单中的文件且不能与子集组合")
        cases = {args.path: cases[args.path]}
    elif args.suite != "all":
        cases = {name: e for name, e in cases.items() if name.startswith("demo/") == (args.suite == "demo")}
    results = {}
    failures = {}
    for name, expected in cases.items():
        try:
            results[name] = measure(name, expected, args.runs, args.replay)
        except (ValueError, RuntimeError, subprocess.TimeoutExpired) as exc:
            failures[name] = str(exc)
            print(name, exc, file=sys.stderr, flush=True)
    report = {
        "docvortex": docvortex.__version__,
        "python": platform.python_version(),
        "platform": platform.platform(),
        "runs": args.runs,
        "documents": results,
        "failures": failures,
    }
    args.output.parent.mkdir(exist_ok=True, parents=True)
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(results)}/{len(cases)}，其中 {sum('error' in x for x in results.values())} 份预期拒绝")
    if failures or not results:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
