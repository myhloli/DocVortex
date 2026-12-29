"""覆盖全部二十一种原生文档输入与七种输出的独立端到端矩阵。"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

import docvortex
from docvortex.document.filetypes import IMAGE_EXTENSIONS, PARSEABLE_EXTENSIONS, WPS_EXTENSIONS
from docvortex.render.contracts import RenderFormat
from _epub_test_utils import build_epub_fixture
from _odf_test_utils import build_odt_fixture, build_odp_fixture, build_ods_fixture
from _ofd_test_utils import build_multi_document_ofd
from _mhtml_test_utils import build_mhtml_fixture


def source_payload(suffix: str) -> bytes:
    """使用迁移的公共样例和合成容器构造原生输入。"""
    root = Path(__file__).resolve().parents[1]
    builders = {
        "epub": build_epub_fixture,
        "mhtml": build_mhtml_fixture,
        "ofd": build_multi_document_ofd,
        "odt": build_odt_fixture,
        "odp": build_odp_fixture,
        "ods": build_ods_fixture,
    }
    if suffix in builders:
        return builders[suffix]()
    if suffix in {"pages", "numbers", "key", "tex"}:
        family = "tex" if suffix == "tex" else "iwork"
        return (root / f"tests/fixtures/{family}/sample.{suffix}").read_bytes()
    if suffix == "csv":
        return b"name,value\nalpha,1\nbeta,2\n"
    if suffix == "tsv":
        return b"name\tvalue\nalpha\t1\nbeta\t2\n"
    if suffix == "html":
        return b"<html><h1>Title</h1><p>Native conversion</p></html>"
    if suffix == "pdf":
        return (root / "demo/pdfs/mixed_elements_pages_39_40.pdf").read_bytes()
    return next((root / "demo/ms_office_docs").glob(f"*.{suffix}")).read_bytes()


@pytest.mark.parametrize("ext", sorted(PARSEABLE_EXTENSIONS - IMAGE_EXTENSIONS - WPS_EXTENSIONS))
def test_original_suffix_on_named_inputs(tmp_path: Path, ext: str) -> None:
    """原始扩展名独立于规范格式，WPS 的六种容器组合由专门的回归用例覆盖。"""
    suffix = {"htm": "html", "shtml": "html", "mht": "mhtml", "latex": "tex"}.get(ext, ext)
    source = tmp_path / f"报告.v1.{ext.upper()}"
    source.write_bytes(source_payload(suffix))
    inspected = docvortex.extract_metadata(source)
    assert inspected.source_file_suffix == ext and inspected.metadata.file_suffix == suffix
    result = docvortex.parse(source, keep_model_json=True)
    for document in (result.model_json, result.middle_json):
        assert document.metadata.file_suffix == suffix
        assert document.extensions["source_file_suffix"] == ext


def test_source_suffix_bundle_and_structured_content(tmp_path: Path) -> None:
    """来源后缀可脱离原件保存，裸字节、无后缀路径和显式格式提示不能伪造文件名。"""
    source = tmp_path / "article.LaTeX"
    data = source_payload("tex")
    source.write_bytes(data)
    result = docvortex.parse(source, keep_model_json=True)
    result.save_bundle(tmp_path / "bundle")
    unnamed = source.rename(tmp_path / "article")
    restored = docvortex.load_bundle(tmp_path / "bundle")
    assert restored.model_json.extensions["source_file_suffix"] == "latex"
    assert restored.middle_json.extensions["source_file_suffix"] == "latex"
    content = docvortex.render_artifact(restored.middle_json, "structured_content")
    assert json.loads(content.content)["extensions"]["source_file_suffix"] == "latex"
    for value in (unnamed, data):
        assert docvortex.extract_metadata(value, file_suffix="tex").source_file_suffix is None
        assert "source_file_suffix" not in docvortex.analyze(value, file_suffix="tex").model_json.extensions


@pytest.mark.parametrize(
    "suffix",
    [
        "pdf",
        "doc",
        "docx",
        "ppt",
        "pptx",
        "xls",
        "xlsx",
        "rtf",
        "csv",
        "tsv",
        "html",
        "mhtml",
        "epub",
        "ofd",
        "odt",
        "ods",
        "odp",
        "pages",
        "numbers",
        "key",
        "tex",
    ],
)
def test_all_native_formats_render_all_targets(suffix: str, monkeypatch: pytest.MonkeyPatch) -> None:
    """每种原生格式完成分析、后处理和七种目标编码，不导入宿主。"""
    if suffix != "pdf":
        from docvortex import content

        def forbidden(_pages: object) -> None:
            """非 PDF 格式不应调用 PDF 专用文字清洗。"""
            raise AssertionError("PDF normalization used for another input format")

        monkeypatch.setattr(content, "normalize_pdf_model_text", forbidden)
    result = docvortex.parse(source_payload(suffix), file_suffix=suffix, keep_model_json=True)
    assert result.middle_json.pages
    assert result.model_json is not None
    assert "source_file_suffix" not in result.model_json.extensions
    assert "source_file_suffix" not in result.middle_json.extensions
    before = result.to_dict()
    for target in RenderFormat:
        artifact = docvortex.render_artifact(result.middle_json, target, assets=result.assets)
        assert artifact.content, (suffix, target)
    assert result.to_dict() == before
