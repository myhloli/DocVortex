"""核对验收工具自身的像素预算，避免验证器限制被误当成分页算法失败。"""

import argparse
import hashlib
from io import BytesIO
import json

import numpy as np
from PIL import Image
import pytest

from docvortex.document.image_pagination import ImagePaginationOptions, ImagePaginationPlan, _encode_pdf, prepare_image_pdf
from tools.long_image_pagination import (
    _baseline_target,
    _capture_paint_audit,
    _cut_previews,
    _json,
    _sha,
    _verify_pdf_pixels,
    baseline,
    freeze,
    verify,
)


def test_capture_audit_detects_loaded_but_unpainted_large_image() -> None:
    """模拟真实截图漏画：naturalWidth 有值不能覆盖截图中整片白色的证据。"""
    evidence = {
        "images": [
            {
                "index": 3,
                "src": "https://example.com/photo.jpg",
                "visible": True,
                "width": 1200,
                "height": 600,
                "rect": [20, 20, 400, 200],
            }
        ]
    }
    with Image.new("RGB", (440, 260), "white") as image:
        missing = _capture_paint_audit(image, evidence)
        assert missing["status"] == "requires_review"
        assert missing["suspicious_flat_images"][0]["index"] == 3
        image.paste("#135079", (100, 60, 250, 170))
        painted = _capture_paint_audit(image, evidence)
    assert painted["checked_large_images"] == 1
    assert not painted["suspicious_flat_images"]


def test_capture_audit_ignores_hidden_icons_and_clips_outside_rectangles() -> None:
    """隐藏图片、图标和画布外元素不应制造漏图告警，边界相交的大图仍需检查。"""
    template = {
        "index": 1,
        "src": "https://example.com/photo.jpg",
        "visible": True,
        "width": 1200,
        "height": 600,
        "rect": [0, 0, 400, 200],
    }
    evidence = {
        "images": [
            dict(template, visible=False),
            dict(template, width=32, height=32),
            dict(template, rect=[600, 0, 400, 200]),
            dict(template, index=4, rect=[-50, -30, 400, 200]),
        ]
    }
    with Image.new("RGB", (440, 260), "white") as image:
        result = _capture_paint_audit(image, evidence)
    assert result["checked_large_images"] == 1
    assert [item["index"] for item in result["suspicious_flat_images"]] == [4]


def test_streamed_verification_respects_declared_pixel_budget(tmp_path) -> None:
    """验证器分块解码已知 RGB 合同，同时保留第三方默认限制并拒绝自身预算超限。"""
    with Image.new("RGB", (400, 300), "#934ac7") as image, BytesIO() as stream:
        image.save(stream, format="PNG")
        result = prepare_image_pdf(stream.getvalue(), pagination=ImagePaginationOptions(mode="none"))
    path = tmp_path / "fixture.pdf"
    path.write_bytes(result.pdf_bytes)
    _verify_pdf_pixels(path, 400, 300, result.plan.normalized_sha256, 120000)
    with pytest.raises(ValueError, match="budget"):
        _verify_pdf_pixels(path, 400, 300, result.plan.normalized_sha256, 119999)
    with pytest.raises(ValueError, match="reconstruct"):
        _verify_pdf_pixels(path, 400, 300, "0" * 64, 120000)
    with pytest.raises(ValueError, match="geometry"):
        _verify_pdf_pixels(path, 400, 300, result.plan.normalized_sha256, 120000, dpi=72)


