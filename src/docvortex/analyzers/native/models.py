"""Flash PDF、EPUB、HTML、OFD、CSV 与 Office/RTF 文档模型。"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, BinaryIO, Literal

from docvortex.document.contracts import HtmlSourceContext

if TYPE_CHECKING:
    from ...document.pdf._document import PDFDocument
    from .contracts import PageLayoutAssessment, UnicodeErrorLineRepairer


import json
from dataclasses import asdict

from ..._bridge import invoke
from ...result import Diagnostic
from .contracts import PageLayoutAssessment, UnicodeErrorLineCandidate


class PdfModel:
    """编排结构优先 PDF 解析并保存最近一次结果的来源和诊断。"""

    def __init__(self) -> None:
        """保存本次结构分析结果与诊断，各文档间使用独立实例状态。"""
        self.diagnostics = ()
        self.layout_page_confidences: tuple[float, ...] = ()
        self.layout_page_assessments: tuple[PageLayoutAssessment, ...] = ()
        self.extensions = {}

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

        def repair(payload):
            """将待修复的原生行转成公开的不可变候选对象。"""
            candidates = tuple(
                UnicodeErrorLineCandidate(**{**item, "bbox": tuple(item["bbox"])}) for item in json.loads(payload)
            )
            return dict(unicode_error_line_repairer(candidates))

        self.diagnostics, self.extensions, self.layout_page_confidences, self.layout_page_assessments = (), {}, (), ()
        result = json.loads(
            invoke(
                "pdf_model",
                pdf_doc.bytes,
                pdf_structure,
                collect_layout_diagnostics,
                repair if unicode_error_line_repairer is not None else None,
            )
        )
        self.diagnostics = tuple(Diagnostic(**item) for item in result["diagnostics"])
        self.extensions = result["extensions"]
        self.layout_page_confidences = tuple(result["confidences"])
        self.layout_page_assessments = tuple(
            PageLayoutAssessment(**{**item, "reasons": tuple(item["reasons"])}) for item in result["assessments"]
        )
        return result["pages"]


class CsvModel:
    """将 CSV 分隔符文本包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO, *, prefer_tab: bool = False) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 CSV 二进制流，并返回单逻辑页 model_list。"""
        return json.loads(invoke("predict", "tsv" if prefer_tab else "csv", file_binary.read(), "null"))[0]


class EpubModel:
    """将 EPUB OCF/OPF 文档包装为无状态 Flash 模型。"""

    def predict(
        self,
        file_binary: BinaryIO,
    ) -> list[list[dict[str, Any]]]:
        """转换调用方持有的整本 EPUB 流，并返回目录页和全部正文逻辑页。"""
        return json.loads(invoke("predict", "epub", file_binary.read(), "null"))[0]


class HtmlModel:
    """将 standalone HTML 文档包装为无状态 Flash 模型。"""

    def predict(
        self,
        file_binary: BinaryIO,
        *,
        source_context: HtmlSourceContext | None = None,
    ) -> list[list[dict[str, Any]]]:
        """转换静态 HTML 流，并返回单逻辑页 model_list。"""
        return json.loads(
            invoke(
                "predict",
                "html",
                file_binary.read(),
                json.dumps(asdict(source_context), default=str) if source_context is not None else "null",
            )
        )[0]


class OfdModel:
    """包装 OFD 固定版式解析，保留最近一次调用的非致命诊断。"""

    def __init__(self) -> None:
        """初始化实例级诊断，避免不同文档间串用结果。"""
        self.diagnostics: list[dict[str, Any]] = []

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的整份 OFD 流，并返回逐物理页 model-list。"""
        self.diagnostics = []
        pages, self.diagnostics = json.loads(invoke("predict", "ofd", file_binary.read(), "null"))
        return pages


class RtfModel:
    """将 Rich Text Format 文档包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 RTF 二进制流，并返回单逻辑页 model_list。"""
        return json.loads(invoke("predict", "rtf", file_binary.read(), "null"))[0]


class DocxModel:
    """将 DOCX Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 DOCX 二进制流，并返回分页 model_list。"""
        return json.loads(invoke("predict", "docx", file_binary.read(), "null"))[0]


class DocModel:
    """将 Word 97–2003 Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 DOC 二进制流，并返回逐 section model-list。"""
        return json.loads(invoke("predict", "doc", file_binary.read(), "null"))[0]


class PptxModel:
    """将 PPTX Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 PPTX 二进制流，并返回分页 model_list。"""
        return json.loads(invoke("predict", "pptx", file_binary.read(), "null"))[0]


class PptModel:
    """将 PowerPoint 97–2003 Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 PPT 二进制流，并返回逐幻灯片 model-list。"""
        return json.loads(invoke("predict", "ppt", file_binary.read(), "null"))[0]


class XlsModel:
    """将 Excel 97–2003 Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 XLS 二进制流，并返回逐工作表 model-list。"""
        return json.loads(invoke("predict", "xls", file_binary.read(), "null"))[0]


class XlsxModel:
    """将 XLSX Converter 包装为无状态模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 XLSX 二进制流，并返回分页 model_list。"""
        return json.loads(invoke("predict", "xlsx", file_binary.read(), "null"))[0]


class OdtModel:
    """将 OpenDocument Text 包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 ODT 二进制流，并返回分页 model_list。"""
        return json.loads(invoke("predict", "odt", file_binary.read(), "null"))[0]


class OdsModel:
    """将 OpenDocument Spreadsheet 包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 ODS 二进制流，并返回逐工作表 model_list。"""
        return json.loads(invoke("predict", "ods", file_binary.read(), "null"))[0]


class OdpModel:
    """将 OpenDocument Presentation 包装为无状态 Flash 模型。"""

    def predict(self, file_binary: BinaryIO) -> list[list[dict[str, Any]]]:
        """转换调用方持有的 ODP 二进制流，并返回逐幻灯片 model_list。"""
        return json.loads(invoke("predict", "odp", file_binary.read(), "null"))[0]
