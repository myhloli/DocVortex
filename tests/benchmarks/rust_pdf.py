"""在独立进程内测量公开解析和共享 PDF 接口，严格比较完整输出及固定表格区域。"""

from __future__ import annotations

import argparse
from collections import defaultdict
from copy import deepcopy
from dataclasses import asdict
import gc
import hashlib
from importlib.metadata import PackageNotFoundError, version
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time

from pdf_corpus import corpus_manifest, corpus_paths

ROOT = Path(__file__).resolve().parents[2]


def write_json(path: Path, value: object) -> None:
    """将计时之外的完整结果保存为可复核 JSON。"""
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def digest(value: object) -> str:
    """不忽略字段、文字或坐标地计算完整协议摘要。"""
    return hashlib.sha256(json.dumps(value, ensure_ascii=False, sort_keys=True).encode()).hexdigest()


def environment_identity() -> dict:
    """记录解释器和实际依赖版本，阻止环境变化后复用旧计时或内存记录。"""
    dependencies = {}
    for name in (
        "pypdfium2",
        "pypdf",
        "numpy",
        "pydantic",
        "pillow",
        "reportlab",
        "psutil",
        "onnxruntime",
        "onnxruntime-windowsml",
        "mineru-magika",
        "ftfy",
        "fonttools",
        "beautifulsoup4",
        "lxml",
        "nh3",
        "python-docx",
        "pypptx-with-oxml",
        "mammoth",
        "openpyxl",
        "olefile",
        "pylatexenc",
        "latex2mathml",
        "mathml2omml",
        "resvg_py",
        "ziamath",
        "metafile-render",
        "click",
        "loguru",
    ):
        try:
            dependencies[name] = version(name)
        except PackageNotFoundError:
            # 平台互斥依赖也记录缺失状态，后续安装或移除时可识别环境变化。
            dependencies[name] = None
    return {
        "implementation": platform.python_implementation(),
        "python": sys.version,
        "executable": str(Path(sys.executable).resolve()),
        "prefix": str(Path(sys.prefix).resolve()),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "dependencies": dependencies,
    }


def source_identity(package: Path) -> dict:
    """记录真正导入的源码指纹，冻结副本不能借用父目录仓库的 HEAD。"""
    package = package.resolve()
    source_root = package.parents[2]
    marker = source_root / "benchmark-revision.json"
    commit = None
    if marker.is_file():
        commit = json.loads(marker.read_text(encoding="utf-8"))["commit"]
    elif (source_root / ".git").exists():
        commit = subprocess.check_output(["git", "-C", str(source_root), "rev-parse", "HEAD"], text=True).strip()
    # 字体、配置等包内资源同样影响输出；扩展另由 compute 身份校验，缓存字节码不参与源码摘要。
    files = [
        path
        for path in package.parent.rglob("*")
        if path.is_file()
        and "__pycache__" not in path.parts
        and path.suffix not in {".pyc", ".pyo", ".so", ".pyd", ".dll", ".dylib"}
    ]
    if (source_root / "Cargo.toml").is_file():
        files += list((source_root / "rust").rglob("*.rs"))
        files += list((source_root / "rust").rglob("*.toml"))
        files += [
            source_root / name for name in ("Cargo.toml", "Cargo.lock", "setup.py", "pyproject.toml", "rust-toolchain.toml")
        ]
    fingerprint = hashlib.sha256()
    for path in sorted(files):
        fingerprint.update(path.relative_to(source_root).as_posix().encode())
        fingerprint.update(path.read_bytes())
    return {"source_commit": commit, "source_code_sha256": fingerprint.hexdigest()}


def public_output(result) -> dict:
    """统一公开解析结果的完整比较协议，计时和独立 RSS 重放使用相同字段。"""
    return {
        "model": result.model_json.model_dump(mode="json"),
        "middle": result.middle_json.model_dump(mode="json"),
        "assets": {key: hashlib.sha256(value).hexdigest() for key, value in result.assets.items()},
        "diagnostics": [asdict(item) for item in result.diagnostics],
    }