def _review_fixture(root, *, reviewed: bool = False):
    """创建独立指定切点的最小审计语料，避免用当前规划器决定验收器的预期。"""
    folder = root / "rounds/RTEST/samples/fixture"
    folder.mkdir(parents=True)
    (root / "corpus").mkdir()
    source_path = root / "corpus/source.png"
    with Image.new("RGB", (40, 100), "white") as image:
        image.save(source_path)
        plan = ImagePaginationPlan(
            source_sha256=_sha(source_path),
            normalized_sha256=hashlib.sha256(image.tobytes()).hexdigest(),
            width_px=40,
            height_px=100,
            cuts=(0, 50, 100),
            options=ImagePaginationOptions(),
            status="partitioned",
        )
        (folder / "pages.pdf").write_bytes(_encode_pdf(np.asarray(image), plan))
    _json(folder / "plan.json", plan.to_dict())
    _json(folder / "result.json", {"cuts": list(plan.cuts), "pdf_sha256": _sha(folder / "pages.pdf")})
    sample = {
        "sample_id": "fixture",
        "source_group_id": "group-fixture",
        "category": "web",
        "split": "dev",
        "input_path": "corpus/source.png",
        "input_sha256": _sha(source_path),
        "width_px": 40,
        "height_px": 100,
        "capture_complete": True,
        "origin_kind": "real_browser_screenshot",
        "source_url": "https://example.com/fixture",
        "publisher": "test-only",
        "acquired_at": "2026-01-01",
        "redistribution_status": "test_fixture",
        "source_family": "fixture",
    }
    annotation = {
        "schema_version": 1,
        "sample_id": "fixture",
        "source_sha256": sample["input_sha256"],
        "normalized_sha256": plan.normalized_sha256,
        "width_px": 40,
        "height_px": 100,
        "annotation_status": "agent_reviewed",
        "reviewer": "test-fixture-only",
        "reviewed_at": "2026-01-01",
        "derived_from_candidate": False,
        "feasibility": "splittable",
        "hard_protected_regions": [],
        "safe_cut_bands": [[50, 50]],
    }
    if reviewed:
        _json(root / "corpus/annotation.json", annotation)
        sample.update(annotation_path="corpus/annotation.json", annotation_sha256=_sha(root / "corpus/annotation.json"))
        (folder / "review-evidence.txt").write_text("Synthetic test evidence, not a real review")
        verdict = {
            "sample_id": "fixture",
            "plan_sha256": plan.sha256,
            "source_sha256": sample["input_sha256"],
            "reviewer_type": "agent",
            "reviewer": "test-fixture-only",
            "reviewed_at": "2026-01-01",
            "verdict": "unchanged",
            "cuts": [{"y": 50, "verdict": "safe", "evidence": ["review-evidence.txt"]}],
            "exceptions": [],
        }
        (root / "rounds/RTEST/verdicts.jsonl").write_text(json.dumps(verdict) + "\n")
    _write_fixture_manifest(root, sample)
    return sample, annotation, plan


def _write_fixture_manifest(root, sample) -> None:
    """同步测试清单和运行身份，仅用于构造具有明确输入条件的审计单元测试。"""
    text = json.dumps(sample) + "\n"
    (root / "corpus/manifest.jsonl").write_text(text)
    frozen = root / "rounds/RTEST/source-manifest.jsonl"
    frozen.write_text(text)
    _json(root / "rounds/RTEST/run.json", {"sample_ids": [sample["sample_id"]], "source_manifest_sha256": _sha(frozen)})


def test_verify_distinguishes_integrity_from_missing_semantic_review(tmp_path) -> None:
    """像素完整可以单独通过，严格审阅模式不能将未标注、未裁决的样本视为通过。"""
    _review_fixture(tmp_path)
    args = argparse.Namespace(root=tmp_path, run_id="RTEST", require_verdicts=False)
    assert verify(args) == 0
    args.require_verdicts = True
    assert verify(args) == 1
    reports = sorted((tmp_path / "rounds/RTEST/verification").glob("*.json"))
    assert len(reports) == 2
    first, second = [json.loads(path.read_text()) for path in reports]
    assert first["scope"] == "artifact_integrity_only" and first["final_acceptance"] is False
    assert {"annotation_missing", "verdict_missing"} <= set(second["samples"][0]["errors"])


