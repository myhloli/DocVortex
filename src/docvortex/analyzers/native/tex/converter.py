"""将单文件 LaTeX 正文按源码顺序投影到原生文档模型。"""

from __future__ import annotations

import re
from typing import Any

from pylatexenc.latexwalker import (
    LatexCharsNode,
    LatexCommentNode,
    LatexEnvironmentNode,
    LatexGroupNode,
    LatexMacroNode,
    LatexMathNode,
)

from ....content.spans import inline_span_plain_text
from ....errors import ResourceLimitError
from ....result import Diagnostic
from ....schema import BlockType, DocumentProperties
from .inline import InlineParser, argument, formula, formulas, source
from .math import MathMacros
from .reader import PARSE_ERRORS, SourceWalker
from .table import parse_table, table_html

_HEADINGS = ("chapter", "section", "subsection", "subsubsection", "paragraph", "subparagraph")
_LISTS = {"itemize", "enumerate", "description"}
_PARAGRAPH = re.compile(r"\n(?:[ \t]*\n)+")
_DECLARATIONS = {
    "title",
    "author",
    "date",
    "maketitle",
    "bibliographystyle",
    "tableofcontents",
    "newcommand",
    "renewcommand",
    "providecommand",
    "DeclareMathOperator",
    "DeclarePairedDelimiter",
    "usepackage",
    "setlength",
    "setcounter",
}


def _metadata(nodes: list[Any]) -> tuple[DocumentProperties, list[dict[str, Any]]]:
    """只取明确声明的标题和作者，保留标题行内公式，不执行日期宏。"""
    parser = InlineParser()
    title = []
    authors = []
    keywords = []
    for node in nodes:
        if node.macroname == "title":
            title = parser.spans([n for n in argument(node) if getattr(n, "macroname", None) != "thanks"])
        elif node.macroname == "keywords":
            keywords.append(inline_span_plain_text(parser.spans(argument(node))))
        elif node.macroname == "author":
            names: list[list[Any]] = [[]]
            for child in argument(node):
                macro = getattr(child, "macroname", None)
                if macro in {"and", "And", "AND"}:
                    names.append([])
                elif macro not in {"thanks", "footnotemark"}:
                    names[-1].append(child)
            for name in names:
                text = inline_span_plain_text(parser.spans(name)).split("\n", 1)[0]
                if text.strip():
                    authors.append(text.strip())
    properties = DocumentProperties(
        title=" ".join(inline_span_plain_text(title).split()) or None,
        authors=authors,
        keywords=keywords,
        page_count=1,
        page_count_kind="logical",
    )
    return properties, title


def read_tex_properties(data: bytes) -> tuple[DocumentProperties, list[str]]:
    """独立元数据入口不构造正文语法树，也不读取外部文件。"""
    try:
        declarations, _ = SourceWalker(data).header()
        return _metadata(declarations)[0], []
    except PARSE_ERRORS:
        return _metadata([])[0], ["Cannot read TeX declarations"]
    except RecursionError as exc:
        raise ResourceLimitError("TeX input is nested too deeply") from exc


