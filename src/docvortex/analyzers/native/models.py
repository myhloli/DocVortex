"""Flash PDF、EPUB、HTML、OFD、CSV 与 Office/RTF 文档模型。"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, BinaryIO, Literal

from docvortex.document.contracts import HtmlSourceContext

if TYPE_CHECKING:
    from ...document.pdf._document import PDFDocument
    from .contracts import PageLayoutAssessment, UnicodeErrorLineRepairer


class PdfModel:
    """编排结构优先 PDF 解析并保存最近一次结果的来源和诊断。"""

    def __init__(self) -> None:
        """保存本次结构分析结果与诊断，各文档间使用独立实例状态。"""
        self.diagnostics = ()
        self.layout_page_confidences: tuple[float, ...] = ()
        self.layout_page_assessments: tuple[PageLayoutAssessment, ...] = ()
        self.extensions = {}
        self._tagged = None
        self._prepared_document = None

    def _prepare_structure(self, pdf_doc: PDFDocument, *, collect_layout_diagnostics: bool = False):
        """在自动分类前获取结构覆盖证据，随后 predict 复用同一次读取。"""
        from .pdf.tagged import prepare_tagged_analysis

        if self._prepared_document is not pdf_doc or (
            collect_layout_diagnostics and self._tagged is not None and not self._tagged.collect_layout_diagnostics
        ):
            self._tagged = (
                prepare_tagged_analysis(pdf_doc, collect_layout_diagnostics=True)
                if collect_layout_diagnostics
                else prepare_tagged_analysis(pdf_doc)
            )
            self._prepared_document = pdf_doc
        return self._tagged

    def predict(
        self,
        pdf_doc: PDFDocument,
        *,
        pdf_structure: Literal["auto", "off"] = "auto",
        collect_layout_diagnostics: bool = False,
        unicode_error_line_repairer: UnicodeErrorLineRepairer | None = None,
    ) -> list[list[dict[str, Any]]]:
        """返回逐页模型。原生布局可按页回调修复映射错误行，标签布局沿用结构树文本。

        开启诊断时，layout_page_confidences 按物理页顺序提供 0 至 1 的版面伪置信度。
        """
        from ...content import normalize_pdf_model_text
        from .pdf import pipeline
        from ...errors import InvalidRequestError

        if pdf_structure not in {"auto", "off"}:
            raise InvalidRequestError("pdf_structure_invalid", "pdf_structure must be auto or off", "pdf_structure")
        self.diagnostics, self.extensions, self.layout_page_confidences, self.layout_page_assessments = (), {}, (), ()
        try:
            tagged = (
                self._prepare_structure(pdf_doc, **({"collect_layout_diagnostics": True} if collect_layout_diagnostics else {}))
                if pdf_structure == "auto"
                else None
            )
            major_missing_visuals: dict[int, str] = {}
            vector_summaries: dict[int, tuple[int, int, int]] = {}
            if tagged is None:
                analyze = pipeline._analyze_native_document
                if unicode_error_line_repairer is not None:
                    from functools import partial

                    analyze = partial(analyze, unicode_error_line_repairer=unicode_error_line_repairer)
                if collect_layout_diagnostics:
                    from .pdf.layout_diagnostics import suppress_repeated_marginal_visuals

                    layout_pages = []
                    pages = analyze(pdf_doc, layout_pages=layout_pages)
                    suppress_repeated_marginal_visuals(layout_pages)
                    program_controls = {i: ev.program_controls for i, ev in enumerate(layout_pages) if ev.program_controls}
                    vector_summaries = {
                        i: ev.vector_summary for i, ev in enumerate(layout_pages) if ev.vector_summary is not None
                    }
                    major_missing_visuals = {
                        index: reason
                        for index, (evidence, blocks) in enumerate(zip(layout_pages, pages, strict=True))
                        if (reason := evidence.major_missing_visual(blocks)) is not None
                    }
                    self.diagnostics = tuple(
                        diagnostic
                        for index, (evidence, blocks) in enumerate(zip(layout_pages, pages, strict=True))
                        for diagnostic in evidence.diagnose(blocks, index)
                    )
                else:
                    pages = analyze(pdf_doc)
            else:
                from ...document.pdf.structure import STRUCTURE_EXTENSION

                pages = tagged.predict(unicode_error_line_repairer=unicode_error_line_repairer)
                self.diagnostics = tuple(tagged.diagnostics)
                if collect_layout_diagnostics:
                    self.diagnostics += tagged.layout_diagnostics
                    program_controls = tagged.layout_program_controls
                    major_missing_visuals = tagged.layout_major_missing_visuals
                    vector_summaries = tagged.layout_vector_summaries
                self.extensions[STRUCTURE_EXTENSION] = tagged.extension()
            normalize_pdf_model_text(pages)
            if collect_layout_diagnostics:
                from ...document.pdf.native_contracts import PDFPageVectorGeometry
                from ...result import Diagnostic
                from .pdf import TEXT_OWNERSHIP
                from .pdf.layout_diagnostics import _pairs, discard_block_glyphs
                from .pdf.layout_risk_scoring import assess_layout_pages

                # 遮挡筛选可能连诊断依赖的源行也一并丢失，仅复核有足量原始字符的空页。
                ownership_pages = {d.page_index for d in self.diagnostics if d.code == TEXT_OWNERSHIP}
                for index, blocks in enumerate(pages):
                    if blocks or index in ownership_pages:
                        continue
                    if tagged is not None:
                        body_glyphs = sum(end - start for start, end in _pairs(tagged.layout_body_glyphs.get(index, b"")))
                        if body_glyphs < 50:
                            continue
                    if pdf_doc.page_char_count(index) < 50:
                        continue
                    drawn_chars = pdf_doc._count_unoccluded_drawn_chars(index)
                    if drawn_chars >= 50:
                        self.diagnostics += (
                            Diagnostic(TEXT_OWNERSHIP, f"页面含 {drawn_chars} 个绘制原生字符但未产出任何版面块", index),
                        )

                empty_vector_geometry = PDFPageVectorGeometry((), ())

                def vector_geometry(index):
                    """只为严重区域候选读取原生绘图几何，无矢量页直接复用空几何避免重开 PDFium。"""
                    if vector_summaries.get(index) == (0, 0, 0):
                        return pdf_doc.page_size(index), empty_vector_geometry
                    return pdf_doc.page_size(index), pdf_doc.get_page_vector_geometry(index)

                def source_lines(index):
                    """候选图框通过廉价几何预筛后，再核对可见 PDF 图层中的真实文字位置。"""
                    return pdf_doc.get_page_lines(index, visible_only=True)

                skip_vector_conflict = {
                    index
                    for index, (drawing_count, visible_paths, _) in vector_summaries.items()
                    if drawing_count < 2 and visible_paths < 3
                }
                assessments = assess_layout_pages(
                    pages,
                    program_controls=program_controls,
                    vector_geometry=vector_geometry,
                    page_size=pdf_doc.page_size,
                    source_lines=source_lines,
                    diagnostics=self.diagnostics,
                    major_missing_visuals=major_missing_visuals,
                    skip_vector_conflict=skip_vector_conflict,
                    skip_grid_risk={
                        index
                        for index, (drawing_count, visible_paths, _) in vector_summaries.items()
                        if drawing_count < 7 and visible_paths < 6
                    },
                )
                self.layout_page_assessments = assessments
                self.layout_page_confidences = tuple(item.confidence for item in assessments)
                for blocks in pages:
                    for block in blocks:
                        discard_block_glyphs(block)
            return pages
        finally:
            self._tagged = None
            self._prepared_document = None


class CsvModel:
    """将 CSV 分隔符文本包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO, *, prefer_tab: bool = False) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 CSV 二进制流，并返回单逻辑页 model_list。"""
        from .csv import convert_csv

        return convert_csv(file_binary, prefer_tab=prefer_tab)


class EpubModel:
    """将 EPUB OCF/OPF 文档包装为无状态 Flash 模型。"""

    def predict(
        self,
        file_binary: BinaryIO,
    ) -> list[list[dict[str, Any]]]:
        """转换调用方持有的整本 EPUB 流，并返回目录页和全部正文逻辑页。"""
        from .epub.converter import EpubConverter

        converter = EpubConverter()
        converter.convert(file_binary)
        return converter.pages


class HtmlModel:
    """将 standalone HTML 文档包装为无状态 Flash 模型。"""

    def predict(
        self,
        file_binary: BinaryIO,
        *,
        source_context: HtmlSourceContext | None = None,
    ) -> list[list[dict[str, Any]]]:
        """转换静态 HTML 流，并返回单逻辑页 model_list。"""
        from .html.converter import HtmlConverter

        converter = HtmlConverter()
        converter.convert(file_binary, source_context=source_context)
        return converter.pages


class OfdModel:
    """包装 OFD 固定版式解析，保留最近一次调用的非致命诊断。"""

    def __init__(self) -> None:
        """初始化实例级诊断，避免不同文档间串用结果。"""
        self.diagnostics: list[dict[str, Any]] = []

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的整份 OFD 流，并返回逐物理页 model-list。"""
        from .ofd.converter import OfdConverter

        self.diagnostics = []
        converter = OfdConverter()
        converter.convert(file_binary)
        self.diagnostics = converter.diagnostics
        return converter.pages


