"""Markdown renderer 的 HTML 表格判型与无损 GFM 转换。"""

from __future__ import annotations

import html
import re
from bisect import bisect_right
from html.parser import HTMLParser
from itertools import accumulate
from typing import Literal

from bs4 import BeautifulSoup
from bs4.builder import HTMLTreeBuilder
from bs4.element import NavigableString, Tag

from ....options import LatexDelimitersConfig
from .assets import prefix_html_image_sources
from .escaping import (
    MARKDOWN_ENTITY_RE,
    escape_conservative_markdown_text,
    escape_markdown_entities,
    escape_markdown_entity_match,
)
from .inline import markdown_styles_require_html, render_styled_markdown_text

_INLINE_EQ_RE = re.compile(r"<eq>(?P<latex>.*?)</eq>", re.IGNORECASE | re.DOTALL)
_GFM_FORMULA_PIPE_RE = re.compile(r"(?P<slashes>\\*)\|")
_COMPLEX_CELL_TAGS = {
    "blockquote",
    "div",
    "dl",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "img",
    "li",
    "math",
    "object",
    "ol",
    "pre",
    "svg",
    "table",
    "ul",
}
_ALLOWED_INLINE_TAGS = {
    "a",
    "b",
    "br",
    "code",
    "em",
    "eq",
    "i",
    "p",
    "s",
    "span",
    "strong",
    "sub",
    "sup",
    "u",
}
_TABLE_TAG_RE = re.compile(r"<table(?=[\s/>])", re.IGNORECASE)
_THEAD_OPEN_RE = re.compile(r"<thead(?=[\s/>])", re.IGNORECASE)
_THEAD_CLOSE_RE = re.compile(r"</thead\s*>", re.IGNORECASE)
_TR_TAG_RE = re.compile(r"<tr(?=[\s/>])", re.IGNORECASE)
# 逐行匹配电子表格导出的纯文本单段落；占有式量词避免长表回溯或保留逐格匹配状态。
_PLAIN_SPREADSHEET_RE = re.compile(
    r"<table>\s*+(?:<tr>\s*+(?:<(?P<cell>t[dh])><p>[^<]*+</p></(?P=cell)>\s*+)++</tr>\s*+)++</table>"
)
_SPAN_ATTR_HINT_RE = re.compile(r"\b(?:row|col)span\b", re.IGNORECASE)
_SIMPLE_TABLE_TAGS = _ALLOWED_INLINE_TAGS | {"table", "thead", "tbody", "tfoot", "tr", "th", "td", "caption", "colgroup", "col"}
# 所有分支共享字面 '<' 前缀，让正则引擎直接跳过普通文本。
_COMPLEX_TABLE_HINT_RE = re.compile(
    r"<(?:span(?=\s)|/p>\s*<p(?=[\s/>])"
    rf"|(?!(?:{'|'.join(sorted(_SIMPLE_TABLE_TAGS))})(?=[\s/>]))[a-z])",
    re.IGNORECASE,
)
_STYLE_TAGS = {
    "b": "bold",
    "strong": "bold",
    "em": "italic",
    "i": "italic",
    "u": "underline",
    "s": "strikethrough",
    "sup": "superscript",
    "sub": "subscript",
}


def _strip_embedded_images(markup: str) -> str:
    """移除自定义图片 renderer 接管的 HTML 图片，并识别清理后的空内容。"""
    soup = BeautifulSoup(markup, "html.parser")
    images = soup.find_all("img")
    if not images:
        return markup
    for image in images:
        image.decompose()
    if not soup.get_text(strip=True):
        return ""
    return str(soup)


class _FastClassification(Exception):
    """遇到足以确定复杂表格的标记时立即结束输入解析。"""


