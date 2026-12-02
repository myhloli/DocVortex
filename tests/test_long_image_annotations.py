"""用独立排版坐标检查源GT草稿，防止依赖候选切点或将局部证据冒充全文审阅。"""

import argparse
from copy import deepcopy
import json
import hashlib
import random

import pytest
from PIL import Image, ImageDraw

from tools._long_image_annotations import (
    _safe_bands, annotate_web, attach_annotation, browser_preannotation, raster_source_bounds, trim_white_image_padding,
)
from tools.long_image_pagination import _annotation_errors


def _capture_fixture() -> tuple[dict, dict]:
    """构造含画布外文字、图片和跨行单元格的最小浏览器源记录。"""
    sample = {"sample_id": "source", "capture_complete": True, "width_px": 100, "height_px": 1000,
              "input_sha256": "a" * 64}
    text = {"nodeIndex": 1, "text": "源文字", "boxes": [[10.2, 100.2, 80.4, 119.4], [0, -20, 40, -2]],
            "tag": "P", "position": "static", "fontSize": "16px", "fontWeight": "400"}
    image = {"index": 2, "visible": True, "complete": True, "width": 200, "height": 300,
             "rect": [-2, 200.2, 90, 180.4], "src": "https://example.com/image.png"}
    cell = {"rect": [20, 500, 60, 200], "tableIndex": 0, "rowSpan": 2, "colSpan": 1, "tag": "TD"}
    capture = {"schemaVersion": 2, "evidence": {"width": 100, "height": 1000, "textRegionsTruncated": False,
               "textRegions": [text], "images": [image, dict(image, index=3, visible=False)], "tableCells": [cell]}}
    return sample, capture


def test_source_geometry_clips_conservatively_and_preserves_merged_cell() -> None:
    """源浮点框向外取整，跨行单元格内部不能被标成候选安全区。"""
    sample, capture = _capture_fixture()
    result = browser_preannotation(sample, capture, "b" * 64)
    assert [(r["kind"], r["bbox"]) for r in result["hard_protected_regions"]] == [
        ("text", [10, 100, 81, 120]), ("image", [0, 200, 88, 381]), ("table_cell", [20, 500, 80, 700])]
    assert result["hard_protected_regions"][-1]["row_span"] == 2
    assert all(not low <= 600 <= high for low, high in result["safe_cut_bands"])
    assert result["annotation_status"] == "machine_preannotation"
    assert result["derived_from_candidate"] is False


def test_cut_band_endpoints_match_half_open_pixel_geometry() -> None:
    """切在框起点/终点不会分开像素，接触与重叠框的全部整数缝用独立逐点判定核对。"""
    rng = random.Random(804)
    cases = [[], [(10, 20), (20, 30)], [(10, 20), (15, 30)], [(0, 50)], [(0, 1), (49, 50)]]
    for _ in range(40):
        intervals = []
        for _ in range(12):
            a, b = sorted(rng.sample(range(51), 2))
            intervals.append((a, b))
        cases.append(intervals)
    for intervals in cases:
        regions = [{"bbox": [0, a, 10, b]} for a, b in intervals]
        bands = _safe_bands(regions, 50)
        actual = {y for a, b in bands for y in range(a, b + 1)}
        expected = {y for y in range(1, 50) if all(not a < y < b for a, b in intervals)}
        assert actual == expected


def test_candidate_metadata_cannot_influence_source_annotation() -> None:
    """同一源几何得到同一草稿，任何无关候选切点字段都不能改变独立标注。"""
    sample, capture = _capture_fixture()
    expected = browser_preannotation(sample, capture, "b" * 64)
    sample["candidate_cuts"] = [0, 101, 602, 1000]
    capture["candidate_plan"] = {"cuts": [0, 333, 1000]}
    assert browser_preannotation(sample, capture, "b" * 64) == expected


def test_math_container_protects_css_glyphs_missing_from_text_nodes() -> None:
    """完整公式容器保护积分号/分数线等CSS字形，不能只保留可枚举的文本节点。"""
    sample, capture = _capture_fixture()
    capture["evidence"]["visualRegions"] = [{"index": 4, "kind": "formula", "visible": True,
                                              "tag": "MJX-CONTAINER", "display": "block", "rect": [10, 400, 80, 80]}]
    result = browser_preannotation(sample, capture, "b" * 64)
    assert result["hard_protected_regions"][-1]["bbox"] == [10, 400, 90, 480]
    assert result["hard_protected_regions"][-1]["kind"] == "formula"
    assert all(not low <= 440 <= high for low, high in result["safe_cut_bands"])


