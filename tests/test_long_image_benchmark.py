"""独立进程性能测量的行为检查，确保错误拒绝、时间范围和真实扩展身份可审计。"""

from argparse import Namespace
import json
from pathlib import Path
import sys

from PIL import Image, ImageDraw
import pytest

from tools._long_image_benchmark import _distribution, _run_one, assess_budgets, benchmark


def _worker_command(tmp_path, kind: str, *, config: dict | None = None):
    """生成已知文字行的独立输入，并以实际当前解释器执行被测测量脚本。"""
    source = tmp_path / "source.png"
    with Image.new("RGB", (120, 700), "white") as image:
        draw = ImageDraw.Draw(image)
        for y in range(20, 680, 20):
            draw.text((10, y), "benchmark", fill="black")
        if kind == "planning":
            source = tmp_path / "source.rgb"
            source.write_bytes(image.tobytes())
        else:
            image.save(source)
    config_path = tmp_path / "config.json"
    config_path.write_text(json.dumps(config or {}))
    output = tmp_path / "output.json"
    script = Path(__file__).resolve().parents[1] / "tools/_long_image_benchmark.py"
    return [
        sys.executable,
        str(script),
        "--worker",
        "--input",
        str(source),
        "--kind",
        kind,
        "--config",
        str(config_path),
        "--output",
        str(output),
        "--width",
        "120",
        "--height",
        "700",
    ], output


@pytest.mark.parametrize("kind", ["legacy", "auto", "planning"])
def test_worker_measures_real_entrypoint_and_process_memory(tmp_path, kind: str) -> None:
    """真实子进程必须返回入口结果、匹配扩展、非零耗时和操作系统峰值 RSS。"""
    command, output = _worker_command(tmp_path, kind)
    record = _run_one(command, output, 30)
    assert record["exit_code"] == 0 and record["status"] == "completed"
    assert record["operation_seconds"] > 0
    assert record["process_peak_rss_bytes"] > 0
    assert record["native"]["protocol"] == 50
    assert record["page_count"] == 1 if kind == "legacy" else record["page_count"] > 1
    if kind == "auto":
        assert record["timings"]["decode_normalize_seconds"] > 0
        assert record["timings"]["encode_pdf_seconds"] > 0
        assert record["timings"]["native_planning_and_check_seconds"] > 0
        assert sum(record["timings"].values()) == pytest.approx(record["operation_seconds"], rel=1e-6)
    elif kind == "planning":
        assert record["planning_peak_increment_bytes"] >= 0
        assert "decode_normalize_seconds" not in record["timings"]


def test_worker_records_budget_rejection_without_claiming_conversion(tmp_path) -> None:
    """超像素预算保留明确拒绝和耗时，不伪造输出页数或转换成功。"""
    command, output = _worker_command(tmp_path, "auto", config={"max_source_pixels": 100})
    record = _run_one(command, output, 30)
    assert record["status"] == "resource_limit" and record["exit_code"] == 0
    assert "page_count" not in record and "output_bytes" not in record
    assert record["operation_seconds"] > 0 and "max_source_pixels" in record["error"]


def test_worker_timeout_is_terminal_and_retained(tmp_path) -> None:
    """超时工作进程被终止并记录，不自动重启后用更好的结果覆盖失败。"""
    output = tmp_path / "timeout.json"
    record = _run_one([sys.executable, "-c", "import time; time.sleep(10)"], output, 0.05)
    assert record["status"] == "timeout"
    assert json.loads(output.read_text())["status"] == "timeout"


def test_benchmark_requires_independent_repetitions_and_explicit_baseline(tmp_path) -> None:
    """未达到最少次数或未指定基线时，在创建结果目录前拒绝模糊测量。"""
    args = Namespace(root=tmp_path, mode="pagination", repeats=4, baseline_python=None)
    with pytest.raises(ValueError, match="five"):
        benchmark(args)
    args.repeats = 5
    with pytest.raises(ValueError, match="baseline"):
        benchmark(args)
    assert not (tmp_path / "benchmarks").exists()


def test_distribution_reports_small_sample_p95_as_nearest_rank() -> None:
    """五次样本的 P95 为最高观测值，避免误报未测量的精度。"""
    record = _distribution([4, 1, 3, 2, 5])
    assert record["median"] == 3 and record["p95"] == 5 and record["count"] == 5


