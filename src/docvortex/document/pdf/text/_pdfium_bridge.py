"""核验当前 ctypes ABI 后借用函数地址；不重载运行库，不缓存文档或原生地址。"""

import ctypes as ct
from _ctypes import CFuncPtr
from itertools import chain

import pypdfium2 as pdfium
import pypdfium2.raw as raw

from ...._compute_backend import get_native
from ..pdfium import pdfium_guard

_CALLS = 0
_EMPTY_PAGES = 0
_UNAVAILABLE_REASON = "not probed"
_RECORD_BATCH_SIZE = None


def bridge_info():
    """报告真实完成的桥接次数和最近的能力探测结果。"""
    return {
        "pdfium_bridge_calls": _CALLS,
        "pdfium_empty_pages": _EMPTY_PAGES,
        "pdfium_bridge_unavailable_reason": _UNAVAILABLE_REASON,
        "pdfium_record_batch_size": _RECORD_BATCH_SIZE,
    }


def _standard_character_symbols(*, map_errors=False):
    """核验字符读取所需 ABI，并返回函数强引用和 Rust 可调用的地址。"""
    if ct.sizeof(raw.FS_RECTF) != 16 or any(
        getattr(raw.FS_RECTF, name).offset != offset for name, offset in (("left", 0), ("top", 4), ("right", 8), ("bottom", 12))
    ):
        return None, "FS_RECTF ABI mismatch"
    args = (raw.FPDF_TEXTPAGE, ct.c_int)
    double_pointer = ct.POINTER(ct.c_double)
    specs = (
        ("FPDFText_GetUnicode", ct.c_uint, args),
        ("FPDFText_GetCharAngle", ct.c_float, args),
        ("FPDFText_GetLooseCharBox", ct.c_int, (*args, ct.POINTER(raw.FS_RECTF))),
        ("FPDFText_GetCharBox", ct.c_int, (*args, double_pointer, double_pointer, double_pointer, double_pointer)),
        ("FPDFText_GetFontInfo", ct.c_ulong, (*args, ct.c_void_p, ct.c_ulong, ct.POINTER(ct.c_int))),
        ("FPDFText_GetFontSize", ct.c_double, args),
        ("FPDFText_GetFontWeight", ct.c_int, args),
        ("FPDFText_GetTextObject", raw.FPDF_PAGEOBJECT, args),
        ("FPDFTextObj_GetTextRenderMode", ct.c_int, (raw.FPDF_PAGEOBJECT,)),
        ("FPDFText_GetCharOrigin", ct.c_int, (*args, double_pointer, double_pointer)),
        ("FPDFText_IsGenerated", ct.c_int, args),
        ("FPDFTextObj_GetFont", raw.FPDF_FONT, (raw.FPDF_PAGEOBJECT,)),
        ("FPDFFont_GetIsEmbedded", ct.c_int, (raw.FPDF_FONT,)),
        ("FPDFFont_GetFontData", ct.c_int, (raw.FPDF_FONT, ct.POINTER(ct.c_ubyte), ct.c_size_t, ct.POINTER(ct.c_size_t))),
    )
    if map_errors:
        specs += (("FPDFText_HasUnicodeMapError", ct.c_int, args),)
    functions, addresses = [], []
    for name, result, arguments in specs:
        function = getattr(raw, name, None)
        if (
            not isinstance(function, CFuncPtr)
            or function.restype is not result
            or tuple(function.argtypes or ()) != arguments
            or getattr(function, "errcheck", None) is not None
        ):
            return None, f"unsupported symbol or ABI: {name}"
        functions.append(function)
        addresses.append(ct.cast(function, ct.c_void_p).value)
    return (functions, addresses), None


def read_native_chars(textpage, extended, *, frame=None, rotation=0, unicode_fallback=None):
    """在同一 textpage 和锁内完成原始读取，特殊输入及非标准函数留给参考实现。"""
    global _CALLS, _EMPTY_PAGES, _UNAVAILABLE_REASON, _RECORD_BATCH_SIZE
    native = get_native()
    if type(textpage) is not pdfium.PdfTextPage or not textpage.raw or type(extended) is not bool:
        _UNAVAILABLE_REASON = "nonstandard or closed text page"
        raise RuntimeError(_UNAVAILABLE_REASON)
    # 零字符页没有需要借用的字符函数地址；在原锁内确认后直接返回空快照，
    # 单独计数，不能把未执行的 Rust FFI 调用记为桥接成功。
    with pdfium_guard():
        if textpage.count_chars() == 0:
            _EMPTY_PAGES += 1
            _UNAVAILABLE_REASON = None
            return (), ()
    symbols, reason = _standard_character_symbols()
    if symbols is None:
        _UNAVAILABLE_REASON = reason
        raise RuntimeError(reason)
    functions, addresses = symbols
    # 本地列表在原生调用结束前保留函数强引用；textpage 参数保留页面及运行库的生命周期。
    with pdfium_guard():
        count = textpage.count_chars()
        if count < 0:
            _UNAVAILABLE_REASON = "negative character count"
            raise RuntimeError(_UNAVAILABLE_REASON)
        try:
            options = {"unicode_fallback": unicode_fallback} if unicode_fallback is not None else {}
            if frame is not None:
                result = native.read_pdfium_visual_batches(
                    addresses, ct.cast(textpage.raw, ct.c_void_p).value, count, extended, frame, rotation, **options
                )
            else:
                reader = native.read_pdfium_char_batches
                result = reader(addresses, ct.cast(textpage.raw, ct.c_void_p).value, count, extended, **options)
        except native.PdfiumReadError as exc:
            raise pdfium.PdfiumError(str(exc)) from exc
    _CALLS += 1
    _UNAVAILABLE_REASON = None
    records, fonts = result
    batches_types = tuple(
        kind
        for name in ("PdfiumCharacterBatches", "PdfiumVisualCharacterBatches")
        if (kind := getattr(native, name, None)) is not None
    )
    if isinstance(records, batches_types):
        _RECORD_BATCH_SIZE = native.PDFIUM_RECORD_BATCH_SIZE
        return chain.from_iterable(records), fonts
    _RECORD_BATCH_SIZE = None
    return result