def public_parse_options(file_suffix: str = "pdf", source_context: dict | None = None) -> dict:
    """固定公开字节入口及 HTML 来源；拒绝未冻结的本地资源目录。"""
    options = {"file_suffix": file_suffix, "keep_model_json": True}
    if source_context is not None:
        from docvortex.document.contracts import HtmlSourceContext

        if not isinstance(source_context, dict) or set(source_context) - {"source_uri", "transport_encoding"}:
            raise ValueError("Benchmark source_context only supports source_uri and transport_encoding")
        if any(value is not None and not isinstance(value, str) for value in source_context.values()):
            raise ValueError("Benchmark source_context values must be strings or null")
        options["source_context"] = HtmlSourceContext(**source_context)
    return options


def public_once(payload: bytes, *, file_suffix: str = "pdf", source_context: dict | None = None) -> tuple[dict, dict]:
    """测量完整公开 parse，结果序列化和素材摘要不计入解析耗时。"""
    from docvortex import parse

    options = public_parse_options(file_suffix, source_context)
    started = time.perf_counter()
    result = parse(payload, **options)
    elapsed = time.perf_counter() - started
    return {"parse": elapsed}, public_output(result)


def shared_once(payload: bytes, model: list) -> tuple[dict, dict]:
    """以冻结的 Flash 区域输入分别测量提取、复用、文本物化和表格恢复。"""
    from docvortex.analyzers.pdf import apply_text_evidence, prepare_table_page, prepare_text_evidence, recover_table_region
    from docvortex.document.pdf import PDFDocument

    times = defaultdict(float)
    outputs = []
    with PDFDocument(payload) as document:
        if len(document) != len(model):
            raise ValueError("Frozen region page count differs")
        for index, blocks in enumerate(model):
            page = document[index]
            size = page.size
            tables = [
                (tuple(v * size[i % 2] for i, v in enumerate(b["bbox"])), int(b.get("angle", 0) or 0))
                for b in blocks
                if b["type"] == "table"
            ]
            started = time.perf_counter()
            geometry = page.get_chars_with_geometry()
            times["text_extraction"] += time.perf_counter() - started
            started = time.perf_counter()
            vectors = page.get_vector_geometry()
            times["vector_extraction"] += time.perf_counter() - started
            started = time.perf_counter()
            evidence = prepare_text_evidence(
                page, geometry=geometry, vector_geometry=vectors, table_regions=[b for b, _a in tables]
            )
            times["prepare_text_evidence"] += time.perf_counter() - started
            materialized = deepcopy(blocks)
            started = time.perf_counter()
            apply_text_evidence(materialized, evidence)
            times["apply_text_evidence"] += time.perf_counter() - started
            recovered = []
            if tables:
                started = time.perf_counter()
                prepared = prepare_table_page(page, geometry=geometry, vector_geometry=vectors)
                times["prepare_table_page"] += time.perf_counter() - started
                for bbox, angle in tables:
                    started = time.perf_counter()
                    result = recover_table_region(prepared, bbox, angle=angle)
                    times["recover_table_region"] += time.perf_counter() - started
                    recovered.append(asdict(result) if result is not None else None)
            outputs.append(
                {
                    "styles": [asdict(x) for x in evidence.styles],
                    "links": [asdict(x) for x in evidence.links],
                    "scripts": [asdict(x) for x in evidence.scripts],
                    "blocks": materialized,
                    "tables": recovered,
                }
            )
    times["text_total"] = times["prepare_text_evidence"] + times["apply_text_evidence"]
    times["table_total"] = times["prepare_table_page"] + times["recover_table_region"]
    return dict(times), {"pages": outputs}


