"""Markdown 文本转义与 block 前缀保护。"""

import html
from html.entities import html5
import re

CONSERVATIVE_MARKDOWN_SPECIAL_CHARS = ("*", "_", "`", "~", "$")
TEXT_BLOCK_MARKDOWN_PREFIX_RE = re.compile(r"^(?P<indent>[ \t]{0,3})(?P<marker>#{1,6}|[+-])(?=[ \t])")
MARKDOWN_ENTITY_RE = re.compile(r"&([A-Za-z][A-Za-z0-9]*;|#[0-9]+;|#[xX][0-9A-Fa-f]+;)")


def escape_markdown_entity_match(match: re.Match[str]) -> str:
    """保护会被 CommonMark/GFM 或 HTML5 解析器解码的带分号字符引用。"""
    reference = match[1]
    if reference.startswith("#") or reference in html5 or html.unescape(match[0]) != match[0]:
        return f"&amp;{reference}"
    return match[0]


def escape_markdown_entities(content: str) -> str:
    """保留普通 &，仅转义会被下游 Markdown 或 HTML5 解析器改写的字面字符引用。"""
    if "&" not in content:
        return content
    return MARKDOWN_ENTITY_RE.sub(escape_markdown_entity_match, content)


# DONE in render
def escape_conservative_markdown_text(content: str) -> str:
    """Escape plain-text characters that carry inline Markdown semantics."""
    if not content:
        return content

    escaped_chars = []
    preceding_backslashes = 0

    for char in content:
        if char == "\\":
            escaped_chars.append(char)
            preceding_backslashes += 1
            continue

        if char in CONSERVATIVE_MARKDOWN_SPECIAL_CHARS and preceding_backslashes % 2 == 0:
            escaped_chars.append("\\")

        escaped_chars.append(char)
        preceding_backslashes = 0

    return "".join(escaped_chars)


# DONE in render
def escape_text_block_markdown_prefix(content: str) -> str:
    """Escape a leading Markdown block marker in an assembled text block."""
    if not content:
        return content

    match = TEXT_BLOCK_MARKDOWN_PREFIX_RE.match(content)
    if not match:
        return content

    marker_start = match.start("marker")
    return f"{content[:marker_start]}\\{content[marker_start:]}"


def escape_standalone_marker_rule(content: str) -> str:
    """转义独立的下划线或短横线序列，避免被 Markdown 识别为分割线。"""
    if content and (set(content) == {"_"} or set(content) == {"-"}):
        return f"\\{content}"
    return content