def test_budget_verdict_keeps_soft_overhead_failure_visible() -> None:
    """绝对时间和内存通过不能抹掉普通图目标超标，硬预算失败也必须独立暴露。"""
    machine = {"platform": "test", "machine": "test", "logical_cpus": 2, "physical_memory_bytes": 10_000_000}
    budget = {
        "hardware": machine,
        "conversion_bands": [{"max_pixels": 10000, "median_seconds": 1, "p95_seconds": 2, "peak_rss_bytes": 10000}],
        "ordinary_image_target": {"median_relative_overhead_max": 0.05},
    }
    metadata = {**machine, "mode": "pagination", "reverse_first": True}
    summaries = [
        {
            "sample_id": "tiny",
            "pixel_count": 100,
            "median_relative_overhead": 1,
            "median_absolute_difference_ms": 10,
            "variants": {
                "candidate": {
                    "measurement_ok": True,
                    "operation_seconds": {"median": 0.02, "p95": 0.03},
                    "process_peak_rss_bytes": {"max": 1000},
                }
            },
        }
    ]
    samples = [{"sample_id": "tiny", "category": "normal"}]
    result = assess_budgets(summaries, samples, metadata, budget)
    assert result["status"] == "hard_passed_soft_target_unmet" and result["final_acceptance"] is False
    assert len(result["soft_targets_unmet"]) == 1
    summaries[0]["variants"]["candidate"]["process_peak_rss_bytes"]["max"] = 20000
    assert assess_budgets(summaries, samples, metadata, budget)["status"] == "hard_failed"


def test_streamed_resource_png_has_independently_decodable_pixels(tmp_path) -> None:
    """Pillow独立解码流式生成器输出，核对完整像素摘要和笔画/留白位置。"""
    import hashlib
    from tools._long_image_cases import _resource_png

    path = tmp_path / "rows.png"
    digest, regions, bands = _resource_png(path, 120, 100)
    with Image.open(path) as image:
        assert image.size == (120, 100) and image.mode == "RGB"
        assert hashlib.sha256(image.tobytes()).hexdigest() == digest
        assert image.getpixel((42, 8)) == (20, 20, 20)
        assert image.getpixel((42, 18)) == (255, 255, 255)
    assert all(not top <= region["bbox"][1] < bottom for top, bottom in bands for region in regions)


@pytest.mark.parametrize(("fields", "expected"), [({"rss": 99, "peak_wset": 123}, 123), ({"rss": 99}, 99)])
def test_windows_peak_rss_without_resource(monkeypatch, fields, expected):
    """Windows 无 resource 模块时采用峰值工作集，旧接口仅返回当前 RSS。"""
    from types import SimpleNamespace
    import psutil
    from tools._long_image_benchmark import _peak_rss

    process = SimpleNamespace(memory_info=lambda: SimpleNamespace(**fields))
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setitem(sys.modules, "resource", None)
    monkeypatch.setattr(psutil, "Process", lambda: process)
    assert _peak_rss() == expected


@pytest.mark.parametrize(("relative", "ms", "passed"), [(0.10, 6, True), (0.20, 5, True), (0.11, 5.1, False),
                                                         (None, None, False)])
def test_policy_v2_latency_alternatives_and_40mp_limits(relative, ms, passed):
    """用实际发布的策略核对两个普通图门槛的等号，并独立覆盖四千万像素耗时及内存。"""
    policy = json.loads((Path(__file__).parents[1] / ".baseline/long-image-pagination/evaluation-policy-v2.json").read_text())
    candidate = {"measurement_ok": True, "operation_seconds": {"max": 2}, "process_peak_rss_bytes": {"max": 600_000_000}}
    summary = {"sample_id": "sample", "pixel_count": 40_000_000, "median_relative_overhead": relative,
               "median_absolute_difference_ms": ms, "variants": {"candidate": candidate}}
    args = ([summary], [{"sample_id": "sample", "category": "normal"}], {"mode": "pagination"}, policy)
    assert (assess_budgets(*args)["status"] == "passed_for_measured_inputs") == passed
    candidate["operation_seconds"]["max"] += 0.1
    candidate["process_peak_rss_bytes"]["max"] += 1
    assert {x.get("metric") for x in assess_budgets(*args)["hard_failures"]} >= {"operation_seconds", "process_peak_rss_bytes"}