def worker(args: argparse.Namespace) -> None:
    """先预热再计时，在计时外验证重复输出，并另跑一轮独立采样内存。"""
    # API 不能撤回初始化事件，必须在导入前禁用上传器；渲染子进程也继承此设置。
    os.environ["ORT_DISABLE_TELEMETRY"] = "1"
    import onnxruntime

    # 关闭与解析无关的后台联网，避免 ORT 遥测线程干扰计时及解释器退出。
    onnxruntime.disable_telemetry_events()
    from loguru import logger
    from docvortex._compute_backend import backend_info
    from docvortex.version import __version__
    import docvortex

    logger.disable("docvortex")
    identity = source_identity(Path(docvortex.__file__))
    environment = environment_identity()
    path = Path(args.worker)
    payload = path.read_bytes()
    source_hash = hashlib.sha256(payload).hexdigest()
    if path.suffix == ".xor":
        key = b"MinerU flash layout fixture"
        payload = bytes(value ^ key[index % len(key)] for index, value in enumerate(payload))
    model = None
    regions_hash = None
    if args.suite == "shared":
        baseline = json.loads((args.flash_baseline / "report.json").read_text(encoding="utf-8"))
        record = next((r for r in baseline["documents"] if r["source_sha256"] == source_hash), None)
        if record is None:
            raise ValueError("Source PDF is missing from the frozen Flash baseline")
        model = json.loads((args.flash_baseline / record["artifact"] / "output.json").read_text(encoding="utf-8"))["model_list"]
        regions_hash = digest(model)
    times = defaultdict(list)
    expected = None
    args.output.mkdir(parents=True, exist_ok=False)
    progress = {
        "path": str(path.resolve()),
        "source_sha256": source_hash,
        "source_package": str(Path(docvortex.__file__).resolve()),
        "compute": backend_info(),
        "environment": environment,
        **identity,
        "status": "timing",
        "onnxruntime_telemetry": "disabled_before_import",
        "onnxruntime_version": onnxruntime.__version__,
        "completed_runs": 0,
    }
    write_json(args.output / "progress.json", progress)
    for run in range(args.runs + 1):
        gc.collect()
        durations, output = public_once(payload) if args.suite == "public" else shared_once(payload, model)
        current = digest(output)
        if expected is not None and current != expected:
            write_json(args.output / f"output-run-{run}-mismatch.json", output)
            progress.update(status="failed", failed_run=run, actual_full_output_sha256=current)
            write_json(args.output / "progress.json", progress)
            raise AssertionError(f"Non-deterministic output: {path}")
        expected = current
        if run == 0:
            first = durations
            # 先保留完整预热输出，后续不稳定时可同时检查参考与失败那一轮的全部字段。
            write_json(args.output / "output.json", output)
        else:
            for stage, value in durations.items():
                times[stage].append(value)
        progress.update(completed_runs=run, first_seconds=first, seconds=dict(times), full_output_sha256=expected)
        write_json(args.output / "progress.json", progress)
    write_json(args.output / "output.json", output)
    page_count = len(output["model"]["pages"] if args.suite == "public" else output["pages"])
    del output
    gc.collect()
    progress["status"] = "timing_complete"
    write_json(args.output / "progress.json", progress)
    record = {
        "path": str(path.resolve()),
        "source_sha256": source_hash,
        "page_count": page_count,
        "source_bytes": len(path.read_bytes()),
        "region_input_sha256": regions_hash,
        "full_output_sha256": expected,
        "first_seconds": first,
        "seconds": dict(times),
        "median_seconds": {key: statistics.median(values) for key, values in times.items()},
        "onnxruntime_telemetry": "disabled_before_import",
        "onnxruntime_version": onnxruntime.__version__,
        "source_version": __version__,
        "source_package": str(Path(docvortex.__file__).resolve()),
        "compute": backend_info(),
        "environment": environment,
        **identity,
    }
    write_json(args.output / "timing-result.json", record)
    print(path.name, record["median_seconds"], flush=True)