class RtfModel:
    """将 Rich Text Format 文档包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 RTF 二进制流，并返回单逻辑页 model_list。"""
        from .office.rtf.converter import RtfConverter

        converter = RtfConverter()
        converter.convert(file_binary)
        return converter.pages


class DocxModel:
    """将 DOCX Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 DOCX 二进制流，并返回分页 model_list。"""

        # 延迟加载 Converter，避免纯 PDF 路径提前加载 Office 依赖。
        from .office.docx.docx_converter import DocxConverter

        converter = DocxConverter()
        converter.convert(file_binary)
        return converter.pages


class DocModel:
    """将 Word 97–2003 Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 DOC 二进制流，并返回逐 section model-list。"""

        # 延迟加载旧版 DOC 解析器，避免其他格式提前加载 olefile。
        from .office.doc.doc_converter import DocConverter

        converter = DocConverter()
        converter.convert(file_binary)
        return converter.pages


class PptxModel:
    """将 PPTX Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 PPTX 二进制流，并返回分页 model_list。"""

        # 延迟加载 Converter，避免纯 PDF 路径提前加载 Office 依赖。
        from .office.pptx.pptx_converter import PptxConverter

        converter = PptxConverter()
        converter.convert(file_binary)
        return converter.pages


class PptModel:
    """将 PowerPoint 97–2003 Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 PPT 二进制流，并返回逐幻灯片 model-list。"""

        # 延迟加载旧版 PPT 解析器，避免其他格式提前加载 olefile。
        from .office.ppt.ppt_converter import PptConverter

        converter = PptConverter()
        converter.convert(file_binary)
        return converter.pages


