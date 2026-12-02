"""长图分页的独立进程基准；测量脚本不进入 DocVortex 运行依赖。"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time
import traceback


def _write(path: Path, value: object) -> None:
    """原子保存完整测量记录，失败和重复运行使用不同路径。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")
    temporary.replace(path)


def _sha(path: Path) -> str:
    """分块计算脚本与输入身份，不额外物化完整大文件。"""
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _peak_rss() -> int:
    """将独立工作进程的操作系统峰值 RSS 统一为字节，不使用 Python 堆代替。"""
    if sys.platform == "win32":
        import psutil

        memory = psutil.Process().memory_info()
        return int(getattr(memory, "peak_wset", memory.rss))
    import resource

    raw = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return int(raw if sys.platform == "darwin" else raw * 1024)


def _rss() -> int:
    """读取当前驻留内存，供原生规划独立工作集与整进程峰值分别报告。"""
    import psutil

    return psutil.Process().memory_info().rss


@contextmanager
def _instrument_prepare(codec, backend, timings: dict):
    """只在本次子进程包装已有阶段，保持实际公开入口及原生算法不变。"""
    original_normalize = codec._normalized_image
    original_hash = codec._pixel_sha256
    original_encode = codec._encode_pdf
    original_native = backend.get_native
    native = original_native()

    @contextmanager
    def normalized(*args, **kwargs):
        """测量进入规范图上下文前的解码/转正/合成，并单列退出清理。"""
        started = time.perf_counter()
        entered = None
        try:
            with original_normalize(*args, **kwargs) as value:
                timings["decode_normalize_seconds"] += time.perf_counter() - started
                entered = True
                try:
                    yield value
                finally:
                    started = time.perf_counter()
        finally:
            key = "normalization_cleanup_seconds" if entered else "decode_normalize_seconds"
            timings[key] += time.perf_counter() - started

    def pixel_hash(*args, **kwargs):
        """单列规范像素摘要耗时，防止把重复身份检查隐藏在编码统计中。"""
        started = time.perf_counter()
        try:
            return original_hash(*args, **kwargs)
        finally:
            timings["pixel_hash_seconds"] += time.perf_counter() - started

    def encode(*args, **kwargs):
        """测量真实 PDF 编码，扣除已单列的内层像素摘要以避免重复加总。"""
        before_hash = timings["pixel_hash_seconds"]
        started = time.perf_counter()
        try:
            return original_encode(*args, **kwargs)
        finally:
            elapsed = time.perf_counter() - started
            timings["encode_pdf_seconds"] += elapsed - (timings["pixel_hash_seconds"] - before_hash)

    class NativeTimer:
        """保留原生对象其余属性，仅包装一个批量规划调用。"""

        def __getattr__(self, name):
            """将未测量的原生能力按原样转发，不添加运行时回退。"""
            return getattr(native, name)

        def image_partition_plan(self, *args, **kwargs):
            """记录规划与原分辨率安全复核的合计耗时，二者目前处于同一 FFI 调用。"""
            started = time.perf_counter()
            try:
                return native.image_partition_plan(*args, **kwargs)
            finally:
                timings["native_planning_and_check_seconds"] += time.perf_counter() - started

    timer = NativeTimer()

    def timed_native():
        """返回当前子进程的测量代理，不跨进程或持久修改包状态。"""
        return timer

    codec._normalized_image = normalized
    codec._pixel_sha256 = pixel_hash
    codec._encode_pdf = encode
    backend.get_native = timed_native
    try:
        yield
    finally:
        codec._normalized_image = original_normalize
        codec._pixel_sha256 = original_hash
        codec._encode_pdf = original_encode
        backend.get_native = original_native