def test_verify_independently_checks_gt_even_when_verdict_says_safe(tmp_path) -> None:
    """审阅总评不能覆盖硬保护区冲突，防止自动化流程自填 safe 后跳过 GT。"""
    sample, annotation, _ = _review_fixture(tmp_path, reviewed=True)
    args = argparse.Namespace(root=tmp_path, run_id="RTEST", require_verdicts=True)
    assert verify(args) == 0
    annotation["hard_protected_regions"] = [{"id": "known-line", "kind": "text", "bbox": [3, 45, 35, 56]}]
    _json(tmp_path / "corpus/annotation.json", annotation)
    sample["annotation_sha256"] = _sha(tmp_path / "corpus/annotation.json")
    _write_fixture_manifest(tmp_path, sample)
    assert verify(args) == 1
    report = json.loads((tmp_path / "rounds/RTEST/verification/attempt-002.json").read_text())
    assert report["samples"][0]["intersections"] == [{"cut": 50, "region_id": "known-line"}]


def test_verify_rejects_stale_cut_verdicts_and_changed_source(tmp_path) -> None:
    """旧计划的裁决不能沿用到新切点，源文件变化也必须使完整性检查失败。"""
    _review_fixture(tmp_path, reviewed=True)
    path = tmp_path / "rounds/RTEST/verdicts.jsonl"
    verdict = json.loads(path.read_text())
    verdict["cuts"][0]["y"] = 51
    path.write_text(json.dumps(verdict) + "\n")
    args = argparse.Namespace(root=tmp_path, run_id="RTEST", require_verdicts=True)
    assert verify(args) == 1
    source = tmp_path / "corpus/source.png"
    source.write_bytes(source.read_bytes() + b"modified-container")
    args.require_verdicts = False
    assert verify(args) == 1


def test_verify_rejects_plan_pdf_boundary_mismatch_even_when_pixels_match(tmp_path) -> None:
    """同一整幅像素拼回不代表页对应关系正确，PDF 中的每片高度必须匹配保存切点。"""
    _review_fixture(tmp_path)
    folder = tmp_path / "rounds/RTEST/samples/fixture"
    plan = json.loads((folder / "plan.json").read_text())
    plan["cuts"] = [0, 49, 100]
    _json(folder / "plan.json", plan)
    record = json.loads((folder / "result.json").read_text())
    record["cuts"] = plan["cuts"]
    _json(folder / "result.json", record)
    assert verify(argparse.Namespace(root=tmp_path, run_id="RTEST", require_verdicts=False)) == 1


def test_freeze_refuses_incomplete_corpus_and_does_not_count_variants_twice(tmp_path) -> None:
    """缺失类别与未审阅标注必须拒绝冻结，同源不同截图不能增加来源配额。"""
    sample, _, _ = _review_fixture(tmp_path)
    variant = {**sample, "sample_id": "fixture-variant", "variant_of": sample["sample_id"]}
    manifest = tmp_path / "corpus/manifest.jsonl"
    with manifest.open("a") as stream:
        stream.write(json.dumps(variant) + "\n")
    policy = tmp_path / "policy.json"
    _json(
        policy,
        {
            "main_categories": ["web"],
            "minimum_sources_per_main_category": 4,
            "corpus_splits": {"dev": 6, "validation": 3, "holdout": 3},
        },
    )
    assert freeze(argparse.Namespace(root=tmp_path, policy=policy)) == 1
    assert not (tmp_path / "corpus/corpus-lock.json").exists()
    report = json.loads(next((tmp_path / "corpus").glob("freeze-audit-*.json")).read_text())
    assert report["counts_by_source_group"]["web"]["dev"] == 1
    assert report["strict_unseen_claim"] is False
    assert "annotation_missing" in {item["reason"] for item in report["errors"]}


def test_verify_rechecks_expected_resource_rejection_without_success_artifacts(tmp_path) -> None:
    """资源样本需要真实再次触发预算保护，且不能遗留看似成功的PDF或计划。"""
    sample, _, _ = _review_fixture(tmp_path)
    sample["expected_preparation_status"] = "resource_limit"
    _write_fixture_manifest(tmp_path, sample)
    run = tmp_path / "rounds/RTEST"
    metadata = json.loads((run / "run.json").read_text())
    metadata["configuration"] = {"max_source_pixels": 100}
    _json(run / "run.json", metadata)
    folder = run / "samples/fixture"
    (folder / "plan.json").unlink()
    (folder / "pages.pdf").unlink()
    record = {"status": "expected_resource_limit", "source_sha256": sample["input_sha256"]}
    _json(folder / "result.json", record)
    args = argparse.Namespace(root=tmp_path, run_id="RTEST", require_verdicts=False)
    assert verify(args) == 0
    (folder / "pages.pdf").write_bytes(b"incomplete-output")
    assert verify(args) == 1


