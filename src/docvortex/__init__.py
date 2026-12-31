"""快速多格式文档解析与转换引擎。"""

from importlib import import_module
from typing import TYPE_CHECKING

from .version import __version__

if TYPE_CHECKING:
    from .api import analyze, convert, extract_metadata, parse
    from .api import postprocess as postprocess_document
    from .api import render as render_artifact
    from .export.bundle import load_bundle
    from .result import AnalysisResult, DocumentResult, ExportResult, MetadataResult, RenderArtifact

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

# 0.12.0 在导入包时已经暴露这些子模块，延迟加载后仍允许直接访问。
_SUBMODULES = ("api", "assets", "document", "errors", "export", "foundation", "options", "render", "result", "schema")


def __getattr__(name: str):
    """在首次访问时解析公开名称，命令行启动不预加载 Python 文档模型。"""
    if name in _SUBMODULES:
        return import_module(f".{name}", __name__)
    if name not in __all__:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    if name == "load_bundle":
        from .export.bundle import load_bundle as value
    elif name[0].isupper():
        value = getattr(import_module(".result", __name__), name)
    else:
        target = {"postprocess_document": "postprocess", "render_artifact": "render"}.get(name, name)
        value = getattr(import_module(".api", __name__), target)
    globals()[name] = value
    return value


def __dir__():
    """在尚未导入实现时也向交互式工具报告可用名称。"""
    return sorted(set(globals()).union(__all__, _SUBMODULES))
