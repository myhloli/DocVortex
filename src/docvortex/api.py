"""独立文档引擎的分阶段 API 与完整转换入口。"""

from __future__ import annotations

import json
import time
from dataclasses import replace
from io import BytesIO
from pathlib import Path
from typing import TYPE_CHECKING, Literal

from .assets import AssetStore
from .document.filetypes import IWORK_EXTENSIONS
from .document.source import HtmlSourceContext, InputFileSuffix, prepare_source
from .render.contracts import DocxRenderOptions, EpubRenderOptions, PdfRenderOptions, RenderFormat, RenderOptions
from .result import AnalysisResult, Diagnostic, DocumentResult, ExportResult, MetadataResult, RenderArtifact
from .schema import DocumentMetadata, FileSuffix, MiddleJson, ModelJson, PageInfo, Producer
from .version import __version__

if TYPE_CHECKING:
    from .analyzers.native.contracts import NativeBinaryAnalyzer
    from .document.pdf._document import PDFDocument


def extract_metadata(
    source: str | Path | bytes | PDFDocument,
    *,
    file_suffix: InputFileSuffix | None = None,
    source_context: HtmlSourceContext | None = None,
) -> MetadataResult:
    """读取完整源文档的声明属性，不运行正文分析或 PDF 分类。"""
    from .metadata import extract_metadata as extract

    return extract(source, file_suffix=file_suffix, source_context=source_context)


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
    from .analyzers.native import models
    from .errors import DocumentError, InvalidRequestError

    if parse_mode not in {"auto", "txt", "ocr"}:
        raise InvalidRequestError("parse_mode_invalid", "parse_mode must be auto, txt, or ocr", "parse_mode")
    if pdf_structure not in {"auto", "off"}:
        raise InvalidRequestError("pdf_structure_invalid", "pdf_structure must be auto or off", "pdf_structure")

    started = time.perf_counter()
    native_diagnostics: tuple[Diagnostic, ...] = ()
    extensions = {}
    prepared = prepare_source(
        source,
        file_suffix=file_suffix,
        page_range=page_range,
        source_context=source_context,
        preserve_pdf_structure=pdf_structure == "auto" and parse_mode != "ocr",
    )
    try:
        if prepared.file_suffix != "pdf" and pdf_structure != "auto":
            raise InvalidRequestError("pdf_structure_invalid", "pdf_structure is supported only for PDF", "pdf_structure")
        if prepared.file_suffix != "pdf" and parse_mode != "auto":
            raise InvalidRequestError("parse_mode_invalid", "Explicit parse modes are supported only for PDF", "parse_mode")
        properties = prepared.source_properties
        metadata_diagnostics = tuple(Diagnostic("read_metadata_failed", message) for message in prepared.metadata_warnings)
        if prepared.file_suffix not in {"pdf", "mhtml", "tex", *IWORK_EXTENSIONS}:
            try:
                extracted = extract_metadata(
                    prepared.data, file_suffix=prepared.file_suffix, source_context=prepared.source_context
                )
                properties = extracted.metadata.document
                metadata_diagnostics = extracted.diagnostics
            except DocumentError as exc:
                if exc.code == "resource_limit":
                    raise
                # 正文读取器仍负责输入有效性；可选属性提取失败不能阻断正文解析。
                metadata_diagnostics = (Diagnostic(exc.code, str(exc)),)
        if prepared.file_suffix == "pdf":
            from .document.pdf.layout import LAYOUT_EXTENSION, attach_layout_image_rotations, extract_layout_geometry
            from .document.pdf.visuals import attach_visual_block_images_from_pdf

            assert prepared.document is not None
            pdf_model = models.PdfModel()
            tagged = (
                pdf_model._prepare_structure(prepared.document) if pdf_structure == "auto" and parse_mode != "ocr" else None
            )
            resolved_mode = (
                ("txt" if tagged is not None and tagged.complete else prepared.document.classify())
                if parse_mode == "auto"
                else parse_mode
            )
            if resolved_mode == "ocr":
                raise DocumentError(
                    "pdf_ocr_unsupported",
                    "PDF OCR is not supported by DocVortex. Please download and install MinerU to process this document: "
                    "https://github.com/opendatalab/MinerU",
                )
            geometry, geometry_diagnostics = extract_layout_geometry(prepared.document, prepared.page_index_map)
            extensions[LAYOUT_EXTENSION] = geometry
            native_diagnostics += geometry_diagnostics
            pages = (
                pdf_model.predict(prepared.document)
                if pdf_structure == "auto"
                else pdf_model.predict(prepared.document, pdf_structure=pdf_structure)
            )
            native_diagnostics += pdf_model.diagnostics
            extensions.update(pdf_model.extensions)
            attach_visual_block_images_from_pdf(prepared.document, pages)
            attach_layout_image_rotations(geometry, pages, prepared.page_index_map)
        elif prepared.file_suffix == "ofd":
            ofd_model = models.OfdModel()
            pages = ofd_model.predict(BytesIO(prepared.data))
            native_diagnostics = tuple(
                Diagnostic(str(item["code"]), str(item["message"]), item.get("page_index")) for item in ofd_model.diagnostics
            )
        elif prepared.file_suffix == "html":
            pages = models.HtmlModel().predict(BytesIO(prepared.data), source_context=prepared.source_context)
        elif prepared.file_suffix == "mhtml":
            from .analyzers.native.mhtml.converter import MhtmlConverter

            converter = MhtmlConverter()
            converter.convert(BytesIO(prepared.data), source_context=prepared.source_context)
            pages = converter.pages
            properties = converter.properties
            native_diagnostics = converter.diagnostics
        elif prepared.file_suffix == "tex":
            from .analyzers.native.tex import convert_tex

            pages, properties, native_diagnostics = convert_tex(prepared.data)
        elif prepared.file_suffix in IWORK_EXTENSIONS:
            from .analyzers.native.office.iwork.converter import convert_iwork

            pages, properties, native_diagnostics = convert_iwork(prepared.data, prepared.file_suffix)
        elif prepared.file_suffix in {"csv", "tsv"}:
            pages = models.CsvModel().predict(BytesIO(prepared.data), prefer_tab=prepared.file_suffix == "tsv")
        else:
            model_types: dict[FileSuffix, type[NativeBinaryAnalyzer]] = {
                "epub": models.EpubModel,
                "doc": models.DocModel,
                "docx": models.DocxModel,
                "ppt": models.PptModel,
                "pptx": models.PptxModel,
                "xls": models.XlsModel,
                "xlsx": models.XlsxModel,
                "rtf": models.RtfModel,
                "odt": models.OdtModel,
                "ods": models.OdsModel,
                "odp": models.OdpModel,
            }
            pages = model_types[prepared.file_suffix]().predict(BytesIO(prepared.data))
        if prepared.source_file_suffix:
            extensions["source_file_suffix"] = prepared.source_file_suffix
        model = ModelJson(
            pages=pages,
            extensions=extensions,
            page_index_map=prepared.page_index_map or [],
            metadata=DocumentMetadata(
                file_suffix=prepared.file_suffix, producer=Producer(name="docvortex", version=__version__), document=properties
            ),
        )
        diagnostics = (
            metadata_diagnostics
            + native_diagnostics
            + tuple(
                Diagnostic("broken_page", "The selected PDF page could not be loaded", index)
                for index in prepared.broken_page_indices
            )
        )
        return AnalysisResult(model, diagnostics=diagnostics, elapsed_seconds=time.perf_counter() - started)
    finally:
        prepared.close()


