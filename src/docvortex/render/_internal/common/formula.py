"""DOCX、EPUB 与 PDF 共享的公式转换与源码回退判定。"""

from __future__ import annotations

import re

from latex2mathml.converter import convert
from pylatexenc.latexwalker import LatexCharsNode, LatexEnvironmentNode, LatexGroupNode, LatexMacroNode, LatexWalker

# latex2mathml 会在转换时注册并展开这几种用户定义。
_DEFINITION_RE = re.compile(r"\\(?:newcommand|def|DeclareMathOperator|newenvironment)(?![A-Za-z])")


def latex_to_mathml(latex: str, *, display: str) -> str:
    """遇到宏定义或未被转换的字面命令时，让调用方按原有顺序回退。"""
    return checked_mathml(convert(mathml_source(latex), display=display))


def mathml_source(latex: str) -> str:
    """只处理转换器确认不支持的结构，调用方仍保留未改写的源码用于回退。"""
    if _DEFINITION_RE.search(latex):
        raise ValueError("公式含用户定义")
    if r"\label" in latex:
        latex = _without_labels(latex)
    # eqnarray 的三列依次右、中、左对齐。直接转换会把对齐符 & 写成非法 XML。
    for env in ("eqnarray", "eqnarray*"):
        begin, end = rf"\begin{{{env}}}", rf"\end{{{env}}}"
        if latex.startswith(begin) and latex.endswith(end) and latex.count(begin) == 1:
            return r"\begin{array}{rcl}" + latex[len(begin) : -len(end)] + r"\end{array}"
    return latex


def checked_mathml(markup: str) -> str:
    """拒绝残留命令的伪公式，防止反斜杠和参数被当作普通数学符号。"""
    # 库把未知命令原样写进 mi 等节点，正常的反斜杠符号则写成数字实体。
    if "\\" in markup:
        raise ValueError("MathML 中仍有未转换的 LaTeX 命令")
    return markup


def _without_labels(latex: str) -> str:
    """只移除裸公式或最外层环境内的简单标签，保留命令之间的分隔。"""
    nodes, _, _ = LatexWalker(latex, tolerant_parsing=False).get_latex_nodes()
    if len(nodes) == 1 and isinstance(nodes[0], LatexEnvironmentNode):
        nodes = nodes[0].nodelist
    parts = []
    for node in nodes:
        if isinstance(node, LatexMacroNode) and node.macroname == "label":
            arg = node.nodeargd.argnlist[0]
            if not isinstance(arg, LatexGroupNode) or not all(isinstance(n, LatexCharsNode) for n in arg.nodelist):
                raise ValueError("公式标签不是简单文本")
            parts.append(" ")
        else:
            parts.append(node.latex_verbatim())
    body = "".join(parts)
    if not body.strip():
        raise ValueError("公式没有可转换的正文")
    return latex[: nodes[0].pos] + body + latex[nodes[-1].pos + nodes[-1].len :]
