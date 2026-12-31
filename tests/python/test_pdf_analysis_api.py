"""验证区域分析公开接口的证据所有权、缓存与输出契约。"""

from __future__ import annotations

from copy import deepcopy
from importlib import import_module
from importlib.util import find_spec
from io import BytesIO
from typing import get_type_hints

import pytest
from reportlab.pdfgen.canvas import Canvas

from docvortex.analyzers.pdf import (
    PageLayoutAssessment,
    PDFTablePage,
    PDFTableResult,
    PDFTextEvidence,
    PDFTextLine,
    PDFTextScriptLine,
    PDFTextScriptRange,
    apply_text_evidence,
    assess_layout_page,
    is_generated_cjk_space,
    is_ligature_expansion_space,
    prepare_table_page,
    prepare_text_evidence,
    project_native_table_text,
    recover_table_region,
)
from docvortex.document.pdf import PDFDocument
from docvortex.public_api import PUBLIC_API


def test_public_api_manifest_exports_exist() -> None:
    """静态清单中的模块和符号必须真实可用，不接受过期或仅存在于测试的声明。"""
    for module, names in PUBLIC_API.items():
        imported = import_module(module)
        for name in names:
            if f"{module}.{name}" in PUBLIC_API:
                assert import_module(f"{module}.{name}")
            else:
                assert hasattr(imported, name), f"{module}.{name}"


def test_public_api_manifest_covers_explicit_exports() -> None:
    """公开模块的显式导出必须登记，避免清单遗漏已可跨库使用的入口。"""
    for module, names in PUBLIC_API.items():
        imported = import_module(module)
        missing = set(getattr(imported, "__all__", ())) - set(names)
        assert not missing, f"{module}: {sorted(missing)}"


def test_public_api_facades_preserve_shared_types_and_entrypoints() -> None:
    """顶层便捷入口和渲染门面的类型保持同一对象，确保宿主注解与类型判断兼容。"""
    root = import_module("docvortex")
    api = import_module("docvortex.api")
    results = import_module("docvortex.result")
    render = import_module("docvortex.render")
    contracts = import_module("docvortex.render.contracts")
    for name in ("AnalysisResult", "DocumentResult", "ExportResult", "MetadataResult", "RenderArtifact"):
        assert getattr(root, name) is getattr(results, name)
    assert root.postprocess_document is api.postprocess
    assert root.render_artifact is api.render
    for name in PUBLIC_API["docvortex.render.contracts"]:
        assert getattr(render, name) is getattr(contracts, name)


def test_new_api_annotations_resolve() -> None:
    """公共类型和函数不依赖调用方预加载旧模块才能解析注解。"""
    for value in (
        PageLayoutAssessment,
        assess_layout_page,
        is_generated_cjk_space,
        is_ligature_expansion_space,
        PDFTablePage,
        PDFTableResult,
        PDFTextEvidence,
        PDFTextLine,
        prepare_text_evidence,
        apply_text_evidence,
        prepare_table_page,
        recover_table_region,
        project_native_table_text,
    ):
        assert get_type_hints(value)


def test_assess_layout_page_scores_candidate_blocks_without_a_document() -> None:
    """同一对公式块分离时通过、交叠时触发碎裂，评分不修改候选布局。"""
    first = {"type": "equation", "bbox": [0.2, 0.40, 0.52, 0.48], "content": ""}
    separate = {"type": "equation", "bbox": [0.3, 0.50, 0.50, 0.56], "content": ""}
    overlapping = {"type": "equation", "bbox": [0.3, 0.41, 0.50, 0.47], "content": ""}
    blocks = [first, overlapping]
    original = deepcopy(blocks)

    assert assess_layout_page([first, separate]).confidence == 1.0
    assessment = assess_layout_page(blocks)
    assert isinstance(assessment, PageLayoutAssessment)
    assert assessment.confidence == 0.40
    assert assessment.domain_points["fragmentation"] == 60
    assert blocks == original


@pytest.mark.parametrize(
    "module",
    [
        "docvortex.analyzers.ocr",
        "docvortex.document.pdf.geometry",
        "docvortex.document.pdf.visual_geometry",
        "docvortex.document.pdf.document",
        "docvortex.document.pdf.text.contracts",
        "docvortex.analyzers.native.pdf.shared",
        "docvortex.analyzers.native.pdf.text_styles",
        "docvortex.analyzers.native.html.contracts",
        "docvortex.foundation.geometry",
        "docvortex.foundation.text",
        "docvortex.foundation.hyperlink",
        "docvortex.foundation.image",
        "docvortex.foundation.image_payload",
        "docvortex.foundation.platform",
    ],
)
def test_replaced_modules_are_removed(module: str) -> None:
    """被替代的 Python 入口本轮直接删除，不保留静态或动态兼容转发。"""
    try:
        entry = find_spec(module)
    except ModuleNotFoundError as exc:
        # Rust 迁移也可能连同私有父包一起移除。
        assert module.startswith(exc.name + ".")
    else:
        assert entry is None