@pytest.mark.parametrize("fault", ["incomplete", "truncated", "size", "unloaded"])
def test_incomplete_source_evidence_is_rejected(fault: str) -> None:
    """来源不完整、坐标不符或可见图片未解码时，不输出看似可用的GT。"""
    sample, capture = _capture_fixture()
    if fault == "incomplete":
        sample["capture_complete"] = False
    elif fault == "truncated":
        capture["evidence"]["textRegionsTruncated"] = True
    elif fault == "size":
        capture["evidence"]["height"] = 999
    else:
        capture["evidence"]["images"][0]["complete"] = False
    with pytest.raises(ValueError):
        browser_preannotation(sample, capture, "b" * 64)


def test_changing_review_label_cannot_approve_partial_evidence() -> None:
    """仅改agent_reviewed标签不能消除未覆盖内容和未完成复核任务。"""
    sample, capture = _capture_fixture()
    result = browser_preannotation(sample, capture, "b" * 64)
    result.update(annotation_status="agent_reviewed", reviewer="test-only", reviewed_at="2026-01-01", feasibility="splittable")
    assert {"annotation_review_incomplete", "annotation_coverage_incomplete"} <= set(_annotation_errors(result, sample))
    complete = deepcopy(result)
    complete.update(review_todo=[], annotation_coverage="complete_source")
    assert _annotation_errors(complete, sample) == []


def test_explicit_missing_source_is_not_silently_skipped(tmp_path) -> None:
    """指定来源缺失时命令必须失败，不能少测一个样本仍返回成功。"""
    (tmp_path / "corpus").mkdir()
    (tmp_path / "corpus/manifest.jsonl").write_text(json.dumps({"sample_id": "different"}) + "\n")
    with pytest.raises(ValueError, match="missing"):
        annotate_web(argparse.Namespace(root=tmp_path, sample_id=["wanted"], output=tmp_path / "review"))
    assert not (tmp_path / "review").exists()


def test_supplemental_geometry_requires_identical_screenshot_bytes(tmp_path) -> None:
    """复采得到的公式坐标不能直接嫁接到另一幅截图，即使尺寸相同也须验证源身份。"""
    sample, capture = _capture_fixture()
    (tmp_path / "corpus").mkdir()
    source = tmp_path / "source.png"
    with Image.new("RGB", (100, 1000), "white") as image:
        image.save(source)
    sample.update(input_path="source.png", input_sha256=hashlib.sha256(source.read_bytes()).hexdigest(),
                  capture_evidence_path="original.json")
    (tmp_path / "corpus/manifest.jsonl").write_text(json.dumps(sample) + "\n")
    capture["screenshot_sha256"] = "f" * 64
    supplement = tmp_path / "supplement.json"
    supplement.write_text(json.dumps(capture))
    args = argparse.Namespace(root=tmp_path, sample_id=["source"], output=tmp_path / "review", capture_evidence=supplement)
    with pytest.raises(ValueError, match="screenshot identity"):
        annotate_web(args)
    assert not (tmp_path / "review").exists()


@pytest.mark.parametrize("background,ink", [("white", "black"), ("#181818", "#dedede")])
def test_raster_text_bounds_preserve_faint_pixels_and_remove_only_empty_padding(background: str, ink: str) -> None:
    """在亮暗底上用独立已知几何核对字形外接框，只有完全均匀的文字框才省略。"""
    annotation = {"hard_protected_regions": [{"id": "line", "kind": "text", "bbox": [2, 10, 40, 30]},
                                             {"id": "hidden", "kind": "text", "bbox": [2, 40, 40, 60]}]}
    with Image.new("RGB", (50, 80), background) as source:
        draw = ImageDraw.Draw(source)
        draw.rectangle((8, 16, 25, 23), fill=ink)
        source.putpixel((30, 24), (254, 255, 255) if background == "white" else (25, 24, 24))
        raster_source_bounds(source, annotation)
    assert annotation["hard_protected_regions"][0]["bbox"] == [8, 16, 31, 25]
    assert len(annotation["hard_protected_regions"]) == 1
    assert annotation["source_text_geometry"]["omitted_uniform_regions"][0]["id"] == "hidden"


