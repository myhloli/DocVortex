"""自然语言物化时修复可靠词界及中文生成空格，不改写源字符。"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from ...._compute_backend import get_native
from ....schema import BBox
from ._contracts import Char


def is_ligature_expansion_space(
    chars: Sequence[Char],
    index: int,
    *,
    tight_bboxes: Mapping[int, BBox] | None = None,
    origins: Mapping[int, tuple[float, float]] | None = None,
) -> bool:
    """仅忽略连字展开字形内部的空格，保留真实词界和原始字符记录。"""
    if not 0 < index < len(chars) - 1 or chars[index].get("char") != " ":
        return False
    # 最长连字包含三个原字符，只传递当前字形及其右邻。
    start = max(0, index - 3)
    return index - start in get_native().text_spacing(chars[start : index + 2], tight_bboxes, origins)[2]


def is_generated_cjk_space(
    left: Char,
    space: Char,
    right: Char,
    *,
    origins: dict[int, tuple[float, float]] | None = None,
) -> bool:
    """仅忽略同向同基线中文边界上 PDFium 确认生成的空格，源字符记录保持不变。"""
    if space.get("char") != " ":
        return False
    return bool(get_native().text_spacing((left, space, right), None, origins)[1])


def needs_tight_space(left, right, *, tight_bboxes=None, origins=None) -> bool:
    """用与原生页面快照相同的词界规则判定相邻字形。"""
    return bool(get_native().text_spacing((left, right), tight_bboxes, origins)[0])


def join_tight_text(chars, *, tight_bboxes=None, origins=None) -> str:
    """一次取得所有词界和可省略的空格，按源顺序物化文本，不修改传入字符。"""
    chars = tuple(chars)
    inserted, generated, ligatures = get_native().text_spacing(chars, tight_bboxes, origins)
    before = set(inserted)
    suppressed = set(generated).union(ligatures)
    return "".join(
        (" " if index in before else "") + str(char.get("char", ""))
        for index, char in enumerate(chars)
        if index not in suppressed
    )
