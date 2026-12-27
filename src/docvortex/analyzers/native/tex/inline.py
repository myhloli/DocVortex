"""把 LaTeX 行内节点投影为共用 Span，外部引用仅保留字面值。"""

from __future__ import annotations

import re
from collections.abc import Iterator
from typing import Any

from pylatexenc.latex2text import LatexNodes2Text
from pylatexenc.latexwalker import (
    LatexCharsNode,
    LatexCommentNode,
    LatexGroupNode,
    LatexMacroNode,
    LatexMathNode,
    LatexSpecialsNode,
    LatexWalker,
    LatexWalkerError,
)

from ....content.spans import (
    append_code_span,
    append_equation_span,
    append_hyperlink_span,
    append_text_span,
    inline_span_plain_text,
    strip_span_dicts,
    text_spans,
)
from ....result import Diagnostic
from ....schema import BlockType
from .._shared.hyperlink import sanitize_hyperlink_target

_STYLE = {
    "textbf": "bold",
    "textit": "italic",
    "emph": "italic",
    "underline": "underline",
    "textsuperscript": "superscript",
    "textsubscript": "subscript",
}
_DECLARATION = {"bf": "bold", "bfseries": "bold", "em": "italic", "it": "italic", "itshape": "italic"}
_EXTERNAL = {"input", "include", "includegraphics", "includepdf", "bibliography"}
_SPACES = re.compile(r"\s+")


def argument(node: Any, index: int = -1) -> list[Any]:
    """返回一个宏参数的内容，兼容未加花括号的单令牌参数。"""
    arg = node.nodeargd.argnlist[index]
    if arg is None:
        return []
    return arg.nodelist if isinstance(arg, LatexGroupNode) else [arg]


def source(nodes: list[Any]) -> str:
    """直接取各节点对应源码，不进行宏替换。"""
    return "".join(node if isinstance(node, str) else node.latex_verbatim() for node in nodes)


def _optional_before_group(nodes: list[Any], index: int) -> bool:
    """仅确认未解析命令与花括号组之间的独立可选参数，不改动数学或正文语法树。"""
    if index + 1 >= len(nodes) or not isinstance(nodes[index + 1], LatexGroupNode):
        return False
    node = nodes[index]
    text = node if isinstance(node, str) else getattr(node, "chars", "")
    if not text.startswith("[") or not text.endswith("]"):
        return False
    try:
        group = LatexWalker(text, tolerant_parsing=False).get_latex_maybe_optional_arg(0)
    except LatexWalkerError:
        return False
    return group is not None and group[2] == len(text)


def formula(node: LatexMathNode) -> str:
    """仅去除数学节点已确认配对的外层定界符。"""
    left, right = node.delimiters
    return node.latex_verbatim()[len(left) : -len(right)].strip()


def formulas(items: list[Any]) -> Iterator[dict[str, Any]]:
    """按块内阅读顺序访问公式，包括列表、链接和暂未序列化的表格单元格。"""
    for item in items:
        if isinstance(item, list):
            yield from formulas(item)
        elif isinstance(item, dict):
            if item["type"] in {"equation", "equation_inline"}:
                yield item
            elif isinstance(item.get("content"), list):
                yield from formulas(item["content"])


def _append_math(spans: list[dict[str, Any]], latex: str, pos: int) -> None:
    """暂存调用位置，用于判定定义是否已生效；空公式不产生位置记录。"""
    if latex.strip():
        append_equation_span(spans, latex)
        spans[-1]["_tex_pos"] = pos


