"""有界读取 UTF-8 TeX 源码，交由 LatexWalker 划分声明和正文。"""

from __future__ import annotations

from typing import Any

from pylatexenc.latexwalker import (
    LatexCharsNode,
    LatexWalker,
    LatexWalkerEndOfStream,
    LatexWalkerError,
    get_default_latex_context_db,
)
from pylatexenc.macrospec import EnvironmentSpec, MacroSpec, MacroStandardArgsParser, ParsedVerbatimArgs, VerbatimArgsParser

from ....errors import DocumentError, ResourceLimitError

MAX_SOURCE_BYTES = 8 * 1024 * 1024
MAX_NODES = 300_000
# pylatexenc 2.x 在只有反斜线命令、没有 verb 分隔符时可能抛出 IndexError。
PARSE_ERRORS = (LatexWalkerError, IndexError)


class _VerbParser(VerbatimArgsParser):
    """有星号的 verb 也按实际分隔符读取，避免吃掉后续正文。"""

    def parse_args(self, w, pos, parsing_state=None):
        """跳过显示空格用的星号，其余逻辑交给内置逐字读取器。"""
        return super().parse_args(w, pos + int(w.s.startswith("*", pos)), parsing_state)


class _CodeParser(MacroStandardArgsParser):
    """逐字代码环境的内容不参与 TeX 语法分析。"""

    def __init__(self, name: str) -> None:
        """让内置参数解析器处理选项和 minted 的语言参数。"""
        super().__init__("[{" if name == "minted" else "[", optional_arg_no_space=True)
        self.terminator = r"\end{" + name + "}"

    def parse_args(self, w, pos, parsing_state=None):
        """沿用 VerbatimArgsParser 的字面结束标记契约，交还结束标记给外层读取。"""
        _, start, length = super().parse_args(w, pos, parsing_state)
        body = start + length
        end = w.s.find(self.terminator, body)
        if end == -1:
            raise LatexWalkerError("Unterminated TeX code block")
        node = w.make_node(LatexCharsNode, parsing_state=parsing_state, pos=body, len=end - body, chars=w.s[body:end])
        return ParsedVerbatimArgs(node), pos, end - pos


class _CmidruleParser(MacroStandardArgsParser):
    """booktabs 的跨列横线允许同时给出线宽和两端裁短方式。"""

    def parse_args(self, w, pos, parsing_state=None):
        """由 LatexWalker 读取可选括号组，避免将排版参数混入下一格。"""
        width = w.get_latex_maybe_optional_arg(pos, parsing_state=parsing_state)
        if width:
            pos = width[1] + width[2]
        if w.s.startswith("(", pos):
            _, start, length = w.get_latex_braced_group(pos, brace_type="(", parsing_state=parsing_state)
            pos = start + length
        return super().parse_args(w, pos, parsing_state)


_CONTEXT = get_default_latex_context_db()
_CONTEXT.add_context_category(
    "docvortex",
    prepend=True,
    macros=[
        MacroSpec("verb", _VerbParser("verb-macro")),
        MacroSpec("title", "[{"),
        MacroSpec("author", "[{"),
        MacroSpec("thanks", "{"),
        MacroSpec("footnotemark", "["),
        MacroSpec("paragraph", "*[{"),
        MacroSpec("caption", "*[{"),
        MacroSpec("href", "[{{"),
        MacroSpec("includepdf", "[{"),
        MacroSpec("index", "{"),
        MacroSpec("bibitem", "[{"),
        MacroSpec("bibliographystyle", "{"),
        MacroSpec("multicolumn", "{{{"),
        MacroSpec("multirow", "{{{"),
        MacroSpec("cline", "{"),
        MacroSpec("cmidrule", _CmidruleParser("{")),
        MacroSpec("rule", "[{{"),
        MacroSpec("specialrule", "{{{"),
        MacroSpec("shortstack", "[{"),
        MacroSpec("textsuperscript", "{"),
        MacroSpec("textsubscript", "{"),
        MacroSpec("DeclarePairedDelimiter", "{{{"),
    ],
    environments=[
        *(EnvironmentSpec(name, _CodeParser(name)) for name in ("lstlisting", "minted", "Verbatim", "verbatim*")),
        EnvironmentSpec("minipage", "[[[{"),
        EnvironmentSpec("subfigure", "[{"),
        # pylatexenc 2.x 的默认定义会把可选的垂直对齐参数误读成列定义。
        EnvironmentSpec("tabular", "[{"),
        EnvironmentSpec("tabular*", "{[{"),
        EnvironmentSpec("thebibliography", "{"),
    ],
)
# 仅导言区需要区分开关声明、完整的条件参数和真正的条件起点，正文仍逐字保留这些构造。
_PREAMBLE_CONTEXT = _CONTEXT.filter_context()
_PREAMBLE_CONTEXT.add_context_category(
    "preamble",
    prepend=True,
    macros=[MacroSpec("newif", "{"), MacroSpec("ifthenelse", "{{{"), MacroSpec("DeclareMathAlphabet", "{{{{{")],
)