def test_baseline_partial_directory_is_retried_instead_of_silently_skipped(tmp_path) -> None:
    """复现旧JPEG的65500边长限制，失败目录必须有记录，下一次尝试也必须实际失败。"""
    sample, _, _ = _review_fixture(tmp_path)
    source = tmp_path / sample["input_path"]
    with Image.new("RGB", (2, 65501), "white") as image:
        image.save(source)
    sample.update(input_sha256=_sha(source), width_px=2, height_px=65501)
    _write_fixture_manifest(tmp_path, sample)
    directory = tmp_path / "baselines/unsplit/fixture"
    directory.mkdir(parents=True)
    args = argparse.Namespace(root=tmp_path, kind="unsplit", split="dev", sample_id=["fixture"])
    assert baseline(args) == 1
    assert json.loads((directory / "result.json").read_text())["status"] == "failed"
    assert baseline(args) == 1
    assert (directory / "attempt-001/result.json").is_file()


@pytest.mark.parametrize("with_icc", [False, True])
def test_fixed_height_baseline_preserves_rgb_profile(tmp_path, with_icc) -> None:
    """固定页高基线应能封装普通 PNG，并原样保存带 RGB 配置的样本。"""
    from PIL import ImageCms
    from pypdf import PdfReader

    sample, _, _ = _review_fixture(tmp_path)
    profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes() if with_icc else None
    source = tmp_path / sample["input_path"]
    with Image.new("RGB", (40, 100), "white") as image:
        image.save(source, icc_profile=profile)
    sample["input_sha256"] = _sha(source)
    _write_fixture_manifest(tmp_path, sample)
    args = argparse.Namespace(root=tmp_path, kind="fixed-height", split="dev", sample_id=["fixture"])
    assert baseline(args) == 0
    directory = tmp_path / "baselines/fixed-height/fixture"
    plan = json.loads((directory / "plan.json").read_text(encoding="utf-8"))
    assert plan.get("normalized_icc_sha256") == (hashlib.sha256(profile).hexdigest() if with_icc else None)
    pages = PdfReader(directory / "pages.pdf").pages
    assert len(pages) == 2
    for page in pages:
        color = page["/Resources"]["/XObject"]["/Image0"]["/ColorSpace"]
        if with_icc:
            assert color[0] == "/ICCBased" and color[1].get_object().get_data() == profile
        else:
            assert color == "/DeviceRGB"


def test_baseline_identity_checks_successful_retry_and_missing_artifacts(tmp_path) -> None:
    """已成功的重试可续跑跳过；文件消失或身份变化不能冒充已冻结基线。"""
    directory = tmp_path / "baseline"
    attempt = directory / "attempt-001"
    attempt.mkdir(parents=True)
    (attempt / "pages.pdf").write_bytes(b"test-only-pdf-identity")
    source = {"input_sha256": "0" * 64}
    _json(attempt / "record.json", {**source, "pdf_sha256": _sha(attempt / "pages.pdf")})
    assert _baseline_target(directory, source) is None
    (attempt / "pages.pdf").unlink()
    with pytest.raises(ValueError, match="identity"):
        _baseline_target(directory, source)


def test_cut_preview_uses_same_white_alpha_normalization_as_pdf(tmp_path) -> None:
    """审阅图与生成PDF必须使用同一规范背景，不能把透明源的黑色底值显示成内容。"""
    source = tmp_path / "alpha.png"
    with Image.new("RGBA", (5, 10), (0, 0, 0, 0)) as image:
        image.putpixel((2, 2), (255, 0, 0, 128))
        image.save(source)
    output = tmp_path / "review"
    output.mkdir()
    _cut_previews(source, (0, 10), output)
    with Image.open(output / "overview.png") as preview:
        assert preview.getpixel((0, 0)) == (255, 255, 255)
        assert preview.getpixel((2, 2)) == (255, 127, 127)