def test_visual_text_lines_are_opt_in_and_detached_from_the_page() -> None:
    """仅显式调用者获得旋转后的视觉行，可在源页面关闭后继续进行区域回填。"""
    buffer = BytesIO()
    pdf = Canvas(buffer, pagesize=(250, 200))
    pdf.setPageRotation(180)
    pdf.drawString(15, 160, "Rotated native")
    pdf.save()

    with PDFDocument(buffer.getvalue()) as document:
        page = document[0]
        snapshot = page.get_snapshot()
        evidence = prepare_text_evidence(page, snapshot=snapshot, supported_angles=(0.0, 180.0), include_lines=True)
        assert not prepare_text_evidence(page, snapshot=snapshot).lines

    assert len(evidence.lines) == 1
    line = evidence.lines[0]
    assert line.text == "Rotated native"
    assert line.angle == 180
    assert line.row_index == 0
    assert line.chars[0]["char"] == "R"
    assert set(char["char_idx"] for char in line.chars) <= set(char["char_idx"] for char in evidence.geometry.chars)


def test_apply_evidence_does_not_modify_its_inputs() -> None:
    """最终物化仅更新目标 blocks，允许同一证据安全用于另一个结果。"""
    evidence = PDFTextEvidence(
        (100.0, 100.0),
        scripts=(
            PDFTextScriptLine(
                (10, 10, 30, 20),
                "x2",
                (PDFTextScriptRange(1, 2, "superscript", (20, 10, 25, 15), 1, False),),
                0,
                0,
            ),
        ),
    )
    before = deepcopy(evidence)
    blocks = [{"type": "text", "bbox": [0.1, 0.1, 0.3, 0.2], "content": "x2"}]
    apply_text_evidence(blocks, evidence)
    assert evidence == before
    assert blocks[0]["content"] == [
        {"type": "text", "content": "x"},
        {"type": "text", "content": "2", "styles": ["superscript"]},
    ]


def test_real_page_evidence_reuse_and_ownership():
    """在有原生网格和脚标的 PDF 上核对页归属、可复用证据、排除区域和失败后的生命周期。"""
    stream = BytesIO()
    canvas = Canvas(stream, pagesize=(360, 300))
    canvas.grid([20, 120, 220, 320], [60, 100, 140, 180, 220])
    for row in range(4):
        for col in range(3):
            canvas.drawString(30 + 100 * col, 76 + 40 * row, f"R{row}C{col}")
    canvas.setFont("Helvetica", 14)
    canvas.drawString(30, 260, "area in m")
    x = 30 + canvas.stringWidth("area in m", "Helvetica", 14)
    canvas.setFont("Helvetica", 8)
    canvas.drawString(x, 266, "2")
    canvas.setFont("Helvetica", 14)
    canvas.drawString(x + 6, 260, " of sample.")
    canvas.save()
    data = stream.getvalue()
    with PDFDocument(data) as doc, PDFDocument(data) as other:
        page = doc[0]
        snapshot = page.get_snapshot()
        with pytest.raises(ValueError, match="different PDF page"):
            prepare_table_page(other[0], snapshot=snapshot)
        with pytest.raises(ValueError, match="explicit geometry"):
            prepare_text_evidence(page, snapshot=snapshot, geometry=snapshot.text_geometry)
        evidence = prepare_text_evidence(page, snapshot=snapshot, include_lines=True)
        original = repr(evidence.geometry)
        geometry = evidence.geometry
        table = prepare_table_page(page, geometry=geometry, vector_geometry=evidence.vector_geometry)
        assert table.geometry is geometry
    excluded = prepare_text_evidence(page, snapshot=snapshot, excluded_script_regions=[(0, 0, 360, 300)])
    assert any(line.script_ranges for line in evidence.scripts)
    assert not any(line.script_ranges for line in excluded.scripts)
    assert repr(evidence.geometry) == original and evidence.lines
    bbox = (19.0, 79.0, 321.0, 241.0)
    projected = project_native_table_text(table, bbox)
    result = recover_table_region(table, bbox)
    assert result and "R0C0" in result.html and "R3C2" in result.html
    assert "R0C0" in projected and recover_table_region(table, bbox) == result
    assert recover_table_region(table, (0, 0, 10, 10)) is None
    assert repr(evidence.geometry) == original
