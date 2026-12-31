"""固定运行库与 PDF 重写的 Python 类型边界。"""

import json
from collections.abc import Iterator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, field
from threading import RLock

from ..._bridge import invoke

_lock = RLock()


class PdfiumFontError(RuntimeError):
    """运行库或字体提供器安装失败。"""


@dataclass(frozen=True, slots=True)
class PdfiumRuntimeInfo:
    """记录当前加载的 PDFium 及固定字体的身份。"""

    pdfium_version: str
    font_policy: str
    font_name: str
    font_sha256: str


@dataclass(frozen=True, slots=True)
class PdfiumRewriteResult:
    """保存实际输出页对应的原页号。"""

    pdf_bytes: bytes
    retained_page_indices: list[int] | None = None
    broken_page_indices: list[int] = field(default_factory=list)
    used_original: bool = False


def initialize_pdfium_runtime() -> PdfiumRuntimeInfo:
    """初始化原生运行库和字体，无需导入 Python PDFium 包。"""
    try:
        info = json.loads(invoke("runtime_info"))
    except RuntimeError as exc:
        raise PdfiumFontError(str(exc)) from exc
    return PdfiumRuntimeInfo(**{key: info[key] for key in PdfiumRuntimeInfo.__annotations__})


@contextmanager
def pdfium_guard() -> Iterator[None]:
    """串行化宿主的复合操作，原生调用自身另受库级可重入锁保护。"""
    initialize_pdfium_runtime()
    with _lock:
        yield


def safe_rewrite_pdf_bytes_with_pdfium_result(
    src_pdf_bytes: bytes, start_page_id: int = 0, end_page_id: int | None = None, page_indices: Sequence[int] | None = None
) -> PdfiumRewriteResult:
    """使用原生重写和故障恢复逻辑，并返回原页号映射。"""
    return PdfiumRewriteResult(*invoke("rewrite_pdf", src_pdf_bytes, start_page_id, end_page_id, page_indices))