class XlsModel:
    """将 Excel 97–2003 Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 XLS 二进制流，并返回逐工作表 model-list。"""

        # 延迟加载旧版 XLS 解析器，避免其他格式提前加载 olefile/openpyxl。
        from .office.xls.xls_converter import XlsConverter

        converter = XlsConverter()
        converter.convert(file_binary)
        return converter.pages


class XlsxModel:
    """将 XLSX Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 XLSX 二进制流，并返回分页 model_list。"""

        # 延迟加载 Converter，避免纯 PDF 路径提前加载 Office 依赖。
        from .office.xlsx.xlsx_converter import XlsxConverter

        converter = XlsxConverter()
        converter.convert(file_binary)
        return converter.pages


class OdtModel:
    """将 OpenDocument Text 包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 ODT 二进制流，并返回分页 model_list。"""
        from .office.odf.converters import OdtConverter

        converter = OdtConverter()
        converter.convert(file_binary)
        return converter.pages


class OdsModel:
    """将 OpenDocument Spreadsheet 包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 ODS 二进制流，并返回逐工作表 model_list。"""
        from .office.odf.converters import OdsConverter

        converter = OdsConverter()
        converter.convert(file_binary)
        return converter.pages


class OdpModel:
    """将 OpenDocument Presentation 包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 ODP 二进制流，并返回逐幻灯片 model_list。"""
        from .office.odf.converters import OdpConverter

        converter = OdpConverter()
        converter.convert(file_binary)
        return converter.pages
