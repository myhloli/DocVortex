"""用真实 xdist worker 的收集结果验证分组、顺序和用例库存。"""

from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import sys

import pytest

from _xdist_scheduling import ungrouped_nodeid

ROOT = Path(__file__).resolve().parents[1]


def _pytest(*args: str, plugin_dir: Path) -> str:
    """隔离父进程的 pytest 选项，并保留失败时的完整输出。"""
    env = dict(os.environ, PYTEST_ADDOPTS="", PYTHONIOENCODING="utf-8")
    env["PYTHONPATH"] = os.pathsep.join(filter(None, [str(plugin_dir), env.get("PYTHONPATH")]))
    result = subprocess.run(
        [sys.executable, "-m", "pytest", "-p", "no:cacheprovider", "--color=no", *args],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout
    return result.stdout


@pytest.fixture(scope="module")
def worker_assignments(tmp_path_factory):
    """对照普通收集和两个独立 worker 真正交给调度器的 nodeid，不重复执行全套测试。"""
    pytest.importorskip("xdist")
    tmp_path = tmp_path_factory.mktemp("loadgroup")
    plain = _pytest(
        "--collect-only", "-q", "-p", "no:xdist", "-W", "error::pytest.PytestUnknownMarkWarning", plugin_dir=tmp_path
    )
    baseline = [line for line in plain.splitlines() if line.startswith("tests/") and "::" in line]
    # xdist 3.9 起单独传输组名，等调度器合并后再读取两份库存，避免嵌套执行被测测试。
    (tmp_path / "capture_collection.py").write_text(
        '''import json
from pathlib import Path
import pytest
from xdist.scheduler import LoadGroupScheduling

class CaptureLoadGroup(LoadGroupScheduling):
    def schedule(self):
        """在首次派发前保存调度器实际使用的有序用例标识。"""
        for node, ids in self.registered_collections.items():
            path = Path(__file__).with_name(f"{node.gateway.id}.json")
            path.write_text(json.dumps(ids), encoding="utf-8")
        pytest.exit("worker collections recorded", returncode=0)

def pytest_xdist_make_scheduler(config, log):
    """复用真实的 loadgroup 收集和分组逻辑，只替换派发步骤。"""
    return CaptureLoadGroup(config, log)
''',
        encoding="utf-8",
    )
    _pytest("-p", "capture_collection", "-n2", "--dist=loadgroup", "--no-loadscope-reorder", "-q", plugin_dir=tmp_path)
    first, second = [json.loads(path.read_text(encoding="utf-8")) for path in sorted(tmp_path.glob("gw*.json"))]
    assert first == second
    assignments = {}
    for node in first:
        original = ungrouped_nodeid(node)
        assignments[original] = node[len(original) + 1 :] if original != node else node
    assert len(assignments) == len(first) == len(baseline)
    assert assignments.keys() == set(baseline)
    return assignments


def test_full_collection_keeps_heavy_cases_independent(worker_assignments) -> None:
    """最慢项先派发，逐份原件的真值测试各自形成独立工作单元。"""
    groups = worker_assignments
    scopes = list(dict.fromkeys(groups.values()))
    assert len(scopes) < 700
    rotated = (
        "tests/unittest/test_native_pdf_table_rotated_headers.py::test_full_catalog_rotated_row_headers_keep_reading_order"
    )
    assert scopes[:3] == [
        rotated + "[auto]",
        rotated + "[off]",
        "tests/test_benchmark_export.py::test_export_benchmark_round_trip_and_baseline",
    ]
    for node, scope in groups.items():
        if (
            "::test_demo_sparse_table_confidence_manifest[" in node
            or "::test_reviewed_historical_pages_keep_content_order_types_and_bounds[" in node
        ):
            assert node == scope


def test_document_and_file_scopes_preserve_cache_and_chunk_sizes(worker_assignments) -> None:
    """跨模块共享模型的用例在同一组，合成用例按文件独立计数。"""
    groups = worker_assignments
    scopes = list(dict.fromkeys(groups.values()))
    for module, case in (
        ("manual_annotations", "test_numeric_comparison_rows_are_not_joined_as_justified_prose[nougat]"),
        ("round2_annotations", "test_runin_paragraph_prompts_keep_bold[nougat]"),
    ):
        assert groups[f"tests/unittest/test_flash_{module}.py::{case}"] == "flash-model-nougat"
    review = "tests/unittest/test_flash_review_20261003.py::"
    assert (
        groups[review + "test_compound_header_cells_do_not_turn_known_tables_into_bar_charts"]
        == "flash-20261003-review_78-review_81"
    )
    assert (
        groups[review + "test_prologue_margin_and_roman_page_number_do_not_become_equation[33]"]
        == "flash-20261003-display_math_33"
    )
    file_scope = "file-tests/test_xdist_scheduling.py"
    assert scopes.index("flash-model-k2_treap") < scopes.index("flash-model-nougat") < scopes.index(file_scope)
    chunk_sizes = Counter(scope for scope in groups.values() if scope.startswith(("file-", "chunk-")))
    assert max(chunk_sizes.values()) == 120
    assert any(scope.startswith("chunk-tests/unittest/test_flash_review_20261003.py-") for scope in chunk_sizes)


def test_golden_nodeid_preserves_at_sign_in_parameter() -> None:
    """冻结真值键保留参数原文，串行与分组执行读取相同记录。"""
    original = "tests/test_example.py::test_formula[nDCG@20]"
    assert ungrouped_nodeid(original) == original
    assert ungrouped_nodeid(original + "@file-tests/test_example.py") == original
