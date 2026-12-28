"""复用展示公式的结构转换，标签位置和三列对齐均与原有 MathML 导出一致。"""

from __future__ import annotations

import re

from pylatexenc.latexwalker import (
    LatexCharsNode,
    LatexEnvironmentNode,
    LatexGroupNode,
    LatexMacroNode,
    LatexWalker,
    LatexWalkerError,
)


def display_source(latex: str, *, single_label: bool = False) -> str:
    """为不接受标签或 eqnarray 的渲染器生成可移植表达，解析阶段只接受单个外层标签。"""
    if r"\label" in latex:
        latex = _without_labels(latex, single_label)
    # eqnarray 的三列依次右、中、左对齐。直接转换会把对齐符 & 写成非法 XML。
    for env in ("eqnarray", "eqnarray*"):
        begin, end = rf"\begin{{{env}}}", rf"\end{{{env}}}"
        if latex.startswith(begin) and latex.endswith(end) and latex.count(begin) == 1:
            return r"\begin{array}{rcl}" + latex[len(begin) : -len(end)] + r"\end{array}"
    return latex


def _without_labels(latex: str, single_label: bool) -> str:
    """只移除裸公式或最外层环境内的简单标签，保留命令之间的分隔。"""
    nodes, _, _ = LatexWalker(latex, tolerant_parsing=False).get_latex_nodes()
    if len(nodes) == 1 and isinstance(nodes[0], LatexEnvironmentNode):
        nodes = nodes[0].nodelist
    elif single_label:
        raise ValueError("标签不在独立展示环境中")
    found = 0
    parts = []
    for node in nodes:
        if isinstance(node, LatexMacroNode) and node.macroname == "label":
            arg = node.nodeargd.argnlist[0]
            if not isinstance(arg, LatexGroupNode) or not all(isinstance(n, LatexCharsNode) for n in arg.nodelist):
                raise ValueError("公式标签不是简单文本")
            if single_label and not re.fullmatch(r"[\w:.,+/*=()'! -]+", arg.latex_verbatim()[1:-1].strip()):
                raise ValueError("标签键含有特殊字符")
            found += 1
            parts.append(" ")
        else:
            parts.append(node.latex_verbatim())
    body = "".join(parts)
    if single_label and (found != 1 or r"\label" in body):
        raise ValueError("无法确定唯一的外层标签")
    if not body.strip():
        raise ValueError("公式没有可转换的正文")
    return latex[: nodes[0].pos] + body + latex[nodes[-1].pos + nodes[-1].len :]


def portable_display(latex: str) -> str | None:
    """只生成可回放的展示形式，动态编号或结构不明时交由调用方保留原式。"""
    if not latex.startswith(r"\begin{") or r"\tag" in latex or len(latex) > 20_000:
        return None
    try:
        result = display_source(latex, single_label=True)
    except (LatexWalkerError, ValueError, IndexError, RecursionError):
        return None
    # multline 只有一个编号，用同星号的 equation 保留编号范围，内部各行近似居中。
    for star in ("", "*"):
        begin, end = rf"\begin{{multline{star}}}", rf"\end{{multline{star}}}"
        if result.startswith(begin) and result.endswith(end):
            if result.count(begin) != 1 or r"\notag" in result or r"\nonumber" in result:
                return None
            body = result[len(begin) : -len(end)]
            return rf"\begin{{equation{star}}}\begin{{gathered}}{body}\end{{gathered}}\end{{equation{star}}}"
    return result if result != latex else None
