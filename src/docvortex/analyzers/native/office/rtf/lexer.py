"""二进制安全、位置显式的 RTF lexer。"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Iterator, TypeAlias, Union

from ....._compute_backend import get_native
from ..errors import LegacyOfficeMalformedError, LegacyOfficeResourceLimitError
from ..limits import MAX_RECORDS

MAX_RTF_GROUP_DEPTH = 256


@dataclass(frozen=True, slots=True)
class RtfOpen:
    """表示一个左花括号。"""

    start: int
    end: int


@dataclass(frozen=True, slots=True)
class RtfClose:
    """表示一个右花括号。"""

    start: int
    end: int


@dataclass(frozen=True, slots=True)
class RtfControlWord:
    """表示一个可带有有符号整数参数的 control word。"""

    name: str
    param: int | None
    start: int
    end: int


@dataclass(frozen=True, slots=True)
class RtfControlSymbol:
    """表示反斜杠后的单字符 control symbol。"""

    symbol: str
    start: int
    end: int


@dataclass(frozen=True, slots=True)
class RtfHexByte:
    """表示一个 ``\'hh`` 十六进制字节。"""

    value: int
    start: int
    end: int


@dataclass(frozen=True, slots=True)
class RtfTextBytes:
    """表示不含 RTF 结构字符的连续原始文本字节。"""

    data: bytes
    start: int
    end: int


@dataclass(frozen=True, slots=True)
class RtfBinary:
    """表示由 ``\binN`` 声明长度的原始二进制载荷。"""

    data: bytes
    start: int
    end: int


RtfToken: TypeAlias = Union[
    RtfOpen,
    RtfClose,
    RtfControlWord,
    RtfControlSymbol,
    RtfHexByte,
    RtfTextBytes,
    RtfBinary,
]


def _raise_scan_error(error: tuple[bool, str] | None) -> None:
    """把 Rust 词法错误还原为既有的资源超限或文档损坏异常。"""
    if error is not None:
        resource_limit, message = error
        error_type = LegacyOfficeResourceLimitError if resource_limit else LegacyOfficeMalformedError
        raise error_type(message)


class RtfLexer:
    """按字节位置迭代 RTF token，并对二进制长度和资源上限负责。"""

    def __init__(self, data: bytes) -> None:
        """保存不可变输入，真正的扫描在迭代时执行。"""
        self._data = data

    def __iter__(self) -> Iterator[RtfToken]:
        """按原顺序物化有限批次，保留出错位置之前已经生成的 token。"""
        data = self._data
        cursor = depth = count = 0
        native = get_native()
        while cursor < len(data):
            tokens, depth, error = native.rtf_token_batch(data, cursor, depth, count, MAX_RECORDS, MAX_RTF_GROUP_DEPTH)
            for kind, start, cursor, offset, number in tokens:
                if kind == "word":
                    yield RtfControlWord(data[start + 1 : offset].decode("ascii").lower(), number, start, cursor)
                elif kind == "text":
                    yield RtfTextBytes(data[start:cursor], start, cursor)
                elif kind == "open":
                    yield RtfOpen(start, cursor)
                elif kind == "close":
                    yield RtfClose(start, cursor)
                elif kind == "binary":
                    yield RtfBinary(data[offset:cursor], start, cursor)
                elif kind == "hex":
                    yield RtfHexByte(number, start, cursor)
                else:
                    yield RtfControlSymbol(chr(number), start, cursor)
            count += len(tokens)
            _raise_scan_error(error)


def _native_group_spans(data: bytes, direct_only: bool) -> list[tuple[int, int]]:
    """子组索引和正文共用原生词法扫描器，每次扫描独立计费。"""
    spans, error = get_native().rtf_group_spans(data, direct_only, MAX_RECORDS, MAX_RTF_GROUP_DEPTH)
    _raise_scan_error(error)
    return spans


__all__ = [
    "MAX_RTF_GROUP_DEPTH",
    "RtfBinary",
    "RtfClose",
    "RtfControlSymbol",
    "RtfControlWord",
    "RtfHexByte",
    "RtfLexer",
    "RtfOpen",
    "RtfTextBytes",
    "RtfToken",
]