def worker(args: argparse.Namespace) -> int:
    """每个工作进程只执行一次转换或规划，保留成功、明确拒绝和异常的完整测量。"""
    from collections import defaultdict
    import docvortex
    from docvortex import _compute_backend as backend

    record = {
        "kind": args.kind,
        "executable": sys.executable,
        "package_path": docvortex.__file__,
        "package_version": docvortex.__version__,
        "native": backend.backend_info(),
        "input_sha256": _sha(args.input),
        "input_bytes": args.input.stat().st_size,
        "pid": os.getpid(),
        "timings": {},
        "status": "failed",
    }
    timings = defaultdict(float)
    started = None
    try:
        _peak_rss()
        read_started = time.perf_counter()
        data = args.input.read_bytes()
        record["input_read_seconds"] = time.perf_counter() - read_started
        if args.kind == "legacy":
            from docvortex.document.pdf import PDFDocument
            import inspect

            record["preparation_module_sha256"] = _sha(Path(inspect.getfile(PDFDocument)))
            record["rss_before_operation_bytes"] = _rss()
            started = time.perf_counter()
            document = PDFDocument.from_image(data)
            try:
                output = document.bytes
                record["operation_seconds"] = time.perf_counter() - started
                record["page_count"] = document.page_count
                record["output_bytes"] = len(output)
                record["output_sha256"] = hashlib.sha256(output).hexdigest()
                record["status"] = "completed"
            finally:
                document.close()
        else:
            from docvortex.document import image_pagination as codec

            record["preparation_module_sha256"] = _sha(Path(codec.__file__))
            config = json.loads(args.config.read_text()) if args.config else {}
            options = codec.ImagePaginationOptions(**config)
            if args.kind == "planning":
                if args.width <= 0 or args.height <= 0 or len(data) != args.width * args.height * 3:
                    raise ValueError("Raw planning input does not match RGB geometry")
                if args.width * args.height > options.max_source_pixels:
                    raise codec.ImagePaginationLimitError("Planning input exceeds max_source_pixels")
                native = backend.get_native()
                record["rss_before_operation_bytes"] = _rss()
                record["peak_rss_before_operation_bytes"] = _peak_rss()
                started = time.perf_counter()
                cuts, tall, short, summary, table_boundaries, soft_boundaries = native.image_partition_plan(
                    data,
                    args.width,
                    args.height,
                    options.target_aspect_ratio,
                    options.max_analysis_pixels,
                    options.max_candidates,
                    options.max_search_edges,
                    options.max_pages,
                    max_page_height=options.max_page_height_px,
                )
                record["operation_seconds"] = time.perf_counter() - started
                record.update(
                    page_count=len(cuts) - 1, cuts=cuts, tall=tall, short=short, native_summary=summary,
                    table_boundaries=table_boundaries, soft_boundaries=soft_boundaries, status="completed"
                )
                record["planning_peak_increment_bytes"] = max(0, _peak_rss() - record["rss_before_operation_bytes"])
            else:
                with _instrument_prepare(codec, backend, timings):
                    record["rss_before_operation_bytes"] = _rss()
                    started = time.perf_counter()
                    prepared = codec.prepare_image_pdf(data, pagination=options)
                    record["operation_seconds"] = time.perf_counter() - started
                record.update(
                    page_count=prepared.plan.page_count,
                    output_bytes=len(prepared.pdf_bytes),
                    output_sha256=prepared.pdf_sha256,
                    plan_sha256=prepared.plan.sha256,
                    partition_status=prepared.plan.status,
                    cuts=prepared.plan.cuts,
                    status="completed",
                )
                timings["other_preparation_seconds"] = max(0, record["operation_seconds"] - sum(timings.values()))
    except Exception as exc:
        if started is not None:
            record["operation_seconds"] = time.perf_counter() - started
        record.update(
            status="resource_limit" if type(exc).__name__ == "ImagePaginationLimitError" else "failed",
            error=f"{type(exc).__name__}: {exc}",
            traceback=traceback.format_exc(),
        )
    finally:
        record["timings"] = dict(timings)
        try:
            record["process_peak_rss_bytes"] = _peak_rss()
        except RuntimeError as exc:
            record["measurement_error"] = str(exc)
        _write(args.output, record)
    return 0 if record["status"] in {"completed", "resource_limit"} else 1


