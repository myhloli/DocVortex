"""可编辑行内语义对象与 Rust 类型的边界。"""

from __future__ import annotations

import json
from typing import Callable, Iterable

from .._bridge import invoke
from ..schema import InlineSpan, parse_inline_spans


def _encoded(spans):
    """使用公开协议序列化调用者的行内对象。"""
    return [s.to_dict() for s in parse_inline_spans(list(spans))]


def _call(op, spans, argument="", start=0, end=None, callback=None):
    """按返回类型恢复行内对象、文本或列表项。"""
    value = [_encoded(group) for group in spans] if op == "join" else _encoded(spans)
    raw = invoke("inline_content", op, json.dumps(value), argument, start, end, callback)
    if op in ("plain", "render"):
        return raw
    if op == "list":
        item = json.loads(raw)
        item["body"] = parse_inline_spans(item["body"])
        return item
    return parse_inline_spans(json.loads(raw))


def normalize_inline_spans(spans: Iterable[InlineSpan | dict[str, object]]) -> list[InlineSpan]:
    """严格解析、递归规范化并合并相邻等样式文字 Span。"""
    return _call("normalize", spans)


def inline_plain_text(spans: Iterable[InlineSpan]) -> str:
    """提取 Span 列表的完整可见文字，供排序、合并和标题判断使用。"""
    return _call("plain", spans)


def join_inline_spans(contents: Iterable[Iterable[InlineSpan]]) -> list[InlineSpan]:
    """按物理段落边界规则合并多组 Span，并保持结构化语义。"""
    return _call("join", contents)


def strip_inline_spans(spans: Iterable[InlineSpan]) -> list[InlineSpan]:
    """删除行内内容首尾空白，同时保留内部 Span 边界和样式。"""
    return _call("strip", spans)


def replace_inline_text(spans: Iterable[InlineSpan], content: str) -> list[InlineSpan]:
    """把纯文本回填为单一 TextSpan，供确实丢弃原样式的规则使用。"""
    return _call("replace", spans, content)


def slice_inline_spans(spans: Iterable[InlineSpan], start: int = 0, end: int | None = None) -> list[InlineSpan]:
    """按可见字符偏移裁剪 Span，并保留覆盖范围内的样式和链接。"""
    return _call("slice", spans, start=start, end=end)


def map_text_span_content(spans: Iterable[InlineSpan], transform: Callable[[str], str]) -> list[InlineSpan]:
    """递归转换 TextSpan 正文，同时保留其它 Span 语义。"""
    return _call("map", spans, callback=transform)
