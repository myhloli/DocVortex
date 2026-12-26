"""覆盖单文件 LaTeX 的结构投影、字面回退和外部资源边界。"""

from pathlib import Path

import pytest

from docvortex import extract_metadata, parse, render_artifact
from docvortex.analyzers.native.tex import reader
from docvortex.errors import DocumentError, ResourceLimitError
from docvortex.schema import MiddleJson

_SAMPLE = r"""
\pdfoutput=1
\documentclass[UTF8]{ctexart}
% \title{Ignored}
\newcommand{\custom}[1]{\mathbf{#1}}
\title{物理与 $E=mc^2$}
\author{甲\thanks{备注} \\ 某大学 \and 乙}
\begin{document}
\maketitle
\begin{abstract}摘要\end{abstract}
\section[略]{方法与\textbf{结果}}\label{sec:methods}
能量 $\custom{x} + \frac12$ 和 \(a\)。
第二行。\footnote{保留脚注}
\subsection*{公式}
\[a^2+b^2=c^2\]
\begin{align*}
a&=b\\c&=d
\end{align*}
\end{document}
"""


def test_tex_native_source_and_formula_roundtrip(tmp_path: Path) -> None:
    """路径、无名 bytes 和明确指定后缀应得到同一份结构与公式源码。"""
    data = _SAMPLE.replace("\n", "\r\n").encode("utf-8-sig")
    file = tmp_path / "article.tex"
    file.write_bytes(data)
    parsed = parse(file, keep_model_json=True)
    middle = parsed.middle_json
    assert parsed.diagnostics == ()
    assert middle == parse(data).middle_json == parse(data, file_suffix="tex").middle_json
    assert MiddleJson.from_dict(middle.to_dict()) == middle
    assert middle.metadata.file_suffix == "tex"
    props = middle.metadata.document
    assert props == extract_metadata(data).metadata.document == parsed.model_json.metadata.document
    assert (props.page_count, props.page_count_kind) == (1, "logical")
    assert props.title == "物理与 E=mc^2"
    assert props.authors == ["甲", "乙"]
    assert len(middle.pages) == 1
    title, abstract, section, text, subsection, equation, aligned, note = middle.pages[0].blocks
    assert title.type == "doc_title" and title.content[1].type == "equation_inline"
    assert abstract.content[0].content == "摘要"
    assert section.anchor == "sec:methods" and section.level == 2 and subsection.level == 3
    assert section.content[-1].styles == ["bold"]
    assert [s.content for s in text.content if s.type == "equation_inline"] == [r"\custom{x} + \frac12", "a"]
    assert equation.content == "a^2+b^2=c^2"
    assert aligned.content == "\\begin{align*}\na&=b\\\\c&=d\n\\end{align*}"
    assert note.type == "page_footnote" and note.content[0].content == "保留脚注"
    for target in ("markdown", "latex", "html", "structured_content"):
        rendered = render_artifact(middle, target).content.decode()
        assert "物理与" in rendered and "begin{align*}" in rendered and "保留脚注" in rendered
        if target == "latex":
            assert rendered.count(r"\begin{align*}") == 1


def test_tex_metadata_reader_does_not_parse_body(monkeypatch: pytest.MonkeyPatch) -> None:
    """正文中的宏定义与题名可共存，元数据入口不执行正文转换。"""
    data = rb"""\documentclass{article}
    \newenvironment{custom}{\begin{quote}}{\end{quote}}
    \begin{document}\newcommand{\x}{x}
    \title{Body title}\author{A}\maketitle
    \begin{custom}Sample\end{custom}\end{document}"""
    expected = parse(data, file_suffix="tex").middle_json.metadata.document
    assert expected.title == "Body title"

    def forbidden(*args: object) -> None:
        """禁止元数据读取过程中进入正文解析。"""
        raise AssertionError("unexpected body parsing")

    monkeypatch.setattr(reader.SourceWalker, "body", forbidden)
    assert extract_metadata(data, file_suffix="tex").metadata.document == expected


def test_tex_paragraphs_links_lists_and_verbatim(tmp_path: Path) -> None:
    """按空行切段，保持嵌套编号、标签和原样代码中的特殊符号。"""
    file = tmp_path / "chapter.latex"
    file.write_text(
        r"""\chapter{基础}\section{练习}
第一段% 注释
正文。参见 \href{https://example.org/a}{\emph{例题}}。
"""
        "   \n"
        r"""第二段 \verb*|x $ %|。
\begin{enumerate}
\item 题目
\begin{itemize}\item 答案\end{itemize}
\item 下一题
\end{enumerate}
\begin{lstlisting}[language=Python]
print("{{ $ %")
\end{lstlisting}
\begin{verbatim}
\write18{not a command}
\end{verbatim}""",
        encoding="utf-8",
    )
    middle = parse(file).middle_json
    chapter, section, first, second, items, listing, verbatim = middle.pages[0].blocks
    assert (chapter.level, section.level) == (2, 3)
    assert first.content[0].content == "第一段正文。参见 "
    assert first.content[1].url == "https://example.org/a" and first.content[1].content[0].styles == ["italic"]
    assert second.content[1].type == "code_inline" and second.content[1].content == "x $ %"
    assert items.content[1].type == "list" and items.content[1].content[0].content[0].content == "- 答案"
    assert items.content[-1].content[0].content == "2. 下一题"
    assert listing.content[0].content == 'print("{{ $ %")'
    assert verbatim.content[0].content == r"\write18{not a command}"