def _trim(spans: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """公用裁剪会重建 Span，按未改变的非空公式顺序传递临时位置。"""
    positions = [span.pop("_tex_pos") for span in formulas(spans)]
    trimmed = strip_span_dicts(spans)
    for span, pos in zip(formulas(trimmed), positions, strict=True):
        span["_tex_pos"] = pos
    return trimmed


class InlineParser:
    """将脚注和去重后的诊断限定在当前源文档内。"""

    def __init__(self) -> None:
        """仅用库的文本转换器处理单个重音或特殊字符。"""
        self.symbols = LatexNodes2Text()
        self.notes: list[dict[str, Any]] = []
        self.diagnostics: dict[str, Diagnostic] = {}
        self.table_slots = 0

    def warn(self, code: str, message: str) -> None:
        """同一种降级只报告一次，避免海量引用使诊断膨胀。"""
        if code not in self.diagnostics:
            self.diagnostics[code] = Diagnostic(code, message, 0)

    def spans(self, nodes: list[Any], *, styles: tuple[str, ...] = (), trim: bool = True) -> list[dict[str, Any]]:
        """递归保留行内样式，未知命令及其相邻分组按源码显示。"""
        spans: list[dict[str, Any]] = []
        index = 0
        while index < len(nodes):
            node = nodes[index]
            index += 1
            if isinstance(node, LatexCommentNode):
                continue
            if isinstance(node, (str, LatexCharsNode)):
                text = node if isinstance(node, str) else node.chars
                append_text_span(spans, _SPACES.sub(" ", text), styles)
            elif isinstance(node, LatexSpecialsNode):
                append_text_span(spans, self.symbols.node_to_text(node), styles)
            elif isinstance(node, LatexMathNode):
                _append_math(spans, formula(node), node.pos)
            elif isinstance(node, LatexGroupNode):
                spans.extend(self.spans(node.nodelist, styles=styles, trim=False))
            elif isinstance(node, LatexMacroNode) and node.macroname in _DECLARATION:
                styles = (*styles, _DECLARATION[node.macroname])
            elif (
                getattr(node, "macroname", None) == "lstinline"
                and index < len(nodes)
                and isinstance(nodes[index], LatexGroupNode)
            ):
                append_code_span(spans, source(nodes[index].nodelist))
                index += 1
            elif isinstance(node, LatexMacroNode) and node.nodeargd is not None and self._macro(node, spans, styles):
                continue
            else:
                end = index + int(isinstance(node, LatexMacroNode) and _optional_before_group(nodes, index))
                while end < len(nodes) and isinstance(nodes[end], LatexGroupNode):
                    end += 1
                append_code_span(spans, source(nodes[index - 1 : end]).rstrip())
                if getattr(node, "macro_post_space", "") and end == index:
                    append_text_span(spans, " ", styles)
                index = end
                self.warn("tex_source_preserved", "Unresolved TeX constructs were retained as source.")
        return _trim(spans) if trim else spans

    def _macro(self, node: LatexMacroNode, spans: list[dict[str, Any]], styles: tuple[str, ...]) -> bool:
        """只解释不依赖宏执行或文件系统的行内语义。"""
        name = node.macroname
        if name in _STYLE or name in {
            "text",
            "textrm",
            "textsf",
            "textsc",
            "mbox",
            "textcolor",
            "texorpdfstring",
            "shortstack",
            "keywords",
        }:
            style = _STYLE.get(name)
            if style in {"subscript", "superscript"}:
                styles = tuple(s for s in styles if s not in {"subscript", "superscript"})
            nested_styles = (*styles, style) if style else styles
            spans.extend(self.spans(argument(node, 0 if name == "texorpdfstring" else -1), styles=nested_styles, trim=False))
        elif name in {"url", "href"}:
            address = source(argument(node, -2 if name == "href" else -1)).replace(r"\&", "&").replace(r"\_", "_")
            label = self.spans(argument(node), styles=styles) if name == "href" else text_spans(address)
            target = sanitize_hyperlink_target(address, allow_fragment=True)
            if any(span["type"] == "hyperlink" for span in label):
                target = None
            append_hyperlink_span(spans, label, target)
        elif name == "verb":
            append_code_span(spans, node.nodeargd.verbatim_text)
        elif name == "texttt":
            append_code_span(spans, inline_span_plain_text(self.spans(argument(node))))
        elif name == "ensuremath":
            _append_math(spans, source(argument(node)), node.pos)
        elif name == "footnote":
            note = self.spans(argument(node))
            if note:
                self.notes.append({"type": BlockType.PAGE_FOOTNOTE, "content": note})
        elif name in _EXTERNAL:
            append_code_span(spans, node.latex_verbatim())
            self.warn("tex_external_reference", "External TeX references were preserved without loading any files.")
        elif name in {"\\", "newline", "linebreak"}:
            append_text_span(spans, "\n", styles)
        elif name in {"LaTeX", "TeX", "XeLaTeX"}:
            append_text_span(spans, name, styles)
        elif name.isspace() or name in {",", "quad", "qquad", ":", ";", "hspace", "hfill"}:
            append_text_span(spans, " ", styles)
        elif name in {
            "centering",
            "noindent",
            "vspace",
            "small",
            "footnotesize",
            "index",
            "label",
            "color",
            "boldmath",
            "@",
            "!",
        }:
            pass
        elif name in {"aa", "AA", "ss", "ldots", "dots"} or len(name) == 1:
            symbol = self.symbols.node_to_text(node)
            if not symbol:
                return False
            append_text_span(spans, symbol, styles)
        else:
            return False
        return True
