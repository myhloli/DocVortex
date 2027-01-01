"""回归入口本身也需要拒绝缺件、错误真值和伪成功。"""

import json
import subprocess
import sys
from base64 import b64encode
from hashlib import sha256
from pathlib import Path

import pytest
from benchmarks.pipeline import ROOT, convert, corpus, verify_payload


def test_repository_inputs_match_frozen_sources() -> None:
    """按文件内容而非名称核对全部输入，并明确 OCR 不能混入成功转换。"""
    cases = corpus()
    assert len(cases) == 233
    assert sum(item.get("error") == "ocr" for item in cases.values()) == 3
    for name, item in cases.items():
        assert sha256((ROOT / name).read_bytes()).hexdigest() == item["sha256"], name


def test_wrong_hash_and_wrong_page_count_are_rejected() -> None:
    """真实文件不能靠更换内容或删除页面通过验收。"""
    name = "demo/pdfs/2407.00079v4_origi-10.pdf"
    case = corpus()[name]
    with pytest.raises(ValueError, match="指纹"):
        convert(ROOT / name, {**case, "sha256": "0" * 64}, None)
    with pytest.raises(ValueError, match="页数"):
        convert(ROOT / name, {**case, "pages": case["pages"] + 1}, None)


def test_externalized_image_must_retain_bytes_and_text() -> None:
    """内嵌图片换成路径后，正文破坏和图片替换必须被分别发现。"""
    uri = "data:image/png;base64," + b64encode(b"pixels").decode()
    rich = f'<p>text<img src="{uri}"></p>'
    exported = rich.replace(uri, "img.png")
    verify_payload(rich, exported, {"img.png": b"pixels"})
    with pytest.raises(ValueError, match="回读图片"):
        verify_payload(rich, exported, {"img.png": b"other"})
    with pytest.raises(ValueError, match="回读内容"):
        verify_payload(rich, exported.replace("text", ""), {"img.png": b"pixels"})
    with pytest.raises(ValueError, match="内嵌图片"):
        verify_payload({"image_base64": uri}, {"image_path": "img.png"}, {"img.png": b"other"})


def test_measured_office_bundle_replays_and_protects_report(tmp_path: Path) -> None:
    """在真实子进程验证带表内图片的文档，报告必须仅包含指定样本且不能被覆盖。"""
    report = tmp_path / "timings.json"
    name = "demo/ms_office_docs/docx_01.docx"
    command = [sys.executable, "-IB", "tests/benchmarks/pipeline.py", "--path", name, "--output", str(report)]
    subprocess.run(command, cwd=ROOT, check=True, timeout=60)
    original = report.read_bytes()
    results = json.loads(original)
    assert not results["failures"]
    assert list(results["documents"]) == [name]
    record = results["documents"][name]
    assert record["pages"] == corpus()[name]["pages"]
    assert record["peak_bytes"] > 0 and record["parse_ms"] > 0
    assert record["assets"] > 0
    assert subprocess.run(command, cwd=ROOT, check=False, timeout=30).returncode != 0
    assert report.read_bytes() == original


def test_demo_prints_a_reusable_bundle_directory(tmp_path: Path) -> None:
    """用户复制示例输出的 Bundle 路径即可离线加载选定页面。"""
    from docvortex import load_bundle

    example = subprocess.run(
        [sys.executable, "-IB", "demo/demo.py", "--page-range", "1", "--output-dir", str(tmp_path)],
        cwd=ROOT,
        check=True,
        text=True,
        capture_output=True,
        timeout=60,
    )
    (folder,) = [Path(line.removeprefix("Bundle: ")) for line in example.stdout.splitlines() if line.startswith("Bundle: ")]
    assert folder.is_dir()
    restored = load_bundle(folder)
    assert len(restored.middle_json.pages) == 1
    replayed = restored.export(tmp_path / "copy/demo1.md").path
    assert replayed.read_bytes() == (tmp_path / "demo1.md").read_bytes()
