"""核验标准 ABI 后直接创建 Rust 自有文本快照，不先提取 Python 字符字典。"""

from __future__ import annotations

import ctypes as ct
import math
from _ctypes import CFuncPtr

import pypdfium2 as pdfium
import pypdfium2.raw as raw

from ..._compute_backend import get_native
from .pdfium import pdfium_guard
from .text._pdfium_bridge import _standard_character_symbols
from .text.extract import _native_visibility_supported

_CALLS = 0
_EMPTY = 0
_REASON = "not probed"


def snapshot_bridge_info():
    """报告真实原生快照创建和明确参考选择，空页不伪报字符 FFI 已执行。"""
    return {
        "native_text_snapshot_calls": _CALLS,
        "native_text_snapshot_empty_pages": _EMPTY,
        "native_text_snapshot_unavailable_reason": _REASON,
    }


def _color_symbols():
    """核验隐藏文字判定所需的填充和描边颜色函数。"""
    uint_pointer = ct.POINTER(ct.c_uint)
    specs = (
        (
            "FPDFText_GetFillColor",
            ct.c_int,
            (raw.FPDF_TEXTPAGE, ct.c_int, uint_pointer, uint_pointer, uint_pointer, uint_pointer),
        ),
        (
            "FPDFText_GetStrokeColor",
            ct.c_int,
            (raw.FPDF_TEXTPAGE, ct.c_int, uint_pointer, uint_pointer, uint_pointer, uint_pointer),
        ),
    )
    functions, addresses = [], []
    for name, result, arguments in specs:
        function = getattr(raw, name, None)
        if (
            not isinstance(function, CFuncPtr)
            or function.restype is not result
            or tuple(function.argtypes or ()) != arguments
            or getattr(function, "errcheck", None) is not None
        ):
            return None, f"unsupported color symbol or ABI: {name}"
        functions.append(function)
        addresses.append(ct.cast(function, ct.c_void_p).value)
    return (functions, addresses), None


def _ordinary_snapshot_arguments(raw_handle, frame, rotation, extended, visibility):
    """校验 textpage 快照的类型、数值和可见性输入。"""
    if (
        not raw_handle
        or type(extended) is not bool
        or type(rotation) is not int
        or rotation not in (0, 90, 180, 270)
        or type(frame) is not list
        or len(frame) != 4
        or any(type(value) is not float or not math.isfinite(value) for value in frame)
        or not _native_visibility_supported(visibility)
        or visibility is not None
        and 0 in visibility
    ):
        return False
    return True


def _record_snapshot_result(snapshot, count):
    """按原始字符数更新命中诊断；标准算法失败仍由异常直接传播。"""
    global _CALLS, _EMPTY
    if count:
        _CALLS += 1
    else:
        _EMPTY += 1
    return snapshot


def read_text_snapshot(textpage, frame, rotation, extended, visibility=None, unicode_fallback=None):
    """在原锁和 Python textpage 生命周期内读取、规范化与去重。"""
    global _REASON
    native = get_native()
    if type(textpage) is not pdfium.PdfTextPage or not _ordinary_snapshot_arguments(
        textpage.raw, frame, rotation, extended, visibility
    ):
        _REASON = "nonstandard text page, numerical metadata, or visibility"
        return None
    characters, character_reason = _standard_character_symbols(map_errors=True)
    colors, color_reason = _color_symbols()
    if characters is None or colors is None:
        _REASON = character_reason or color_reason
        return None
    character_functions, character_addresses = characters
    color_functions, color_addresses = colors
    packed_visibility = (
        {0 if key is None else key: value for key, value in visibility.items()} if visibility is not None else None
    )
    # 函数强引用和 textpage 在整个读取阶段存活，产物不保存任何 PDFium 地址。
    with pdfium_guard():
        count = textpage.count_chars()
        if count < 0:
            _REASON = "negative character count"
            return None
        try:
            options = {"unicode_fallback": unicode_fallback} if unicode_fallback is not None else {}
            snapshot = native.read_pdfium_text_snapshot(
                character_addresses,
                color_addresses,
                ct.cast(textpage.raw, ct.c_void_p).value,
                count,
                extended,
                frame,
                rotation,
                packed_visibility,
                **options,
            )
        except native.PdfiumReadError as exc:
            raise pdfium.PdfiumError(str(exc)) from exc
    if snapshot is None:
        _REASON = "raw PDF numerical metadata outside native canonical admission"
        return None
    _REASON = None
    return _record_snapshot_result(snapshot, count)
