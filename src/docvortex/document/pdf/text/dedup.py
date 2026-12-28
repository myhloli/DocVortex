"""按字形来源清理原生 PDF 重复文字，优先保护无法证明重复的内容。"""

from __future__ import annotations

import unicodedata
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from ._contracts import Char
from ...._compute_backend import get_native

Box = tuple[float, float, float, float]


@dataclass
class _Glyph:
    """保留一组可能来自同一字形的字符，组内绝不按相同字母去重。"""

    chars: list[Char]
    box: Box | None
    text: str
    angle: float


@lru_cache(maxsize=1)
def _radical_equivalents() -> dict[str, str]:
    """惰性读取固定 Unicode 数据，仅使用部首区间，不扩展为全局文字替换。"""
    path = Path(__file__).resolve().parents[3] / "resources/unicode/EquivalentUnifiedIdeograph-17.0.0.txt"
    mapping: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        entry = line.split("#", 1)[0].strip()
        if not entry:
            continue
        source, target = (value.strip() for value in entry.split(";"))
        bounds = source.split("..")
        for code in range(int(bounds[0], 16), int(bounds[-1], 16) + 1):
            if 0x2E80 <= code <= 0x2FDF:
                mapping[chr(code)] = chr(int(target, 16))
    return mapping


def _canonical_han(text: str) -> str:
    """对局部映射组中的单字符查询部首或兼容汉字等价关系。"""
    if len(text) != 1:
        return text
    if 0x2E80 <= ord(text) <= 0x2FDF:
        return _radical_equivalents().get(text, text)
    return unicodedata.normalize("NFKC", text)


def _comparison_text(text: str) -> str:
    """仅在副本比较中统一空格和宽度形式，输出仍使用可见原文。"""
    return "".join(unicodedata.normalize("NFKC", text).split())


def _deduplicated_glyphs(chars: list[Char]) -> list[_Glyph]:
    """将共享 Rust 去重内核的结果物化为仍保留来源的字形组。"""
    return [_Glyph(*row) for row in get_native().deduplicated_glyphs(chars)]


def deduplicate_chars(chars: list[Char]) -> list[Char]:
    """只在输出边界展开字形组，不改写传入的字符字典。"""
    return [char for glyph in _deduplicated_glyphs(chars) for char in glyph.chars]


__all__ = ["deduplicate_chars"]
