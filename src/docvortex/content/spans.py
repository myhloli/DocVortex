"""原始 Span 字典到 Rust 的适配。"""

from __future__ import annotations

import json
from collections.abc import Iterable
from typing import Any

from .._bridge import invoke
from ..schema import INLINE_STYLE_ORDER, InlineSpan


def _call(op, spans, text="", extra=(), start=0, end=None):
    """保留字典载荷，Pydantic 对象按其协议字段展开。"""
    values = [s if isinstance(s, dict) else s.to_dict() for s in spans]
    raw = invoke("raw_spans", op, json.dumps(values), text, json.dumps(extra), start, end)
    return raw if op == "inline_span_plain_text" else json.loads(raw)


def append_text_span(output: list[dict[str, Any]], content: str, styles: Iterable[str] = ()) -> None:
    """追加非空 TextSpan，并合并相邻同样式文字。"""
    output[:] = _call("append_text_span", output, content, [v for v in styles if v in INLINE_STYLE_ORDER])


def text_spans(content: str, styles: Iterable[str] = ()) -> list[dict[str, Any]]:
    """把一段文字构造成零个或一个规范 TextSpan。"""
    output = []
    append_text_span(output, content, styles)
    return output


def append_equation_span(output: list[dict[str, Any]], latex: str) -> None:
    """追加非空行内公式 Span。"""
    output[:] = _call("append_equation_span", output, latex)


def append_code_span(output: list[dict[str, Any]], content: str) -> None:
    """追加非空行内代码 Span。"""
    output[:] = _call("append_code_span", output, content)


def append_hyperlink_span(output: list[dict[str, Any]], children: list[dict[str, Any]], url: str | None) -> None:
    """追加安全超链接；目标缺失时把标签子 Span 直接降级为普通内容。"""
    output[:] = _call("append_hyperlink_span", output, json.dumps(url), children)


def extend_inline_spans(output: list[dict[str, Any]], spans: Iterable[dict[str, Any]]) -> None:
    """追加 Span 序列，并在边界合并同样式文字。"""
    output[:] = _call("extend_inline_spans", output, extra=list(spans))


def normalize_span_dicts(spans: Iterable[dict[str, Any] | InlineSpan]) -> list[dict[str, Any]]:
    """严格校验 Span 并返回确定性的 JSON 字典列表。"""
    return _call("normalize_span_dicts", spans)


def inline_span_plain_text(spans: Iterable[dict[str, Any]]) -> str:
    """从 raw Span 字典中提取可见文本。"""
    return _call("inline_span_plain_text", spans)


def slice_span_dicts(
    spans: Iterable[dict[str, Any] | InlineSpan], start: int = 0, end: int | None = None
) -> list[dict[str, Any]]:
    """按可见字符偏移裁剪 raw Span，并保留样式和链接。"""
    return _call("slice_span_dicts", spans, start=start, end=end)


def strip_span_dicts(spans: Iterable[dict[str, Any] | InlineSpan]) -> list[dict[str, Any]]:
    """裁剪 Span 首尾空白，并保持内部样式与链接结构。"""
    return _call("strip_span_dicts", spans)
