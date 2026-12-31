"""将原生字符、行和矩形转换为稳定的 Python 类型。"""

import json

from ...._bridge import invoke
from ._contracts import Bbox, Char, Line, Span


def _character(value):
    """恢复字符框和不可变坐标，保留可选的字形来源。"""
    value["bbox"] = Bbox(value["bbox"])
    for key in ("origin", "source_indices", "loose_bbox", "tight_bbox"):
        if value.get(key) is not None:
            value[key] = tuple(value[key])
    return value


def _lines(raw):
    """将 SDK 的行、文本段及字符恢复成可修改的文本结构。"""
    for line in raw:
        line["bbox"] = Bbox(line["bbox"])
        for span in line["spans"]:
            span["bbox"] = Bbox(span["bbox"])
            for char in span["chars"]:
                _character(char)
    return raw


def _serialize(value):
    """仅将行内特殊坐标对象转换成四元组。"""
    if isinstance(value, Bbox):
        return value.bbox
    raise TypeError(f"Cannot serialize {type(value).__name__}")


def get_lines_from_chars(
    chars: list[Char], superscript_height_threshold: float = 0.7, line_distance_threshold: float = 0.1
) -> list[Line]:
    """调用原生字符聚行并还原公开文本类型。"""
    raw = invoke("group_lines", json.dumps(chars, default=_serialize), superscript_height_threshold, line_distance_threshold)
    return _lines(json.loads(raw))


__all__ = ["Bbox", "Char", "Line", "Span", "get_lines_from_chars"]