def test_freeze_v2_counts_distinct_tiers_and_requires_only_gold_gt(tmp_path):
    """使用发布策略检查配额，再缩小配额验证非黄金样本不需要提交全源标注。"""
    from pathlib import Path

    sample, _, _ = _review_fixture(tmp_path, reviewed=True)
    sample["fixed_gold"] = True
    variant = {**sample, "sample_id": "variant", "fixed_gold": False, "annotation_path": None, "variant_of": "fixture"}
    (tmp_path / "corpus/manifest.jsonl").write_text("\n".join(map(json.dumps, (sample, variant))) + "\n")
    policy = Path(__file__).parents[1] / ".baseline/long-image-pagination/evaluation-policy-v2.json"
    args = argparse.Namespace(root=tmp_path, policy=policy)
    assert freeze(args) == 1
    report = json.loads(next((tmp_path / "corpus").glob("freeze-audit-*.json")).read_text())
    assert {e["reason"] for e in report["errors"]} == {"source_quota"}
    counts = report["counts_by_source_group"]
    assert counts["tier_1_core_documents"] == counts["fixed_gold_documents_with_forbidden_region_gt"] == 1
    adjusted = json.loads(policy.read_text())
    adjusted["tiers"].update(counts)
    args.policy = tmp_path / "subset-policy.json"
    _json(args.policy, adjusted)
    assert freeze(args) == 0


@pytest.mark.parametrize("remote", [False, True])
def test_download_validates_before_replacing_and_rechecks_cache(tmp_path, remote):
    """错误摘要不得覆盖旧件或注册缓存；本地和 URL 输入都在验证后原子发布。"""
    from tools.long_image_pagination import _download, collect

    source = tmp_path / "origin.png"
    with Image.new("RGB", (3, 3)) as image:
        image.save(source)
    record = {
        "sample_id": "s",
        "category": "normal",
        "filename": "source.png",
        "source_url": source.as_uri(),
        "expected_sha256": "0" * 64,
    }
    if not remote:
        record["local_path"] = str(source)
    cached = tmp_path / "corpus/raw/s/source.png"
    cached.parent.mkdir(parents=True)
    cached.write_bytes(b"old")
    with pytest.raises(ValueError, match="SHA-256"):
        _download(record, cached)
    assert cached.read_bytes() == b"old" and not list(cached.parent.glob("*.part"))
    record["expected_sha256"] = _sha(source)
    args = argparse.Namespace(root=tmp_path, sources=tmp_path / "sources.jsonl", sample_id=[])
    args.sources.write_text(json.dumps(record) + "\n")
    assert collect(args) == 1 and not (tmp_path / "corpus/manifest.jsonl").exists()
    _download(record, cached)
    assert collect(args) == 0 and cached.read_bytes() == source.read_bytes()


@pytest.mark.parametrize("conflict", [False, True])
def test_stitch_rejects_budget_and_output_conflicts_before_rendering(tmp_path, monkeypatch, conflict):
    """多页合计像素超额或已有产物时，不调用渲染器、不写入任何条带。"""
    import pypdfium2
    from pypdf import PdfWriter
    from tools.long_image_pagination import stitch

    folder = tmp_path / "corpus/raw/s"
    _json(folder / "source.json", {"sample_id": "s"})
    with PdfWriter() as writer:
        for _ in range(2):
            writer.add_blank_page(10, 50)
        writer.write(folder / "source.pdf")
    args = argparse.Namespace(root=tmp_path, sample_id="s", width=10, gap=1, max_pixels=1000)
    output = tmp_path / "corpus/normalized/s"
    if conflict:
        output.mkdir(parents=True)
        (output / "page-0001.png").write_bytes(b"keep")
    monkeypatch.setattr(pypdfium2.PdfPage, "render", lambda *_a, **_kw: pytest.fail("unexpected render"))
    with pytest.raises(ValueError, match="exists" if conflict else "pixel budget"):
        stitch(args)
    assert not (output / "page-0000.png").exists()
    if conflict:
        assert (output / "page-0001.png").read_bytes() == b"keep"
