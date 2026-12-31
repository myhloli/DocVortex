"""MHTML 部件对象和原生索引之间的映射。"""

from __future__ import annotations

import json
from dataclasses import asdict, dataclass, field
from email import policy
from email.message import Message
from email.parser import BytesHeaderParser, BytesParser

from .._bridge import invoke
from ..errors import DocumentError
from ..result import Diagnostic
from .contracts import HtmlSourceContext


class MhtmlParseError(DocumentError):
    """表示归档结构、根文档或 MIME 编码无效。"""

    def __init__(self, message: str) -> None:
        """提供可供 CLI 和上层调用方识别的稳定错误码。"""
        super().__init__("mhtml_invalid", message)


class MhtmlResourceLimitError(DocumentError):
    """表示 MIME 容器或累计解码内容超出预算。"""

    def __init__(self, message: str) -> None:
        """把归档预算错误映射为统一资源限制错误码。"""
        super().__init__("resource_limit", message)


@dataclass(eq=False)
class ResourceScope:
    """限制引用只查询当前 related 容器及其外层，避免串用 iframe 资源。"""

    parent: ResourceScope | None = None
    locations: dict[str, ArchivePart] = field(default_factory=dict)
    ids: dict[str, ArchivePart] = field(default_factory=dict)


@dataclass(eq=False)
class ArchivePart:
    """保存部件头信息和按需解码缓存。"""

    message: Message
    scope: ResourceScope
    location: str
    payload: bytes | None = None
    error: str | None = None

    @property
    def media_type(self) -> str:
        """返回资源的 MIME 类型，调用方无需访问邮件对象。"""
        return self.message.get_content_type()

    @property
    def charset(self) -> str | None:
        """返回资源声明的字符集，缺失时交由调用方按用途推断。"""
        return self.message.get_content_charset()

    @property
    def source_uri(self) -> str:
        """返回已按容器基址解析的资源地址。"""
        return self.location


class MhtmlArchive:
    """在归档内复用 Rust 的资源索引、解码缓存和预算。"""

    def __init__(self, data: bytes, source_context: HtmlSourceContext | None = None) -> None:
        """建立原生归档并恢复根文档的 Python 契约。"""
        context = asdict(source_context) if source_context is not None else None
        self._native = invoke("NativeArchive", data, json.dumps(context, default=str))
        self._data = data
        self._message = None
        self._parts = {}
        self._ids = {}
        self._scopes = {}
        origin, self.subject, notes = json.loads(self._native.metadata())
        self.source_context = HtmlSourceContext(**origin)
        self.diagnostics = [Diagnostic(**item) for item in notes]
        self.root = self._part(self._native.find(None, None))
        self.html = self.decode(self.root)

    @property
    def message(self):
        """仅显式读取兼容属性时构造标准库 Message，不参与资源选择或解码。"""
        if self._message is None:
            self._message = BytesParser(policy=policy.default).parsebytes(self._data)
        return self._message

    def _part(self, result):
        """不同地址命中同一个原生部件时复用 Python 对象。"""
        index, scope, location, headers = result
        if index not in self._parts:
            message = BytesHeaderParser(policy=policy.default).parsebytes(headers)
            item = ArchivePart(message, self._scopes.setdefault(scope, ResourceScope()), location)
            self._parts[index] = item
            self._ids[item] = index
        return self._parts[index]

    def find(self, reference: str, *, base_href: str | None = None) -> ArchivePart | None:
        """按根文档作用域解析相对路径和 CID。"""
        result = self._native.find(reference, base_href)
        return self._part(result) if result is not None else None

    def decode(self, part: ArchivePart) -> bytes:
        """仅向原生归档提交当前归档签发的部件。"""
        if part not in self._ids:
            raise MhtmlParseError("MHTML part belongs to another archive")
        if part.payload is None:
            try:
                part.payload = invoke(self._native.decode, self._ids[part])
            except MhtmlParseError as exc:
                part.error = str(exc)
                raise
        return part.payload

    def report(self, code: str, reference: str) -> None:
        """同步原生去重后的诊断，并保持调用者持有的列表有效。"""
        notes = json.loads(self._native.report(code, reference))
        self.diagnostics[:] = [Diagnostic(**item) for item in notes]


__all__ = ["ArchivePart", "MhtmlArchive", "MhtmlParseError", "MhtmlResourceLimitError"]