def postprocess(
    analysis: AnalysisResult | ModelJson, *, assets: AssetStore | None = None, keep_model_json: bool = False
) -> DocumentResult:
    """执行确定性后处理并物化结果素材，智能增强由上层显式调用。"""
    from .export._images import _materialize_owned_images
    from .postprocess.document import model_json_to_middle_json

    if isinstance(analysis, AnalysisResult):
        model, diagnostics = analysis.model_json, analysis.diagnostics
        if assets is None:
            assets = analysis.assets
    else:
        model, diagnostics = analysis, ()
    middle = model_json_to_middle_json(model)
    if model.page_index_map:
        pages = {page.page_idx: page for page in middle.pages}
        for diagnostic in diagnostics:
            if diagnostic.code == "broken_page" and diagnostic.page_index is not None:
                pages.setdefault(diagnostic.page_index, PageInfo(page_idx=diagnostic.page_index))
        middle.pages = [pages[index] for index in sorted(pages)]
    # 转换层已深复制页面、metadata 和 extensions；此新文档尚未交给外部调用方。
    middle, result_assets = _materialize_owned_images(middle, assets)
    return DocumentResult(middle, result_assets, model if keep_model_json else None, diagnostics)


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
    return postprocess(
        analyze(
            source,
            file_suffix=file_suffix,
            page_range=page_range,
            source_context=source_context,
            parse_mode=parse_mode,
            pdf_structure=pdf_structure,
        ),
        keep_model_json=keep_model_json,
    )


def render(
    middle_json: MiddleJson,
    output_format: RenderFormat | str,
    *,
    assets: AssetStore | None = None,
    options: RenderOptions | None = None,
) -> RenderArtifact:
    """把同一语义文档编码为目标文件，返回值不产生文件系统副作用。"""
    from .export.files import materialize_middle
    from .render._internal.common.context import owned_render_document
    from .render.api import render as render_value

    target = RenderFormat(output_format)
    middle, resolved_assets = materialize_middle(middle_json, assets)
    if target is RenderFormat.LATEX:
        from .export._images import _prepare_latex_images

        resolved_assets = _prepare_latex_images(middle, resolved_assets)
    resolver_options = {
        RenderFormat.DOCX: DocxRenderOptions,
        RenderFormat.EPUB: EpubRenderOptions,
        RenderFormat.PDF: PdfRenderOptions,
    }
    if target in resolver_options:
        if options is None:
            options = resolver_options[target](asset_resolver=resolved_assets.__getitem__)
        elif isinstance(options, resolver_options[target]) and options.asset_resolver is None:
            options = replace(options, asset_resolver=resolved_assets.__getitem__)
    diagnostics: tuple[Diagnostic, ...] = ()
    with owned_render_document(middle):
        if target is RenderFormat.PDF:
            from .render._internal.pdf.diagnostics import collect_pdf_diagnostics

            with collect_pdf_diagnostics() as pdf_diagnostics:
                value = render_value(middle, target, options=options)
            diagnostics = tuple(pdf_diagnostics)
        else:
            value = render_value(middle, target, options=options)
    if isinstance(value, bytes):
        content = value
    elif isinstance(value, str):
        content = value.encode("utf-8")
    else:
        content = json.dumps(value, ensure_ascii=False, indent=2).encode("utf-8")
    mime_types = {
        RenderFormat.MARKDOWN: "text/markdown",
        RenderFormat.HTML: "text/html",
        RenderFormat.LATEX: "application/x-tex",
        RenderFormat.DOCX: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        RenderFormat.EPUB: "application/epub+zip",
        RenderFormat.PDF: "application/pdf",
    }
    packaged = target in resolver_options
    return RenderArtifact(
        content,
        target,
        mime_types.get(target, "application/json"),
        AssetStore() if packaged else resolved_assets,
        diagnostics=diagnostics,
    )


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
