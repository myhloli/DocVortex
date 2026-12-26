"""限制 iWork 单文件包的读取，按主对象识别格式，不解压到文件系统。"""

from __future__ import annotations

import json
import zlib
from contextlib import contextmanager
from copy import copy
from io import BytesIO
from typing import Iterator
from zipfile import BadZipFile, ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

from ..errors import DocumentError, ResourceLimitError
from ..foundation.ooxml_zip import OoxmlZipFile
from ..schema import DocumentProperties

ROOT = "Index/Document.iwa"
_MAX_ENTRIES = 20_000
_MAX_INDEX_BYTES = 64 * 1024 * 1024
_MAX_TOTAL_BYTES = 512 * 1024 * 1024


def read_member(package: ZipFile, part: ZipInfo) -> bytes:
    """按已计入预算的长度有界解压，多探测一字节以识别虚报长度的成员。"""
    # ZipExtFile 会按 file_size 截断返回值，探测时只调整副本，保留原目录和 CRC 校验。
    probe = copy(part)
    probe.file_size += 1
    with package.open(probe) as stream:
        data = stream.read(probe.file_size)
    if len(data) > part.file_size:
        raise ResourceLimitError("iWork member exceeds the declared size")
    if len(data) != part.file_size:
        raise BadZipFile("Truncated iWork member")
    return data


def read_index(package: ZipFile, *, metadata_only: bool) -> dict:
    """只读目录时传入根流，分析正文时传入全部索引，绝不把媒体或预览混入对象图。"""
    from .._compute_backend import get_native

    if ROOT not in package.NameToInfo:
        raise DocumentError("file_type_unsupported", "Expected a single-file iWork archive with Index/Document.iwa")
    if ".iwpv2" in package.NameToInfo or package.getinfo(ROOT).flag_bits & 1:
        raise DocumentError("file_encrypted", "Password-protected iWork documents are not supported")
    infos = package.infolist()
    if len(infos) > _MAX_ENTRIES or sum(part.file_size for part in infos) > _MAX_TOTAL_BYTES:
        raise ResourceLimitError("iWork package exceeds the entry count or expanded size limit")
    if len(infos) != len(package.NameToInfo):
        raise DocumentError("open_failed", "Duplicate iWork archive entries")
    parts = (
        [package.getinfo(ROOT)]
        if metadata_only
        else [part for part in infos if part.filename.startswith("Index/") and part.filename.endswith(".iwa")]
    )
    if sum(part.file_size for part in parts) > _MAX_INDEX_BYTES:
        raise ResourceLimitError("iWork index exceeds the size limit")
    if any(part.compress_type not in (ZIP_STORED, ZIP_DEFLATED) for part in parts):
        raise DocumentError("open_failed", "Unsupported iWork index compression")
    native = get_native()
    try:
        entries = [(part.filename, read_member(package, part)) for part in parts]
        return json.loads(native.iwork_read(entries, metadata_only))
    except DocumentError:
        raise
    except ValueError as exc:
        reason, _, detail = str(exc).partition(": ")
        if reason == "resource_limit":
            raise ResourceLimitError(detail) from exc
        if reason == "file_type_unsupported":
            raise DocumentError(reason, detail) from exc
        raise DocumentError("open_failed", f"Invalid iWork index: {exc}") from exc
    except (BadZipFile, OSError, EOFError, zlib.error, RuntimeError) as exc:
        raise DocumentError("open_failed", f"Cannot read iWork index: {exc}") from exc


@contextmanager
def open_iwork(data: bytes, suffix: str, *, metadata_only: bool) -> Iterator[tuple[ZipFile, dict]]:
    """显式指定后缀也要检查容器身份，并在转换结束时释放索引与媒体流。"""
    try:
        package = OoxmlZipFile(BytesIO(data), ooxml_only=True)
    except DocumentError:
        raise
    except (BadZipFile, ValueError, OSError) as exc:
        raise DocumentError("open_failed", "Invalid iWork ZIP archive") from exc
    with package:
        index = read_index(package, metadata_only=metadata_only)
        if index["suffix"] != suffix:
            raise DocumentError("file_type_unsupported", "iWork document type does not match file_suffix", "file_suffix")
        yield package, index


def properties(index: dict) -> DocumentProperties:
    """沿用可见工作表和幻灯片计数，Pages 的节数不代表排版后的页数。"""
    language = index["language"]
    return DocumentProperties(
        languages=[language] if language else [],
        page_count=index["count"],
        page_count_kind={"numbers": "sheet", "key": "slide"}.get(index["suffix"]),
    )