def test_formula_whitespace_is_trimmed_but_internal_line_gap_is_protected() -> None:
    """移除公式容器外部空边时，不能把多行公式的内部行间空隙改成可切分区域。"""
    annotation = {"hard_protected_regions": [{"id": "equation", "kind": "formula", "bbox": [0, 10, 100, 80]}]}
    with Image.new("RGB", (100, 100), "white") as source:
        draw = ImageDraw.Draw(source)
        draw.rectangle((20, 20, 65, 30), fill="black")
        draw.rectangle((30, 50, 75, 60), fill="black")
        raster_source_bounds(source, annotation)
    assert annotation["hard_protected_regions"][0]["bbox"] == [20, 20, 76, 61]
    assert all(not low <= 40 <= high for low, high in annotation["safe_cut_bands"])


@pytest.mark.parametrize("canvas", ["white", "#202020"])
def test_image_padding_trim_keeps_faint_watermark_and_visible_card_background(canvas: str) -> None:
    """只豁免不可见纯白外边距；一档差异水印及深色画布上的白色卡片仍是受保护内容。"""
    annotation = {"hard_protected_regions": [{"id": "figure", "kind": "image", "bbox": [5, 5, 45, 45]}]}
    with Image.new("RGB", (50, 50), canvas) as source:
        draw = ImageDraw.Draw(source)
        draw.rectangle((5, 5, 44, 44), fill="white")
        draw.rectangle((15, 15, 30, 24), fill="black")
        source.putpixel((38, 38), (254, 255, 255))
        trim_white_image_padding(source, annotation)
    assert annotation["hard_protected_regions"][0]["bbox"] == ([15, 15, 39, 39] if canvas == "white" else [5, 5, 45, 45])
    assert all(not low <= 32 <= high for low, high in annotation["safe_cut_bands"])


def test_annotation_activation_updates_existing_source_only_after_identity_checks(tmp_path) -> None:
    """复现采集入口只追加导致GT未关联的问题；新入口先验哈希，再真正更新既有清单行。"""
    corpus = tmp_path / "corpus"
    corpus.mkdir()
    source = tmp_path / "source.png"
    with Image.new("RGB", (20, 30), "white") as image:
        image.save(source)
        normalized_sha = hashlib.sha256(image.tobytes()).hexdigest()
    sample = {"sample_id": "source", "input_path": "source.png", "input_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
              "width_px": 20, "height_px": 30, "annotation_path": None}
    manifest = corpus / "manifest.jsonl"
    manifest.write_text(json.dumps(sample) + "\n")
    original = manifest.read_bytes()
    evidence = tmp_path / "source-review.txt"
    evidence.write_text("Unit-test evidence only; constant white source has no protected content.")
    annotation = {"schema_version": 1, "sample_id": "source", "source_sha256": sample["input_sha256"],
                  "normalized_sha256": "b" * 64, "width_px": 20, "height_px": 30,
                  "annotation_status": "agent_reviewed", "annotation_coverage": "complete_source", "review_todo": [],
                  "reviewer": "test-only", "reviewed_at": "2026-01-01", "derived_from_candidate": False,
                  "feasibility": "not_needed", "hard_protected_regions": [], "safe_cut_bands": [[1, 29]],
                  "review_evidence": [{"path": "source-review.txt", "sha256": hashlib.sha256(evidence.read_bytes()).hexdigest()}]}
    target = tmp_path / "annotation.json"
    target.write_text(json.dumps(annotation))
    args = argparse.Namespace(root=tmp_path, sample_id="source", annotation=target)
    with pytest.raises(ValueError, match="normalized source"):
        attach_annotation(args)
    assert manifest.read_bytes() == original
    annotation["normalized_sha256"] = normalized_sha
    annotation["review_evidence"][0]["sha256"] = "f" * 64
    target.write_text(json.dumps(annotation))
    with pytest.raises(ValueError, match="evidence identity"):
        attach_annotation(args)
    assert manifest.read_bytes() == original
    annotation["review_evidence"][0]["sha256"] = hashlib.sha256(evidence.read_bytes()).hexdigest()
    target.write_text(json.dumps(annotation))
    assert attach_annotation(args) == 0
    updated = json.loads(manifest.read_text())
    assert updated["annotation_path"] == "annotation.json"
    assert updated["annotation_sha256"] == hashlib.sha256(target.read_bytes()).hexdigest()
    assert updated["input_sha256"] == sample["input_sha256"]
    (corpus / "corpus-lock.json").write_text("{}")
    with pytest.raises(ValueError, match="locked"):
        attach_annotation(args)