class _TableClassifier(HTMLParser):
    """只记录未闭合标签及当前单元格状态，避免为复杂表格构造 DOM。"""

    def __init__(self) -> None:
        """使用与 BeautifulSoup 的 html.parser 后端相同的字符引用处理方式。"""
        super().__init__(convert_charrefs=False)
        self.open_tags: list[str] = []
        self.open_tag_counts: dict[str, int] = {}
        self.table_count = 0
        self.in_table = False
        self.seen_thead = False
        self.first_thead_depth = 0
        self.thead_rows = 0
        self.in_cell = False
        self.paragraphs = 0

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        """只在真实表格和单元格上下文内判型，表头只计算直接子行。"""
        if tag == "table":
            self.table_count += 1
            if self.table_count > 1:
                raise _FastClassification
            self.in_table = True
        elif self.in_table:
            if tag in ("th", "td"):
                if any(name in ("rowspan", "colspan") for name, _ in attrs):
                    raise _FastClassification
                self.in_cell = True
                self.paragraphs = 0
            elif tag in ("thead", "tbody", "tfoot", "caption", "colgroup", "col", "tr"):
                self.in_cell = False
                if tag == "thead" and not self.seen_thead:
                    self.seen_thead = True
                    self.first_thead_depth = len(self.open_tags) + 1
                elif tag == "tr" and self.first_thead_depth and len(self.open_tags) == self.first_thead_depth:
                    self.thead_rows += 1
                    if self.thead_rows > 1:
                        raise _FastClassification
            elif self.in_cell:
                if tag == "p":
                    self.paragraphs += 1
                    if self.paragraphs > 1:
                        raise _FastClassification
                elif tag in _COMPLEX_CELL_TAGS or tag not in _ALLOWED_INLINE_TAGS or (tag == "span" and attrs):
                    raise _FastClassification

        if tag not in HTMLTreeBuilder.DEFAULT_EMPTY_ELEMENT_TAGS:
            self.open_tags.append(tag)
            self.open_tag_counts[tag] = self.open_tag_counts.get(tag, 0) + 1

    def handle_endtag(self, tag: str) -> None:
        """匹配最近的同名起始标签，错位闭合时同步退出其后代上下文。"""
        if not self.open_tag_counts.get(tag):
            return
        while self.open_tags:
            closed = self.open_tags.pop()
            self.open_tag_counts[closed] -= 1
            if not self.open_tag_counts[closed]:
                del self.open_tag_counts[closed]
            if closed == "table":
                self.in_table = False
            elif closed == "thead" and len(self.open_tags) < self.first_thead_depth:
                self.first_thead_depth = 0
            elif closed in ("td", "th"):
                self.in_cell = False
            if closed == tag:
                break


def _classify_html_table_fast(markup: str) -> Literal["no_table", "complex", "maybe_simple"]:
    """流式识别确定复杂的表格，其余有表格的输入交由原 DOM 路径处理。"""
    parser = _TableClassifier()
    try:
        parser.feed(markup)
        parser.close()
    except _FastClassification:
        return "complex"
    except AssertionError:
        # 部分 Python 版本对非法声明抛出断言，沿用 BeautifulSoup 的异常处理。
        return "maybe_simple"
    return "maybe_simple" if parser.table_count else "no_table"


def _has_multi_row_thead_hint(markup: str) -> bool:
    """仅在首个表头范围内寻找第二个行标签，普通单行表头直接交给 DOM。"""
    thead_open = _THEAD_OPEN_RE.search(markup)
    if thead_open is None:
        return False
    thead_close = _THEAD_CLOSE_RE.search(markup, thead_open.end())
    end = thead_close.start() if thead_close else len(markup)
    first_tr = _TR_TAG_RE.search(markup, thead_open.end(), end)
    return first_tr is not None and _TR_TAG_RE.search(markup, first_tr.end(), end) is not None


def _has_complex_table_hint(markup: str, first_table: re.Match[str]) -> bool:
    """普通电子表格直接交给 DOM；其它输入按结构特征判断是否先流式判型。"""
    if _PLAIN_SPREADSHEET_RE.fullmatch(markup):
        return False
    return (
        _SPAN_ATTR_HINT_RE.search(markup) is not None
        or _TABLE_TAG_RE.search(markup, first_table.end()) is not None
        or _has_multi_row_thead_hint(markup)
        or _COMPLEX_TABLE_HINT_RE.search(markup) is not None
        or markup.count("<p") + markup.count("<P")
        > markup.count("<td") + markup.count("<TD") + markup.count("<th") + markup.count("<TH")
    )