def _distribution(values: list[float]) -> dict:
    """用中位数和最近秩 P95 汇总，少量样本时不虚构连续分布精度。"""
    ordered = sorted(values)
    return {
        "count": len(ordered),
        "median": statistics.median(ordered),
        "p95": ordered[math.ceil(0.95 * len(ordered)) - 1],
        "min": ordered[0],
        "max": ordered[-1],
        "p95_method": "nearest_rank",
    }


def _assess_v2_performance(summaries, samples, metadata, policy):
    """按第二版策略裁决普通图的二选一时延门槛和四千万像素转换的耗时、内存。"""
    gates = policy["hard_gates"]["performance"]
    samples_by_id = {sample["sample_id"]: sample for sample in samples}
    failures = []
    checked = 0
    for summary in summaries:
        sample_id = summary["sample_id"]
        candidate = summary["variants"]["candidate"]
        if not candidate["measurement_ok"]:
            failures.append({"sample_id": sample_id, "reason": "measurement_failed"})
            continue
        if metadata["mode"] != "pagination":
            continue
        if samples_by_id[sample_id]["category"] == "normal" or candidate.get("partition_statuses") == ["not_needed"]:
            checked += 1
            observed = {"max_relative_overhead": summary.get("median_relative_overhead"),
                        "max_absolute_overhead_ms": summary.get("median_absolute_difference_ms")}
            passed = any(all(observed[key] is not None and
                             (observed[key] <= bound or math.isclose(observed[key], bound, rel_tol=1e-12))
                             for key, bound in alternative.items())
                         for alternative in gates["not_needed_latency_any_of"])
            if not passed:
                failures.append({"sample_id": sample_id, "reason": "ordinary_image_latency", **observed})
        if summary["pixel_count"] == 40_000_000:
            checked += 1
            for metric, key in (("operation_seconds", "input_40mp_max_end_to_end_seconds"),
                                ("process_peak_rss_bytes", "input_40mp_max_process_peak_rss_bytes")):
                actual = candidate.get(metric, {}).get("max")
                if actual is None or actual > gates[key]:
                    failures.append({"sample_id": sample_id, "reason": "budget_exceeded_or_missing",
                                     "metric": metric, "actual": actual, "limit": gates[key]})
    return {"status": "hard_failed" if failures else "passed_for_measured_inputs" if checked else "no_applicable_performance_gates",
            "hard_failures": failures, "soft_targets_unmet": [], "scaling_checks": [], "final_acceptance": False}


