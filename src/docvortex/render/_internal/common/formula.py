"""DOCX、EPUB 与 PDF 共享的公式转换与源码回退判定。"""

from __future__ import annotations

import re

from latex2mathml.converter import convert

from ....content.tex import display_source

# latex2mathml 会在转换时注册并展开这几种用户定义。
_DEFINITION_RE = re.compile(r"\\(?:newcommand|def|DeclareMathOperator|newenvironment)(?![A-Za-z])")


def latex_to_mathml(latex: str, *, display: str) -> str:
    """遇到宏定义或未被转换的字面命令时，让调用方按原有顺序回退。"""
    return checked_mathml(convert(mathml_source(latex), display=display))


def mathml_source(latex: str) -> str:
    """只处理转换器确认不支持的结构，调用方仍保留未改写的源码用于回退。"""
    if _DEFINITION_RE.search(latex):
        raise ValueError("公式含用户定义")
    return display_source(latex)


def checked_mathml(markup: str) -> str:
    """拒绝残留命令的伪公式，防止反斜杠和参数被当作普通数学符号。"""
    # 库把未知命令原样写进 mi 等节点，正常的反斜杠符号则写成数字实体。
    if "\\" in markup:
        raise ValueError("MathML 中仍有未转换的 LaTeX 命令")
    return markup