def render_html_table(
    content: str,
    *,
    asset_base_url: str,
    delimiters: LatexDelimitersConfig,
) -> str | None:
    """将 HTML table 按复杂度输出原 HTML 或转换为 GFM 表格。"""
    prefixed = prefix_html_image_sources(content, asset_base_url)
    first_table = _TABLE_TAG_RE.search(prefixed)
    if first_table is None:
        return None
    if _has_complex_table_hint(prefixed, first_table):
        classification = _classify_html_table_fast(prefixed)
        if classification == "no_table":
            return None
        if classification == "complex":
            return format_embedded_html(prefixed, asset_base_url="", delimiters=delimiters).strip()
    soup = BeautifulSoup(prefixed, "html.parser")
    tables = soup.find_all("table")
    if not tables:
        return None
    table = tables[0]
    if len(tables) != 1 or _is_complex_table(table):
        return format_embedded_html(prefixed, asset_base_url="", delimiters=delimiters).strip()
    markdown = _convert_simple_table(table, delimiters)
    if markdown is not None:
        return markdown
    return format_embedded_html(prefixed, asset_base_url="", delimiters=delimiters).strip()


def format_embedded_html(
    markup: str,
    *,
    asset_base_url: str,
    delimiters: LatexDelimitersConfig,
) -> str:
    """统一处理嵌入 HTML 的图片地址与行内公式标签。"""
    prefixed = prefix_html_image_sources(markup, asset_base_url)

    def _replace_inline_equation(match: re.Match[str]) -> str:
        """把单个 HTML eq 标签替换为配置的行内公式定界符。"""
        return f" {delimiters.inline.left}{html.unescape(match.group('latex')).strip()}{delimiters.inline.right} "

    return _INLINE_EQ_RE.sub(_replace_inline_equation, prefixed)


def _is_complex_table(table: Tag) -> bool:
    """判断表格是否包含 GFM 无法无损表达的结构。"""
    if table.find("table") is not None:
        return True
    thead = table.find("thead")
    if thead is not None and len(thead.find_all("tr", recursive=False)) > 1:
        return True
    for cell in table.find_all(("th", "td")):
        if cell.has_attr("rowspan") or cell.has_attr("colspan"):
            return True
        if len(cell.find_all("p")) > 1:
            return True
        for descendant in cell.descendants:
            if not isinstance(descendant, Tag):
                continue
            if descendant.name in _COMPLEX_CELL_TAGS:
                return True
            if descendant.name not in _ALLOWED_INLINE_TAGS:
                return True
            if descendant.name == "span" and descendant.attrs:
                return True
    return False


def _convert_simple_table(table: Tag, delimiters: LatexDelimitersConfig) -> str | None:
    """把已确认简单的单层 HTML table 转换为 GFM。"""
    rows = table.find_all("tr")
    if not rows:
        return None
    rendered_rows: list[list[str]] = []
    header_flags: list[list[bool]] = []
    for row in rows:
        cells = row.find_all(("th", "td"), recursive=False)
        if not cells:
            return None
        rendered_rows.append([_normalize_cell_text(_render_inline_children(cell, delimiters)) for cell in cells])
        header_flags.append([cell.name == "th" for cell in cells])

    width = max(len(row) for row in rendered_rows)
    for row in rendered_rows:
        row.extend([""] * (width - len(row)))
    header_index = _detect_header_index(table, header_flags)
    header = rendered_rows[header_index]
    body = rendered_rows[:header_index] + rendered_rows[header_index + 1 :]
    return "\n".join(
        [
            _format_markdown_row(header),
            _format_markdown_row(["---"] * width),
            *[_format_markdown_row(row) for row in body],
        ]
    )


def _detect_header_index(table: Tag, header_flags: list[list[bool]]) -> int:
    """优先选择 thead 或全 th 行，否则使用首行作为 GFM 表头。"""
    thead = table.find("thead")
    if thead is not None and thead.find("tr", recursive=False) is not None:
        return 0
    for index, flags in enumerate(header_flags):
        if flags and all(flags):
            return index
    return 0