class TexConverter(InlineParser):
    """一个独立源文件对应一个逻辑页，避免猜测物理排版。"""

    def __init__(self, nodes: list[Any]) -> None:
        """根据正文是否有章级标题决定节标题相对层级。"""
        super().__init__()
        self.chapter = any(getattr(n, "macroname", None) == "chapter" for n in nodes)

    def _list(self, node: LatexEnvironmentNode) -> dict[str, Any]:
        """结构化保留嵌套列表，编号与项目标记由公共后处理生成。"""
        children = []
        pending = []
        nested = []
        label = None

        def emit() -> None:
            """沿用 ODF 列表语义，一个项目只有一个编号，子列表跟在正文后。"""
            spans = self.spans(pending)
            if spans:
                item = {"type": BlockType.TEXT, "content": spans}
                if label:
                    item["list_label"] = label
                children.append(item)
            children.extend(nested)
            nested.clear()
            pending.clear()

        for child in node.nodelist:
            if isinstance(child, LatexMacroNode) and child.macroname == "item":
                emit()
                label = inline_span_plain_text(self.spans(argument(child)))
            elif isinstance(child, LatexEnvironmentNode) and child.environmentname in _LISTS:
                nested.append(self._list(child))
                pending.append(" ")
            else:
                pending.append(child)
        emit()
        return {
            "type": BlockType.LIST,
            "attribute": "ordered" if node.environmentname == "enumerate" else "unordered",
            "sub_type": BlockType.TEXT,
            "content": children,
        }

    def _environment(self, node: LatexEnvironmentNode, blocks: list[dict[str, Any]], in_table: bool) -> None:
        """区分数学、表格、代码和普通正文容器，复杂对象保留源码。"""
        name = node.environmentname.rstrip("*")
        if name in {"equation", "align", "alignat", "gather", "multline", "flalign", "eqnarray", "displaymath"}:
            latex = source(node.nodelist) if name == "displaymath" else node.latex_verbatim()
            blocks.append({"type": BlockType.EQUATION, "content": latex.strip(), "_tex_pos": node.pos})
        elif name in _LISTS:
            blocks.append(self._list(node))
        elif name in {"verbatim", "lstlisting", "minted", "Verbatim"}:
            content = getattr(node.nodeargd, "verbatim_text", None)
            blocks.append({"type": BlockType.CODE, "content": content if content is not None else source(node.nodelist)})
        elif name in {"tabular", "tabularx"}:
            notes_before = len(self.notes)
            parts = parse_table(node, self)
            if parts:
                blocks.append({"type": BlockType.TABLE, "content": parts})
                return
            del self.notes[notes_before:]
            self.warn("tex_table_preserved", "An ambiguous TeX table was retained as source.")
            blocks.append({"type": BlockType.CODE, "content": node.latex_verbatim(), "guess_lang": "latex"})
        elif name == "comment":
            return
        elif name in {"tikzpicture", "algorithm", "algorithmic", "longtable", "picture"}:
            self.warn("tex_source_preserved", "Unresolved TeX constructs were retained as source.")
            blocks.append({"type": BlockType.CODE, "content": node.latex_verbatim(), "guess_lang": "latex"})
        else:
            self.flow(node.nodelist, blocks, in_table=in_table or name == "table")

    def flow(self, nodes: list[Any], blocks: list[dict[str, Any]], *, in_table: bool = False) -> None:
        """段间空行才分段，展示公式及块级环境按原顺序打断段落。"""
        pending: list[Any] = []

        def flush() -> None:
            """去掉段落首尾空白并保留行内结构。"""
            spans = self.spans(pending)
            if spans:
                blocks.append({"type": BlockType.TEXT, "content": spans})
            pending.clear()

        for node in nodes:
            if isinstance(node, LatexCommentNode):
                continue
            if isinstance(node, LatexCharsNode):
                for i, part in enumerate(_PARAGRAPH.split(node.chars)):
                    if i:
                        flush()
                    pending.append(part)
                continue
            if isinstance(node, LatexMathNode) and node.displaytype == "display":
                flush()
                blocks.append({"type": BlockType.EQUATION, "content": formula(node), "_tex_pos": node.pos})
                continue
            if isinstance(node, LatexEnvironmentNode):
                flush()
                self._environment(node, blocks, in_table)
                continue
            if isinstance(node, LatexGroupNode) and any(isinstance(child, LatexEnvironmentNode) for child in node.nodelist):
                flush()
                self.flow(node.nodelist, blocks, in_table=in_table)
                continue
            name = getattr(node, "macroname", None)
            if name in _DECLARATIONS:
                continue
            if name in {"par", "newpage", "clearpage", "bibitem"}:
                flush()
                if name == "bibitem":
                    pending.append(node)
            elif name in _HEADINGS:
                flush()
                spans = self.spans(argument(node))
                if spans:
                    level = max(2, min(6, _HEADINGS.index(name) + 1 + int(self.chapter)))
                    blocks.append({"type": BlockType.PARAGRAPH_TITLE, "content": spans, "level": level})
            elif name == "caption":
                flush()
                spans = self.spans(argument(node))
                if spans:
                    kind = BlockType.TABLE_CAPTION if in_table else BlockType.TEXT
                    blocks.append({"type": kind, "content": spans})
            elif name == "label":
                if blocks and blocks[-1]["type"] in {BlockType.PARAGRAPH_TITLE, BlockType.TABLE_CAPTION}:
                    if not any(not isinstance(n, str) or n.strip() for n in pending):
                        blocks[-1].setdefault("anchor", source(argument(node)).strip())
            else:
                pending.append(node)
        flush()


def _finish_blocks(blocks: list[dict[str, Any]], macros: MathMacros, extensions: dict[str, Any]) -> None:
    """仅转换最终保留的公式，按源块和块内公式序号保存原式，随后封装表格。"""
    originals = []
    for index, block in enumerate(blocks):
        for slot, item in enumerate(formulas([block])):
            original = item["content"]
            latex, export = macros.normalize(original, item.pop("_tex_pos"), display=item["type"] == BlockType.EQUATION)
            if latex != original:
                item["content"] = latex
                entry = {"page_idx": 0, "block_index": index, "formula_index": slot, "latex": original}
                if export is not None and export != original:
                    # 只有同时展开宏和分离展示结构时，LaTeX 导出才需要第三种表达。
                    entry["display_latex"] = export
                originals.append(entry)
        if block["type"] == BlockType.TABLE:
            block["content"] = table_html(block["content"])
    if originals:
        extensions["docvortex_tex"] = {"originals": originals}


def convert_tex(
    data: bytes, *, extensions: dict[str, Any] | None = None
) -> tuple[list[list[dict[str, Any]]], DocumentProperties, tuple[Diagnostic, ...]]:
    """严格读取完整正文，边界不明确时只保留源码并返回诊断。"""
    walker = SourceWalker(data)
    properties = DocumentProperties(page_count=1, page_count_kind="logical")
    try:
        declarations, start = walker.header()
        properties, title = _metadata(declarations)
        nodes = walker.body(start)
        parser = TexConverter(nodes)
        blocks = []
        if title:
            blocks.append({"type": BlockType.DOC_TITLE, "level": 1, "content": title})
        parser.flow(nodes, blocks)
        blocks.extend(parser.notes)
        macros = MathMacros(walker.preamble, nodes, parser.warn)
        _finish_blocks(blocks, macros, extensions if extensions is not None else {})
        return [blocks], properties, tuple(parser.diagnostics.values())
    except PARSE_ERRORS:
        message = Diagnostic("tex_parse_failed", "Cannot parse TeX structure; the original source was retained.", 0)
        return [[{"type": BlockType.CODE, "content": walker.s, "guess_lang": "latex"}]], properties, (message,)
    except RecursionError as exc:
        raise ResourceLimitError("TeX input is nested too deeply") from exc