def assess_budgets(summaries: list[dict], samples: list[dict], metadata: dict, budgets: dict) -> dict:
    """依据事先冻结的机器预算裁决，普通图5%软目标单列，不用通过硬预算掩盖它。"""
    if budgets.get("schema_version") == 2:
        return _assess_v2_performance(summaries, samples, metadata, budgets)
    failures = []
    soft = []
    scaling = []
    for key in ("platform", "machine", "logical_cpus", "physical_memory_bytes"):
        if metadata.get(key) != budgets["hardware"].get(key):
            failures.append({"reason": "hardware_mismatch", "field": key})
    records = {sample["sample_id"]: sample for sample in samples}
    for summary in summaries:
        sample = records[summary["sample_id"]]
        candidate = summary["variants"]["candidate"]
        identity = {"sample_id": summary["sample_id"]}
        if not candidate["measurement_ok"]:
            failures.append({**identity, "reason": "measurement_failed"})
            continue
        if metadata["mode"] == "planning":
            policy = budgets["native_planning"]
            scale = max(1, summary["pixel_count"] / 40_000_000)
            limits = {
                "operation_seconds": {
                    "median": policy["median_seconds_per_40mp"] * scale,
                    "p95": policy["p95_seconds_per_40mp"] * scale,
                },
                "planning_peak_increment_bytes": {"max": policy["incremental_peak_bytes"]},
            }
        elif sample.get("expected_preparation_status") == "resource_limit":
            policy = budgets["source_limit_rejection"]
            if summary["pixel_count"] <= policy["decoded_pixel_limit"]:
                failures.append({**identity, "reason": "non_source_limit_budget_not_defined"})
                continue
            limits = {
                "operation_seconds": {"median": policy["median_seconds"], "p95": policy["p95_seconds"]},
                "process_peak_rss_bytes": {"max": policy["peak_rss_base_bytes"] + sample.get("input_bytes", 0)},
            }
        else:
            policy = next((band for band in budgets["conversion_bands"] if summary["pixel_count"] <= band["max_pixels"]), None)
            if policy is None:
                failures.append({**identity, "reason": "pixel_count_outside_frozen_bands"})
                continue
            limits = {
                "operation_seconds": {"median": policy["median_seconds"], "p95": policy["p95_seconds"]},
                "process_peak_rss_bytes": {"max": policy["peak_rss_bytes"]},
            }
        for metric, bounds in limits.items():
            for statistic, limit in bounds.items():
                actual = candidate.get(metric, {}).get(statistic)
                if actual is None or actual > limit:
                    failures.append(
                        {
                            **identity,
                            "reason": "budget_exceeded_or_missing",
                            "metric": metric,
                            "statistic": statistic,
                            "actual": actual,
                            "limit": limit,
                        }
                    )
        if sample["category"] == "normal" and metadata["mode"] != "planning":
            relative = summary.get("median_relative_overhead")
            if relative is None or relative > budgets["ordinary_image_target"]["median_relative_overhead_max"]:
                soft.append(
                    {
                        **identity,
                        "reason": "ordinary_image_target_unmet",
                        "relative_overhead": relative,
                        "absolute_difference_ms": summary.get("median_absolute_difference_ms"),
                        "reverse_first": metadata["reverse_first"],
                    }
                )
    if metadata["mode"] == "planning":
        for small in summaries:
            for large in summaries:
                same_group = records[small["sample_id"]].get("source_group_id") == records[large["sample_id"]].get(
                    "source_group_id"
                )
                if not same_group or small["pixel_count"] != 10_000_000 or large["pixel_count"] != 40_000_000:
                    continue
                lower = small["variants"]["candidate"]["operation_seconds"]["median"]
                upper = large["variants"]["candidate"]["operation_seconds"]["median"]
                ratio = upper / lower
                limit = budgets["native_planning"]["ten_to_forty_mp_runtime_ratio_max"]
                scaling.append({"small": small["sample_id"], "large": large["sample_id"], "ratio": ratio, "limit": limit})
                if ratio > limit:
                    failures.append({"reason": "planning_scaling_budget", "ratio": ratio, "limit": limit})
    return {
        "status": "hard_failed" if failures else "hard_passed_soft_target_unmet" if soft else "passed_for_measured_inputs",
        "hard_failures": failures,
        "soft_targets_unmet": soft,
        "scaling_checks": scaling,
        "final_acceptance": False,
    }


def _run_one(command: list[str], output: Path, timeout: float) -> dict:
    """同步运行单个子进程并保存标准输出；超时先终止该进程，不悄悄重启计时。"""
    started = time.perf_counter()
    try:
        completed = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
        (output.with_suffix(".stdout.txt")).write_text(completed.stdout)
        (output.with_suffix(".stderr.txt")).write_text(completed.stderr)
        record = (
            json.loads(output.read_text()) if output.exists() else {"status": "failed", "error": "Worker produced no result"}
        )
        record["exit_code"] = completed.returncode
    except subprocess.TimeoutExpired as exc:
        record = {"status": "timeout", "error": str(exc), "exit_code": None}
        _write(output, record)
    record["process_wall_seconds"] = time.perf_counter() - started
    record["command"] = command
    _write(output, record)
    return record