def _render_inline_children(
    node: Tag,
    delimiters: LatexDelimitersConfig,
    inherited_styles: tuple[str, ...] = (),
) -> str:
    """递归渲染简单单元格中的安全行内 HTML。"""
    parts: list[str] = []
    for child in node.children:
        if isinstance(child, NavigableString):
            escaped = _escape_cell_text(str(child))
            parts.append(render_styled_markdown_text(escaped, inherited_styles))
            continue
        if not isinstance(child, Tag):
            continue
        name = child.name
        style = _STYLE_TAGS.get(name)
        styles = tuple(dict.fromkeys((*inherited_styles, style))) if style is not None else inherited_styles
        rendered = _render_inline_children(child, delimiters, styles)
        if name in {"p", "span"}:
            parts.append(rendered)
        elif name == "br":
            parts.append("<br>")
        elif name == "code":
            parts.append(_render_inline_code(child.get_text()))
        elif name == "eq":
            latex = html.unescape(child.get_text()).strip()
            escaped_latex = _escape_gfm_formula_pipes(latex)
            parts.append(f"{delimiters.inline.left}{escaped_latex}{delimiters.inline.right}" if escaped_latex else "")
        elif name == "a":
            href = str(child.get("href", "")).strip()
            if not href:
                parts.append(rendered)
            elif _node_has_complex_text_style(child, inherited_styles):
                parts.append(f'<a href="{html.escape(href, quote=True)}">{rendered}</a>')
            else:
                parts.append(f"[{rendered}]({_escape_link_url(href)})")
        elif name in _STYLE_TAGS:
            parts.append(rendered)
        else:
            parts.append(rendered)
    return _join_cell_parts(parts)


def _node_has_complex_text_style(node: Tag, inherited_styles: tuple[str, ...]) -> bool:
    """判断节点后代是否含必须用 HTML 表达的有效文字样式组合。"""
    for child in node.children:
        if isinstance(child, NavigableString):
            if str(child) and markdown_styles_require_html(inherited_styles):
                return True
            continue
        if not isinstance(child, Tag):
            continue
        style = _STYLE_TAGS.get(child.name)
        styles = tuple(dict.fromkeys((*inherited_styles, style))) if style is not None else inherited_styles
        if _node_has_complex_text_style(child, styles):
            return True
    return False


def _render_inline_code(content: str) -> str:
    """使用足够长的反引号包装表格单元格内代码，仅转义表格竖线并处理首尾反引号与空格。"""
    normalized = content.replace("\r\n", " ").replace("\r", " ").replace("\n", " ").replace("|", r"\|")
    longest = max((len(match.group(0)) for match in re.finditer(r"`+", normalized)), default=0)
    fence = "`" * (longest + 1)
    if normalized.startswith(("`", " ")) or normalized.endswith(("`", " ")):
        return f"{fence} {normalized} {fence}"
    return f"{fence}{normalized}{fence}"


def _escape_gfm_formula_pipes(latex: str) -> str:
    """转义公式竖线，并保证 GFM 解析后恢复原始反斜杠数量。"""

    def _replace(match: re.Match[str]) -> str:
        """把竖线前 n 个反斜杠扩展为 2n+1 个 Markdown 反斜杠。"""
        slash_count = len(match.group("slashes"))
        return "\\" * (2 * slash_count + 1) + "|"

    return _GFM_FORMULA_PIPE_RE.sub(_replace, latex)


def _escape_link_url(url: str) -> str:
    """转义 GFM 表格链接目标中的空格、反斜杠和括号。"""
    return url.replace("\\", "%5C").replace(" ", "%20").replace("(", "%28").replace(")", "%29").replace("|", "%7C")


def _join_cell_parts(parts: list[str]) -> str:
    """拼接行内片段，只额外保护跨片段形成的实体，保留片段内部已渲染的代码和标记。"""
    content = "".join(parts)
    if len(parts) < 2 or "&" not in content:
        return content
    ends = list(accumulate(map(len, parts)))

    def _escape_split_entity(match: re.Match[str]) -> str:
        """匹配越过起始片段的结尾时，才会在拼接后形成新的字符引用。"""
        first_end = ends[bisect_right(ends, match.start())]
        return escape_markdown_entity_match(match) if first_end < match.end() else match[0]

    return MARKDOWN_ENTITY_RE.sub(_escape_split_entity, content)


def _escape_cell_text(content: str) -> str:
    """保护普通文本中的强调符号等字面值，代码、公式和显式样式由各自路径处理。"""
    text = escape_markdown_entities(content).replace("<", "&lt;").replace("\\", "\\\\").replace("|", r"\|")
    return escape_conservative_markdown_text(text)


def _normalize_cell_text(content: str) -> str:
    """压缩普通空白，同时保留显式 br 换行。"""
    content = re.sub(r"[ \t\r\f\v]+", " ", content)
    content = re.sub(r" *\n+ *", " ", content)
    content = re.sub(r" *<br> *", "<br>", content)
    return content.strip()


def _format_markdown_row(row: list[str]) -> str:
    """把一行单元格格式化为 GFM 行。"""
    return f"| {' | '.join(row)} |"


__all__ = ["format_embedded_html", "render_html_table"]
