"""验证 OCR 移除后的公开错误、离线边界和 PDF 资源生命周期。"""

from __future__ import annotations

import subprocess
import sys
from io import BytesIO
from pathlib import Path

import pytest
from reportlab.pdfgen.canvas import Canvas

import docvortex
from docvortex.errors import DocumentError, InvalidRequestError

OCR_MESSAGE = (
    "PDF OCR is not supported by DocVortex. Please download and install MinerU to process this document: "
    "https://github.com/opendatalab/MinerU"
)


def _pdf_bytes(pages: int = 1) -> bytes:
    """生成有足够原生文字的 PDF，支持抽页和真实文本解析回归。"""
    output = BytesIO()
    canvas = Canvas(output)
    for page in range(pages):
        for row in range(30):
            canvas.drawString(30, 800 - row * 20, f"Page {page + 1}, native document line {row}.")
        canvas.showPage()
    canvas.save()
    return output.getvalue()


def test_auto_native_selection_preserves_page_map() -> None:
    """真实原生 PDF 的自动分类和抽页映射继续贯穿模型与最终结果。"""
    result = docvortex.parse(_pdf_bytes(3), file_suffix="pdf", page_range="2", keep_model_json=True)
    assert result.model_json.page_index_map == [1]
    assert [page.page_idx for page in result.middle_json.pages] == [1]
    assert "Page 2" in result.middle_json.to_json()
    assert "Page 1" not in result.middle_json.to_json()


def test_real_scan_remains_classifiable_but_cannot_be_parsed() -> None:
    """扫描样本仍可独立分类和读取元数据，默认解析返回明确的能力错误。"""
    source = Path(__file__).resolve().parents[1] / "demo/pdfs/small_ocr.pdf"
    result = subprocess.run(
        [sys.executable, "-IB", "-m", "docvortex.cli", "classify", str(source)],
        capture_output=True,
        text=True,
        check=True,
        timeout=60,
    )
    assert result.stdout.strip() == "ocr"
    assert docvortex.extract_metadata(source).metadata.file_suffix == "pdf"
    with pytest.raises(DocumentError) as captured:
        docvortex.parse(source)
    assert captured.value.code == "pdf_ocr_unsupported"
    assert str(captured.value) == OCR_MESSAGE


@pytest.mark.parametrize("mode", ["txt", "ocr", "invalid"])
def test_non_pdf_explicit_modes_still_invalid(mode: str) -> None:
    """非 PDF 继续使用既有参数错误，默认模式仍正常解析。"""
    with pytest.raises(InvalidRequestError) as captured:
        docvortex.analyze(b"<p>Hello</p>", file_suffix="html", parse_mode=mode)
    assert captured.value.code == "parse_mode_invalid"
    assert captured.value.param == "parse_mode"
    assert docvortex.analyze(b"<p>Hello</p>", file_suffix="html").model_json.pages


def test_invalid_pdf_mode_still_invalid() -> None:
    """非法 PDF 模式保留参数错误，不能被误报为 OCR 能力错误。"""
    with pytest.raises(InvalidRequestError) as captured:
        docvortex.analyze(_pdf_bytes(), file_suffix="pdf", parse_mode="invalid")
    assert captured.value.code == "parse_mode_invalid"
    assert captured.value.param == "parse_mode"