def main() -> None:
    """每份文档独立运行，拒绝覆盖报告或比较不同源文件/区域输入。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--flash-baseline", type=Path)
    parser.add_argument("--suite", choices=("public", "shared"), default="public")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--path", type=Path, action="append")
    parser.add_argument("--corpus", choices=("demo", "all"), default="all")
    parser.add_argument("--worker", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.runs < 1 or args.output.exists():
        parser.error("runs must be positive and output must not already exist")
    if args.suite == "shared" and args.flash_baseline is None:
        parser.error("shared benchmarks require --flash-baseline with frozen region inputs")
    # 子进程渲染器另行初始化日志，使用环境变量避免 DEBUG I/O 混入正式计时。
    os.environ["LOGURU_LEVEL"] = "WARNING"
    if args.worker:
        worker(args)
        return
    paths = [path.resolve() for path in args.path] if args.path else corpus_paths(args.corpus)
    args.output.mkdir(parents=True)
    manifest = corpus_manifest(paths)
    write_json(args.output / "corpus.json", manifest)
    records = []
    for index, path in enumerate(paths):
        if manifest[index]["sha256"] != hashlib.sha256(path.read_bytes()).hexdigest():
            raise AssertionError(f"PDF input changed during benchmark: {path}")
        folder = args.output / f"{index:02d}-{path.stem}"
        command = [
            sys.executable,
            str(Path(__file__).resolve()),
            "--worker",
            str(path.resolve()),
            "--output",
            str(folder.resolve()),
            "--suite",
            args.suite,
            "--runs",
            str(args.runs),
        ]
        if args.flash_baseline:
            command += ["--flash-baseline", str(args.flash_baseline.resolve())]
        subprocess.run(command, cwd=ROOT, check=True)
        record = json.loads((folder / "timing-result.json").read_text(encoding="utf-8"))
        config = {
            **record,
            "suite": args.suite,
            "flash_baseline": str(args.flash_baseline.resolve()) if args.flash_baseline else None,
        }
        write_json(folder / "memory-input.json", config)
        progress = json.loads((folder / "progress.json").read_text(encoding="utf-8"))
        progress["status"] = "memory"
        write_json(folder / "progress.json", progress)
        subprocess.run(
            [
                sys.executable,
                str(ROOT / "tests/benchmarks/pdf_memory.py"),
                "--worker",
                str((folder / "memory-input.json").resolve()),
                "--output",
                str((folder / "isolated-memory").resolve()),
            ],
            cwd=ROOT,
            check=True,
        )
        memory = json.loads((folder / "isolated-memory/result.json").read_text(encoding="utf-8"))
        assert memory["equal"] and memory["full_output_sha256"] == record["full_output_sha256"]
        record["memory"] = memory["memory"]
        record["memory_method"] = memory["method"]
        write_json(folder / "result.json", record)
        progress["status"] = "complete"
        write_json(folder / "progress.json", progress)
        record["artifact"] = folder.name
        records.append(record)
    report = {
        "suite": args.suite,
        "backend": "rust",
        "python": sys.version,
        "platform": platform.platform(),
        "git_sha": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "git_status": subprocess.check_output(["git", "status", "--short"], cwd=ROOT, text=True),
        "dependencies": {name: version(name) for name in ("docvortex", "pypdfium2", "pydantic", "numpy")},
        "corpus": args.corpus if not args.path else "explicit",
        "corpus_manifest": manifest,
        "documents": records,
    }
    if args.baseline:
        old = json.loads((args.baseline / "report.json").read_text(encoding="utf-8"))
        if old["suite"] != args.suite or len(old["documents"]) != len(records):
            raise AssertionError("Different benchmark suite or corpus")
        comparisons = []
        for previous, current in zip(old["documents"], records, strict=True):
            if (previous["source_sha256"], previous["region_input_sha256"]) != (
                current["source_sha256"],
                current["region_input_sha256"],
            ):
                raise AssertionError("Different source or frozen region input")
            comparisons.append(
                {
                    "path": current["path"],
                    "equal": previous["full_output_sha256"] == current["full_output_sha256"],
                    "time_ratios": {
                        stage: value / previous["median_seconds"][stage] if previous["median_seconds"][stage] else None
                        for stage, value in current["median_seconds"].items()
                    },
                }
            )
        report["comparisons"] = comparisons
    write_json(args.output / "report.json", report)
    if any(not item["equal"] for item in report.get("comparisons", [])):
        raise SystemExit("Full output differs; inspect saved output.json")


if __name__ == "__main__":
    main()