class SourceWalker(LatexWalker):
    """不执行宏、不解析外部文件，限制密集命令生成的节点总数。"""

    def __init__(self, data: bytes) -> None:
        """严格解码单份源文件，换行格式统一为 LF。"""
        if len(data) > MAX_SOURCE_BYTES:
            raise ResourceLimitError("TeX source exceeds 8 MiB")
        try:
            source = data.decode("utf-8-sig")
        except UnicodeDecodeError as exc:
            raise DocumentError("open_failed", "TeX input must be UTF-8") from exc
        if "\x00" in source:
            raise DocumentError("open_failed", "TeX input contains null bytes")
        self.node_count = 0
        self.preamble: list[Any] = []
        super().__init__(source.replace("\r\n", "\n").replace("\r", "\n"), latex_context=_CONTEXT, tolerant_parsing=False)

    def make_node(self, node_class, **kwargs):
        """在分配节点时计数，避免完整语法树构造完才检查资源。"""
        self.node_count += 1
        if self.node_count > MAX_NODES:
            raise ResourceLimitError("TeX input contains too many nodes")
        return super().make_node(node_class, **kwargs)

    def header(self) -> tuple[list[Any], int | None]:
        """仅访问导言区和正文开头的声明，正文解析按 document 起点独立进行。"""
        declarations = []
        body_start = None
        in_preamble = False
        preamble_state = self.make_parsing_state(latex_context=_PREAMBLE_CONTEXT)
        pos = 0
        while pos < len(self.s):
            try:
                token = self.get_token(pos)
            except LatexWalkerEndOfStream:
                break
            pos = token.pos + token.len
            if token.tok == "comment" or (token.tok == "char" and token.arg.isspace()):
                continue
            if token.tok == "begin_environment" and token.arg == "document":
                body_start = pos
                in_preamble = False
                continue
            if token.tok == "macro":
                if token.arg in {"documentclass", "pdfoutput"}:
                    in_preamble = True
                if token.arg in {"title", "author", "date", "keywords"}:
                    nodes, _, size = self.get_latex_nodes(pos=token.pos, read_max_nodes=1)
                    declarations.extend(nodes)
                    pos = token.pos + size
                    continue
                if token.arg in {"section", "chapter", "maketitle"}:
                    break
            if not in_preamble and token.tok not in {"macro", "brace_open"}:
                break
            # 导言区的自定义宏可能分别定义环境开头和结尾，无须展开宏体。
            if token.tok in {"macro", "brace_open"}:
                try:
                    nodes, _, size = self.get_latex_nodes(
                        pos=token.pos, read_max_nodes=1, parsing_state=preamble_state if in_preamble else None
                    )
                    if body_start is None:
                        self.preamble.extend(nodes)
                    pos = token.pos + size
                except PARSE_ERRORS:
                    if not in_preamble:
                        break
        if body_start is None:
            # 独立片段的开头也属于正文，不能把同一份声明注册两次。
            self.preamble.clear()
        return declarations, body_start

    def body(self, start: int | None) -> list[Any]:
        """文档正文读到匹配的结束标记，独立章节片段则读取全部输入。"""
        nodes, _, size = self.get_latex_nodes(pos=start or 0, stop_upon_end_environment="document" if start else None)
        if start is None and size < len(self.s) and self.s[size:].strip():
            raise LatexWalkerError("Incomplete TeX input")
        return nodes