def benchmark(args: argparse.Namespace) -> int:
    """交替基线/候选及样本顺序，全部测量串行执行，保留每次进程和失败记录。"""
    import psutil

    if args.repeats < 5:
        raise ValueError("Final benchmark requires at least five independent runs per input")
    if args.mode != "planning" and args.baseline_python is None:
        raise ValueError("Paired conversion benchmark requires --baseline-python")
    run = args.root / "benchmarks" / args.run_id
    if run.exists():
        raise ValueError("Benchmark run already exists; use a new run-id")
    manifest = args.manifest or args.root / "corpus/manifest.jsonl"
    samples = [json.loads(line) for line in manifest.read_text().splitlines() if line.strip()]
    samples = [
        row
        for row in samples
        if row.get("capture_complete")
        and row["split"] == args.split
        and (not args.sample_id or row["sample_id"] in args.sample_id)
    ]
    if not samples:
        raise ValueError("No eligible benchmark inputs selected")
    run.mkdir(parents=True)
    worker_path = run / "worker.py"
    worker_path.write_bytes(Path(__file__).read_bytes())
    if __package__:
        from .long_image_pagination import _snapshot_checkout
    else:
        from long_image_pagination import _snapshot_checkout
    from docvortex._compute_backend import backend_info

    _snapshot_checkout(run, backend_info())
    config = json.loads(args.config.read_text()) if args.config else {}
    _write(run / "config.json", config)
    (run / "manifest.jsonl").write_bytes(manifest.read_bytes())
    inputs = {}
    for sample in samples:
        path = args.root / sample["input_path"]
        if _sha(path) != sample["input_sha256"]:
            raise ValueError("Benchmark source changed after collection")
        sample["input_bytes"] = path.stat().st_size
        if args.mode == "planning":
            from docvortex.document.image_pagination import ImagePaginationOptions, _normalized_image

            if sample.get("expected_preparation_status") == "resource_limit":
                raise ValueError("Oversized input rejection belongs to the conversion benchmark")
            raw = run / "raw" / f"{sample['sample_id']}.rgb"
            raw.parent.mkdir(exist_ok=True)
            with _normalized_image(path.read_bytes(), ImagePaginationOptions(**config).max_source_pixels) as (rgb, _, _):
                if rgb.size != (sample["width_px"], sample["height_px"]):
                    raise ValueError("Manifest uses unnormalized image dimensions")
                with raw.open("wb") as stream:
                    for y in range(0, rgb.height, 256):
                        with rgb.crop((0, y, rgb.width, min(y + 256, rgb.height))) as stripe:
                            stream.write(stripe.tobytes())
            inputs[sample["sample_id"]] = raw
        else:
            inputs[sample["sample_id"]] = path
    metadata = {
        "schema_version": 1,
        "mode": args.mode,
        "repeats": args.repeats,
        "started_at_unix": time.time(),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "logical_cpus": os.cpu_count(),
        "physical_memory_bytes": psutil.virtual_memory().total,
        "python": sys.executable,
        "processor": subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
        if sys.platform == "darwin"
        else platform.processor(),
        "worker_sha256": _sha(Path(__file__)),
        "manifest_sha256": _sha(manifest),
        "measurement_scope": "operation timings exclude imports and input read; RSS is whole fresh process peak",
        "planning_memory_scope": "native-only worker includes resident raw RGB input; incremental peak is peak minus RSS before native call",
        "native_stage_scope": "planning and original-resolution checks share one measured FFI call",
        "reverse_first": args.reverse_first,
        "quality_acceptance": False,
    }
    _write(run / "run.json", metadata)
    budget = None
    if args.budgets is not None:
        budget = json.loads(args.budgets.read_text())
        (run / "budgets.json").write_bytes(args.budgets.read_bytes())
    measurements = []
    for repeat in range(args.repeats):
        for sample in samples if repeat % 2 == 0 else reversed(samples):
            variants = (
                ["candidate"]
                if args.mode == "planning" or sample.get("expected_preparation_status") == "resource_limit"
                else ["baseline", "candidate"]
            )
            if bool(repeat % 2) != args.reverse_first:
                variants.reverse()
            for variant in variants:
                output = run / "runs" / f"{sample['sample_id']}-{repeat + 1:02d}-{variant}.json"
                output.parent.mkdir(exist_ok=True)
                kind = (
                    "legacy"
                    if variant == "baseline" or args.mode == "compatibility"
                    else "planning"
                    if args.mode == "planning"
                    else "auto"
                )
                executable = args.baseline_python if variant == "baseline" else Path(sys.executable)
                command = [
                    str(executable.absolute()),
                    str(worker_path.resolve()),
                    "--worker",
                    "--input",
                    str(inputs[sample["sample_id"]].resolve()),
                    "--kind",
                    kind,
                    "--config",
                    str((run / "config.json").resolve()),
                    "--output",
                    str(output.resolve()),
                    "--width",
                    str(sample["width_px"]),
                    "--height",
                    str(sample["height_px"]),
                ]
                record = _run_one(command, output, args.timeout)
                record.update(sample_id=sample["sample_id"], repeat=repeat, variant=variant)
                record["expected_status"] = (
                    sample.get("expected_preparation_status", "completed") if variant == "candidate" else "completed"
                )
                record["measurement_ok"] = record["status"] == record["expected_status"] and not record.get("measurement_error")
                measurements.append(record)
                _write(run / "measurements.json", measurements)
                print(
                    json.dumps(
                        {
                            key: record.get(key)
                            for key in (
                                "sample_id",
                                "repeat",
                                "variant",
                                "status",
                                "operation_seconds",
                                "process_peak_rss_bytes",
                            )
                        }
                    ),
                    flush=True,
                )
    summaries = []
    for sample in samples:
        summary = {"sample_id": sample["sample_id"], "pixel_count": sample["width_px"] * sample["height_px"], "variants": {}}
        for variant in ("baseline", "candidate"):
            group = [
                record for record in measurements if record["sample_id"] == sample["sample_id"] and record["variant"] == variant
            ]
            if not group:
                continue
            aggregate = {
                "status_counts": {
                    status: sum(record["status"] == status for record in group)
                    for status in sorted({record["status"] for record in group})
                },
                "measurement_ok": all(record["measurement_ok"] for record in group),
                "partition_statuses": sorted({record["partition_status"] for record in group if "partition_status" in record}),
            }
            for key in ("operation_seconds", "process_wall_seconds", "process_peak_rss_bytes", "planning_peak_increment_bytes"):
                values = [record[key] for record in group if key in record]
                if values:
                    aggregate[key] = _distribution(values)
            stages = sorted({stage for record in group for stage in record.get("timings", {})})
            aggregate["timings"] = {
                stage: _distribution([record.get("timings", {}).get(stage, 0) for record in group]) for stage in stages
            }
            summary["variants"][variant] = aggregate
        variants = summary["variants"]
        if (
            "baseline" in variants
            and "operation_seconds" in variants["baseline"]
            and "operation_seconds" in variants["candidate"]
            and variants["baseline"]["status_counts"] == {"completed": args.repeats}
            and variants["candidate"]["status_counts"] == {"completed": args.repeats}
        ):
            base = variants["baseline"]["operation_seconds"]["median"]
            candidate = variants["candidate"]["operation_seconds"]["median"]
            summary.update(
                comparison_status="comparable_completed_operations",
                median_relative_overhead=candidate / base - 1,
                median_absolute_difference_ms=(candidate - base) * 1000,
            )
        elif "baseline" in variants:
            summary["comparison_status"] = "not_comparable_due_to_incomplete_operation"
        summaries.append(summary)
    failed = sum(not record["measurement_ok"] for record in measurements)
    _write(run / "summary.json", summaries)
    verdict = assess_budgets(summaries, samples, metadata, budget) if budget is not None else None
    if verdict is not None:
        _write(run / "budget-verdict.json", verdict)
    _write(
        run / "result.json",
        {
            "status": "measurement_failed" if failed else "measured",
            "failure_count": failed,
            "sample_count": len(samples),
            "process_count": len(measurements),
            "quality_acceptance": False,
            "budget_verdict": verdict
            if verdict is not None
            else "not_evaluated; compare against separately frozen hardware budgets",
        },
    )
    return 1 if failed or (verdict and verdict["hard_failures"]) else 0


def main() -> int:
    """只公开子进程参数，编排命令由统一 long_image_pagination 工具提供。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", action="store_true", required=True)
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--kind", choices=["legacy", "auto", "planning"], required=True)
    parser.add_argument("--config", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--width", type=int, default=0)
    parser.add_argument("--height", type=int, default=0)
    return worker(parser.parse_args())


if __name__ == "__main__":
    raise SystemExit(main())
