"""快速多格式文档解析与转换引擎。"""

from .api import analyze, convert, extract_metadata, parse
from .api import postprocess as postprocess_document
from .api import render as render_artifact
from .export.bundle import load_bundle
from .result import AnalysisResult, DocumentResult, ExportResult, MetadataResult, RenderArtifact
from .version import __version__

__all__ = [
    "__version__",
    "analyze",
    "extract_metadata",
    "MetadataResult",
    "postprocess_document",
    "parse",
    "render_artifact",
    "convert",
    "load_bundle",
    "AnalysisResult",
    "DocumentResult",
    "RenderArtifact",
    "ExportResult",
]
