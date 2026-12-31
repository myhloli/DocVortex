"""原有 Python 接口，处理逻辑统一委托 Rust SDK。"""

from __future__ import annotations

from pathlib import Path
from typing import TYPE_CHECKING, Literal, TypeAlias

from . import _bridge
from .assets import AssetStore
from .document.contracts import HtmlSourceContext
from .render.contracts import RenderFormat, RenderOptions
from .result import AnalysisResult, DocumentResult, ExportResult, MetadataResult, RenderArtifact
from .schema import DocumentMetadata, FileSuffix, MiddleJson, ModelJson

InputFileSuffix: TypeAlias = FileSuffix | Literal["wps", "et", "dps"]
if TYPE_CHECKING:
    from .document.pdf import PDFDocument


def extract_metadata(
    source: str | Path | bytes | PDFDocument,
    *,
    file_suffix: InputFileSuffix | None = None,
    source_context: HtmlSourceContext | None = None,
) -> MetadataResult:
    """读取完整源文档的声明属性，不运行正文分析或 PDF 分类。"""
    data = _bridge.read("metadata", source, file_suffix, source_context)
    return MetadataResult(DocumentMetadata.model_validate_json(data["metadata"]), _bridge.notes(data), data["suffix"])


def analyze(
    source: str | Path | bytes | PDFDocument,
    *,
    file_suffix: InputFileSuffix | None = None,
    page_range: str = "",
    source_context: HtmlSourceContext | None = None,
    parse_mode: Literal["auto", "txt", "ocr"] = "auto",
    pdf_structure: Literal["auto", "off"] = "auto",
) -> AnalysisResult:
    """分析原生文档；PDF 自动分类或显式模式需要 OCR 时提示改用 MinerU。"""
    data = _bridge.read("analyze", source, file_suffix, source_context, page_range, parse_mode, pdf_structure)
    return AnalysisResult(ModelJson.from_json(data["model"]), AssetStore(data["assets"]), _bridge.notes(data), data["elapsed"])


def postprocess(
    analysis: AnalysisResult | ModelJson, *, assets: AssetStore | None = None, keep_model_json: bool = False
) -> DocumentResult:
    """执行确定性后处理并物化结果素材，智能增强由上层显式调用。"""
    if isinstance(analysis, AnalysisResult):
        model, diagnostics = analysis.model_json, analysis.diagnostics
        if assets is None:
            assets = analysis.assets
    else:
        model, diagnostics = analysis, ()
    result = _bridge.invoke(
        "postprocess",
        model.to_json(indent=None),
        list(assets.items()) if assets else [],
        _bridge.encode_notes(diagnostics),
        keep_model_json,
    )
    doc = _bridge.document(result)
    if keep_model_json:
        doc.model_json = model
    return doc


def parse(
    source: str | Path | bytes | PDFDocument,
    *,
    file_suffix: InputFileSuffix | None = None,
    page_range: str = "",
    source_context: HtmlSourceContext | None = None,
    keep_model_json: bool = False,
    parse_mode: Literal["auto", "txt", "ocr"] = "auto",
    pdf_structure: Literal["auto", "off"] = "auto",
) -> DocumentResult:
    """完成输入、分析及后处理，返回可脱离原文件使用的结果。"""
    data = _bridge.read("parse", source, file_suffix, source_context, page_range, parse_mode, pdf_structure, keep_model_json)
    return _bridge.document(data)


def render(
    middle_json: MiddleJson,
    output_format: RenderFormat | str,
    *,
    assets: AssetStore | None = None,
    options: RenderOptions | None = None,
) -> RenderArtifact:
    """把同一语义文档编码为目标文件，返回值不产生文件系统副作用。"""
    return _bridge.render(middle_json, output_format, options, assets, kind="artifact")


def convert(
    source: str | Path | bytes | PDFDocument,
    output_path: str | Path,
    *,
    output_format: RenderFormat | str = RenderFormat.MARKDOWN,
    file_suffix: InputFileSuffix | None = None,
    page_range: str = "",
    source_context: HtmlSourceContext | None = None,
    options: RenderOptions | None = None,
    overwrite: bool = False,
    parse_mode: Literal["auto", "txt", "ocr"] = "auto",
    pdf_structure: Literal["auto", "off"] = "auto",
) -> ExportResult:
    """按指定解析模式完成转换，并返回实际写出的文件路径。"""
    result = parse(
        source,
        file_suffix=file_suffix,
        page_range=page_range,
        source_context=source_context,
        parse_mode=parse_mode,
        pdf_structure=pdf_structure,
    )
    return result.export(output_path, output_format=output_format, options=options, overwrite=overwrite)


__all__ = ["extract_metadata", "analyze", "postprocess", "parse", "render", "convert"]