def test_tex_tables_keep_structure_math_and_shared_caption() -> None:
    """同一浮动体容纳多张表，转义与号、合并格、公式和共用题注不丢失。"""
    data = rb"""\begin{table*}
    \begin{tabular}{ll}
    \toprule A \& B & $x<y$ \\ \midrule
    \multicolumn{2}{c}{<all>}\\
    \bottomrule
    \end{tabular}
    \begin{tabular}{cc}
    \multirow{2}{*}{Y} & a \\ \cmidrule(lr){2-2}
    & b \\
    \end{tabular}
    \caption{Shared caption}\label{tab:test}
    \end{table*}"""
    doc = parse(data, file_suffix="tex")
    assert not doc.diagnostics
    first, second = doc.middle_json.pages[0].blocks
    assert first.type == second.type == "table"
    assert "A &amp; B" in first.content[0].content and "<eq>x&lt;y</eq>" in first.content[0].content
    assert '<td colspan="2">&lt;all&gt;</td>' in first.content[0].content
    assert '<td rowspan="2">Y</td>' in second.content[0].content
    assert "<tr><td>b</td></tr>" in second.content[0].content
    assert second.content[1].type == "table_caption" and second.content[1].anchor == "tab:test"
    assert render_artifact(doc.middle_json, "markdown").content.count(b"Shared caption") == 1


@pytest.mark.parametrize(
    ("environment", "arguments"),
    [("tabular", "[b]{l|cr}"), ("tabular*", r"{\linewidth}[t]{l|cr}"), ("tabular*", r"{\linewidth}{l|cr}")],
)
def test_tex_table_alignment_does_not_enter_first_cell(environment: str, arguments: str) -> None:
    """可选对齐、总宽度和列定义属于排版，首格为空时也不能写成表格数据。"""
    data = rf"\begin{{{environment}}}{arguments}& Top1 Acc. & FLOPS \\ A & 77.8 & 11B \end{{{environment}}}"
    doc = parse(data.encode(), file_suffix="tex")
    [table] = doc.middle_json.pages[0].blocks
    assert not doc.diagnostics
    assert "<tr><td></td><td>Top1 Acc.</td><td>FLOPS</td></tr>" in table.content[0].content


def test_tex_unknown_commands_and_external_references_are_inert(tmp_path: Path) -> None:
    """路径输入也不展开文件引用和未知宏，不把未读取的插图伪装成素材。"""
    (tmp_path / "part.tex").write_text("PRIVATE", encoding="utf-8")
    path = tmp_path / "main.tex"
    path.write_text(
        r"""\input{part}\include{missing}\custom{raw}{data}
\href{javascript:alert(1)}{visible}
\begin{figure}
  \includegraphics{one.png}
  \includegraphics[width=2cm]{two.png}
  \caption{Both pictures}
\end{figure}""",
        encoding="utf-8",
    )
    result = parse(path)
    text = render_artifact(result.middle_json, "markdown").content.decode()
    assert "PRIVATE" not in text and "javascript" not in text and "visible" in text
    assert r"\input{part}" in text and r"\custom{raw}{data}" in text
    assert "one.png" in text and "two.png" in text and text.count("Both pictures") == 1
    assert not result.assets
    assert {d.code for d in result.diagnostics} == {"tex_external_reference", "tex_source_preserved"}


@pytest.mark.parametrize("source", [r"\section{unclosed", r"before $x+1", r"\begin{align}a=b\end{equation}", r"\verb"])
def test_tex_malformed_source_stays_verbatim(source: str) -> None:
    """无法确定结束边界时保留完整源码并明确返回诊断。"""
    result = parse(source.encode(), file_suffix="tex")
    assert result.diagnostics[0].code == "tex_parse_failed"
    assert result.middle_json.pages[0].blocks[0].content[0].content == source


def test_tex_ambiguous_table_preserves_source_and_surroundings() -> None:
    """无法可靠映射的表格在原位保留，后文继续解析。"""
    table = r"\begin{tabular}{cc}A&B\\C\end{tabular}"
    result = parse(("Before" + table + "After").encode(), file_suffix="tex")
    first, fallback, last = result.middle_json.pages[0].blocks
    assert first.content[0].content == "Before" and last.content[0].content == "After"
    assert fallback.type == "code" and fallback.content[0].content == table
    assert result.diagnostics[0].code == "tex_table_preserved"


def test_tex_unknown_optional_group_is_local_to_macro() -> None:
    """保留未知命令的参数分隔，数学半开区间和其他段落仍独立读取。"""
    raw = rb"\custom[September 2, 2026]{1}{Introduction} within $\left[0,1\right)$"
    result = parse(raw, file_suffix="tex")
    cmd, text, math = result.middle_json.pages[0].blocks[0].content
    assert cmd.type == "code_inline" and cmd.content == r"\custom[September 2, 2026]{1}{Introduction}"
    assert text.content == " within "
    assert math.type == "equation_inline" and math.content == r"\left[0,1\right)"


def test_tex_rejects_invalid_or_excessive_sources(monkeypatch: pytest.MonkeyPatch) -> None:
    """显式后缀仍执行解码、字节和节点预算检查。"""
    for data in (b"\xff\xfe", b"\0"):
        with pytest.raises(DocumentError, match="TeX input"):
            parse(data, file_suffix="tex")
    monkeypatch.setattr(reader, "MAX_NODES", 4)
    with pytest.raises(ResourceLimitError):
        parse(rb"abc $a$ $b$ $c$", file_suffix="tex")
    monkeypatch.setattr(reader, "MAX_SOURCE_BYTES", 32)
    with pytest.raises(ResourceLimitError):
        extract_metadata(b"a" * 33, file_suffix="tex")
