"""覆盖单文件 LaTeX 的结构投影、字面回退和外部资源边界。"""

import json
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile

import pytest
from lxml import etree

from docvortex import extract_metadata, load_bundle, parse, postprocess_document, render_artifact
from docvortex.analyzers.native.tex import math, reader
from docvortex.errors import DocumentError, ResourceLimitError
from docvortex.schema import MiddleJson, ModelJson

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
    assert [s.content for s in text.content if s.type == "equation_inline"] == [r"\mathbf{x} + \frac12", "a"]
    assert (
        middle.extensions
        == parsed.model_json.extensions
        == {
            "docvortex_tex": {
                "originals": [{"page_idx": 0, "block_index": text.index, "formula_index": 0, "latex": r"\custom{x} + \frac12"}]
            }
        }
    )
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


@pytest.mark.parametrize("keep_model", [False, True])
def test_tex_originals_survive_projection_and_reload(tmp_path: Path, keep_model: bool) -> None:
    """同形公式须区分来源，同一实例的表格归组、补号、重载不会让原式错位。"""
    data = rb"""\documentclass{article}
\newcommand{\vx}{\mathrm{x}}
\newcommand{\valueX}[1]{\mathrm{#1}}
\title{Title $\vx$}
\begin{document}
\maketitle
\section{Section \ensuremath{\valueX{x}}}
\begin{enumerate}
\item $\vx$, $\mathrm{x}$, \href{https://example.org}{\emph{$\valueX{x}$}}.
\begin{itemize}\item $\vx$\end{itemize}
\end{enumerate}
\begin{table}\caption{Before $\vx$}
\begin{tabular}{ll}$\valueX{x}$ & $\mathrm{x}$ and $\vx$\end{tabular}\end{table}
Text\footnote{See $\valueX{x}$.}
\[\vx_i\]
\begin{equation}\valueX{x}\end{equation}
\end{document}"""
    file = tmp_path / "sample.latex"
    file.write_bytes(data)
    result = parse(file, keep_model_json=keep_model)
    middle = result.middle_json
    assert result.diagnostics == ()
    assert extract_metadata(file).metadata.document == middle.metadata.document
    assert middle == parse(data, file_suffix="tex").middle_json
    title, heading, items, table, _, display, equation, note = middle.pages[0].blocks
    assert title.content[-1].content == heading.content[-1].content == note.content[1].content == r"\mathrm{x}"
    assert items.content[0].content[0].content == "1. "
    assert items.content[0].content[1].content == r"\mathrm{x}"
    caption, body = table.content
    assert caption.content[-1].content == r"\mathrm{x}"
    assert body.content.count(r"<eq>\mathrm{x}</eq>") == 3
    assert display.content == r"\mathrm{x}_i"
    assert equation.content == r"\begin{equation}\mathrm{x}\end{equation}"
    records = middle.extensions["docvortex_tex"]["originals"]
    assert [(r["page_idx"], r["block_index"], r["formula_index"], r["latex"]) for r in records] == [
        (0, title.index, 0, r"\vx"),
        (0, heading.index, 0, r"\valueX{x}"),
        (0, items.index, 0, r"\vx"),
        (0, items.index, 2, r"\valueX{x}"),
        (0, items.index, 3, r"\vx"),
        (0, caption.index, 0, r"\vx"),
        (0, body.index, 0, r"\valueX{x}"),
        (0, body.index, 2, r"\vx"),
        (0, display.index, 0, r"\vx_i"),
        (0, equation.index, 0, r"\begin{equation}\valueX{x}\end{equation}"),
        (0, note.index, 0, r"\valueX{x}"),
    ]
    result.save_bundle(tmp_path / "bundle")
    file.unlink()
    restored = load_bundle(tmp_path / "bundle")
    assert restored.middle_json == MiddleJson.from_dict(middle.to_dict()) == middle
    assert (restored.model_json is not None) == keep_model
    if keep_model:
        model = ModelJson.from_dict(restored.model_json.to_dict())
        assert model.extensions == middle.extensions
        assert postprocess_document(model).middle_json == middle
    assert b"\\vx" not in render_artifact(restored.middle_json, "markdown").content


def test_tex_math_conflicts_cycles_and_unknown_calls_are_local(tmp_path: Path) -> None:
    """递归与冲突各报告一次；未知命令、不完整调用和其他公式保留各自处理结果。"""
    source = rb"""\documentclass{article}
\newcommand{\cycleA}{\cycleB}
\newcommand{\cycleB}{\cycleA}
\newcommand{\vx}{\mathbf{x}}
\newcommand{\pair}[2]{(#1,#2)}
\title{$\cycleB$}
\begin{document}
$\vx$ $\cycleA+\vx$ $\pair{x}$ $\unknown+\vx$ $\foo$
\newcommand{\foo}{a}
$\foo$ \renewcommand{\foo}{b} $\foo$ $\foo+\vx$ $\vx$
\end{document}"""
    result = parse(source, file_suffix="tex")
    title, text = result.middle_json.pages[0].blocks
    assert title.content[0].content == r"\cycleB"
    assert [s.content for s in text.content if s.type == "equation_inline"] == [
        r"\mathbf{x}",
        r"\cycleA+\vx",
        r"\pair{x}",
        r"\unknown+\vx",
        r"\foo",
        "a",
        r"\foo",
        r"\foo+\vx",
        r"\mathbf{x}",
    ]
    assert [d.code for d in result.diagnostics] == ["tex_math_recursive", "tex_math_conflict"]
    result.save_bundle(tmp_path / "bundle")
    assert load_bundle(tmp_path / "bundle").diagnostics == result.diagnostics
    assert parse(rb"$\vx$", file_suffix="tex").middle_json.extensions == {}


@pytest.mark.parametrize("change", [r"\renewcommand{\vx}{y}", r"\def\vx{y}", r"\let\vx\vy"])
def test_tex_nested_rebinding_preserves_affected_formulas(change: str) -> None:
    """其他宏体中的重绑定可能使旧定义失效，不能继续展开受影响的公式。"""
    source = (
        r"\documentclass{article}\newcommand{\vx}{x}\newcommand{\vy}{y}"
        r"\newcommand{\switchX}{" + change + r"}\switchX"
        r"\begin{document}$\vx+\vy$ $\vx$ $\vy$\end{document}"
    )
    result = parse(source.encode(), file_suffix="tex")
    spans = result.middle_json.pages[0].blocks[0].content
    assert [s.content for s in spans if s.type == "equation_inline"] == [r"\vx+\vy", r"\vx", "y"]
    assert [d.code for d in result.diagnostics] == ["tex_math_conflict"]


def test_tex_math_declarations_and_nested_arguments() -> None:
    """验证同文件算子、无参别名、固定参数、嵌套调用及控制词边界。"""
    raw = rb"""\documentclass{article}
\DeclareMathOperator{\rankX}{rank}
\newcommand{\aX}{\alpha}
\def\setB{\mathcal{B}}
\begin{document}
\newcommand{\jac}[2]{\frac{\partial #1}{\partial #2}}
\newcommand{\V}[1]{\mathbf{#1}}
$\rankX(\setB)$ $\jac{\V{x}_{i}}{\theta}$ $\aX t$ $\V{\V{y}}$
\end{document}"""
    result = parse(raw, file_suffix="tex")
    assert not result.diagnostics
    assert [s.content for s in result.middle_json.pages[0].blocks[0].content if s.type == "equation_inline"] == [
        r"\operatorname{rank}(\mathcal{B})",
        r"\frac{\partial \mathbf{x}_{i}}{\partial \theta}",
        r"\alpha t",
        r"\mathbf{\mathbf{y}}",
    ]


def test_tex_math_does_not_expand_unsupported_constructs(tmp_path: Path) -> None:
    """有默认参数、动态定义、外部文件或源码片段时不得猜测含义或读取文件。"""
    (tmp_path / "defs.tex").write_text(r"\newcommand{\missing}{PRIVATE}")
    file = tmp_path / "source.tex"
    file.write_bytes(rb"""\documentclass{article}
\input{defs}
\newcommand{\readit}{\input{defs}}
\newcommand{\optional}[1][x]{\mathbf{#1}}
\newcommand{\op}{\csname missing\endcsname}
\newcommand{\vx}{x}
\begin{document}
$\missing$ $\readit$ $\optional$ $\op$ \verb|$\vx$| \texttt{$\vx$}
\begin{verbatim}$\vx$\end{verbatim}
\begin{tabular}{ll}$\vx$ & y\\z\end{tabular}
\end{document}""")
    result = parse(file)
    assert result.middle_json.extensions == {}
    assert [d.code for d in result.diagnostics] == ["tex_table_preserved"]
    md = render_artifact(result.middle_json, "markdown").content.decode()
    assert "PRIVATE" not in md and md.count(r"\vx") == 4
    assert all(s in md for s in (r"$\missing$", r"$\readit$", r"$\optional$", r"$\op$"))


def test_tex_math_limits_keep_whole_formula_and_continue(monkeypatch: pytest.MonkeyPatch) -> None:
    """放大和深度超限时不提交任何局部替换，后面的短公式仍能正常转换。"""
    monkeypatch.setattr(math, "_MAX_FORMULA", 70)
    monkeypatch.setattr(math, "_MAX_DEPTH", 2)
    raw = rb"""\newcommand{\dup}[1]{#1#1#1#1#1#1#1#1}
\newcommand{\A}{\B}\newcommand{\B}{\C}\newcommand{\C}{z}
$\C+\dup{0123456789}$ $\A$ $\C$"""
    result = parse(raw, file_suffix="tex")
    assert [d.code for d in result.diagnostics] == ["tex_math_limit"]
    assert [s.content for s in result.middle_json.pages[0].blocks[0].content if s.type == "equation_inline"] == [
        r"\C+\dup{0123456789}",
        r"\A",
        "z",
    ]
    assert len(result.middle_json.extensions["docvortex_tex"]["originals"]) == 1


def test_tex_expansion_budgets_are_local(monkeypatch: pytest.MonkeyPatch) -> None:
    """单式调用次数和整份文档的工作量分别受限，下一份文档使用全新预算。"""
    monkeypatch.setattr(math, "_MAX_CALLS", 2)
    source = rb"\newcommand{\vx}{x}"
    result = parse(source + rb"$\vx+\vx$ $\vx$", file_suffix="tex")
    assert [d.code for d in result.diagnostics] == ["tex_math_limit"]
    assert [s.content for s in result.middle_json.pages[0].blocks[0].content if s.type == "equation_inline"] == [
        r"\vx+\vx",
        "x",
    ]
    monkeypatch.setattr(math, "_MAX_WORK", 4)
    result = parse(source + rb"$\vx$ $\vx$ $\vx$ $y$", file_suffix="tex")
    assert [d.code for d in result.diagnostics] == ["tex_math_limit"]
    assert [s.content for s in result.middle_json.pages[0].blocks[0].content if s.type == "equation_inline"] == [
        "x",
        r"\vx",
        r"\vx",
        "y",
    ]
    fresh = parse(rb"\newcommand{\vx}{z}$\vx$", file_suffix="tex")
    assert not fresh.diagnostics
    assert fresh.middle_json.pages[0].blocks[0].content[0].content == "z"


def _math_document(declarations: str, original: str) -> bytes:
    """构造只含一条行内公式的独立文档，隔离不同包与宏定义。"""
    return (r"\documentclass{article}" + declarations + r"\begin{document}$" + original + r"$\end{document}").encode()


def test_tex_math_is_independent_of_renderer_registration(monkeypatch: pytest.MonkeyPatch) -> None:
    """先前的导出器是否向共享库注册 arg 不应影响当前文档的公式与原式记录。"""
    raw = _math_document(r"\newcommand{\vx}{\mathrm{x}}", r"\arg\min_i \vx_i")
    without_arg = tuple(name for name in math.commands.FUNCTIONS if name != r"\arg")
    monkeypatch.setattr(math.commands, "FUNCTIONS", without_arg)
    first = parse(raw, file_suffix="tex").middle_json
    assert first.pages[0].blocks[0].content[0].content == r"\arg\min_i \mathrm{x}_i"
    monkeypatch.setattr(math.commands, "FUNCTIONS", (*without_arg, r"\arg"))
    assert parse(raw, file_suffix="tex").middle_json == first


def test_tex_portable_math_reloads_for_all_exports() -> None:
    """仅凭重载的 Middle 导出七种格式，核对公式正文、可编辑分数和 PDF 回退状态。"""
    original = r"\dv{f}{x}+\vx"
    source = _math_document(r"\usepackage{physics}\newcommand{\vx}{\mathbf{x}}", original)
    middle = MiddleJson.from_dict(parse(source, file_suffix="tex").to_dict())
    expected = r"\frac{\mathrm{d}f}{\mathrm{d}x}+\mathbf{x}"
    for target in ("markdown", "html", "latex"):
        text = render_artifact(middle, target).content.decode()
        assert expected in text and original not in text
    structured = json.loads(render_artifact(middle, "structured_content").content)
    assert structured["pages"][0]["blocks"][0]["content"] == f"${expected}$"
    assert structured["extensions"]["docvortex_tex"]["originals"][0]["latex"] == original
    for target, part, tag in (("docx", "word/document.xml", "f"), ("epub", "EPUB/text/content.xhtml", "mfrac")):
        with ZipFile(BytesIO(render_artifact(middle, target).content)) as archive:
            root = etree.fromstring(archive.read(part), parser=etree.XMLParser(resolve_entities=False, no_network=True))
        (fraction,) = root.findall(f".//{{*}}{tag}")
        assert "".join(fraction.itertext()) == "dfdx"
    pdf = render_artifact(middle, "pdf")
    assert pdf.content.startswith(b"%PDF") and not pdf.diagnostics


@pytest.mark.parametrize(
    ("declarations", "original", "expected"),
    [
        (r"\usepackage{bm}", r"p_{\bm{z}}(\bm{z})", r"p_{\boldsymbol{z}}(\boldsymbol{z})"),
        (r"\usepackage{physics}", r"\dv{f}{x}", r"\frac{\mathrm{d}f}{\mathrm{d}x}"),
        (r"\usepackage{amsmath, physics}", r"\pdv{f}{t}", r"\frac{\partial f}{\partial t}"),
        (r"\usepackage{physics}", r"\norm{x}+\abs{y}", r"\left\lVert x\right\rVert+\left|y\right|"),
        (r"\usepackage{mathtools}\newcommand{\defeq}{\coloneqq}", r"a\defeq b", "a:=b"),
        (
            r"\usepackage{mathtools}\DeclarePairedDelimiter\floor{\lfloor}{\rfloor}",
            r"\floor{T \cdot n}",
            r"\lfloor T \cdot n\rfloor",
        ),
        (r"\newcommand{\bx}{\mathbf{x}}", r"\hat\bx_i", r"\hat{\mathbf{x}}_i"),
        (r"\newcommand{\bx}{\mathbf{x}}", "a+% note\n\\hat\\bx_i", "a+% note\n\\hat{\\mathbf{x}}_i"),
        (r"\newcommand{\vxhat}{\widehat\mathrm{x}}", r"\vxhat", r"\widehat{\mathrm{x}}"),
        (r"\DeclareMathOperator*{\argMaxX}{argmax}", r"\argMaxX_{t}", r"\operatorname*{argmax}_{t}"),
        (r"\def\*#1{\mathbf{#1}}", r"\*{83.28}", r"\mathbf{83.28}"),
        (r"\def\Pair#1#2{(#1,#2)}", r"\Pair{x_{1}}{y}", r"(x_{1},y)"),
        (
            r"\newcommand{\ket}[1]{\ensuremath{\left\vert #1\right\rangle}}",
            r"\ket{\psi_k}",
            r"\left\vert \psi_k\right\rangle",
        ),
        (r"\newcommand{\vx}{\mathbf{x}}", r"\sqrt[2]{\frac{1}{\vx}}", r"\sqrt[2]{\frac{1}{\mathbf{x}}}"),
        (r"\newcommand{\Z}{{\mathbb Z}}", r"\Z^2", r"{\mathbb{Z}}^2"),
        (r"\newcommand{\F}{{\cal F}}", r"\sup_{x\in\F}\qquad x", r"\sup_{x\in{\cal F}}\qquad x"),
        (r"\newcommand{\sun}{{\rm M}_{\odot}}", r"2\sun", r"2{\rm M}_{\odot}"),
        (r"\newcommand{\ov}[1]{\overline{#1}}", r"\ov a+\ov{\ov b}", r"\overline{a}+\overline{\overline{b}}"),
        (r"\usepackage{bm}", r"\bm\alpha_i+\bm x", r"\boldsymbol{\alpha}_i+\boldsymbol{x}"),
        (r"\newcommand{\dom}{\textup{dom}}", r"\dom(F)", r"\textup{dom}(F)"),
        (r"\newcommand{\family}[1]{\mathcal #1}", r"\family{X}", r"\mathcal{X}"),
        (r"\newcommand{\bs}{\boldsymbol}", r"\bs{\alpha+x}", r"\boldsymbol{\alpha+x}"),
        (r"\newcommand{\bs}{\boldsymbol}", r"\bs\alpha", r"\boldsymbol{\alpha}"),
        (r"\newcommand{\X}{\mathbf{x}}", r"\overset{!}{\X}", r"\overset{!}{\mathbf{x}}"),
        (r"\DeclareMathOperator{\GC}{\mathsf{GC}}", r"\GC(X)", r"\operatorname{\mathsf{GC}}(X)"),
        (r"\newcommand{\trX}{\operatorname{tr}}", r"\trX A", r"\operatorname{tr}A"),
        (r"\renewcommand{\d}{\mathrm{d}}", r"\int f(x)\d x", r"\int f(x)\mathrm{d}x"),
        (r"\def\bX{\mathbf X}\def\bX{\mathbf X}", r"\bX_i", r"\mathbf{X}_i"),
        (r"\usepackage{bm}\usepackage{bm}", r"\bm{q}", r"\boldsymbol{q}"),
        (r"\usepackage{bbm}", r"\mathbbm{E}(X)", r"\mathbb{E}(X)"),
        (r"\usepackage{dsfont}", r"\mathds P", r"\mathbb{P}"),
        (r"\DeclareMathAlphabet{\altcal}{OMS}{cmsy}{m}{n}", r"\altcal{A}", r"\mathcal{A}"),
        (r"\newcommand{\refl}{\textsc{Refl}}", r"\refl(W)", r"\text{Refl}(W)"),
        (r"\newcommand{\vX}{\mathbf{x}}", r"\vX\xrightarrow{f}Y", r"\mathbf{x}\xrightarrow{f}Y"),
        (
            r"\DeclareMathAlphabet{\mathbf}{OT1}{cmr}{b}{n}\newcommand{\cat}[1]{\mathbf{#1}}",
            r"\cat{FinSet}_\ast",
            r"\mathbf{FinSet}_\ast",
        ),
        (
            r"\usepackage{stmaryrd}\newcommand{\jump}[1]{\left\llbracket #1\right\rrbracket}",
            r"\jump{x}",
            r"\left\llbracket x\right\rrbracket",
        ),
        (r"\newcommand{\Id}{I}", r"\det\bigl(\Id\bigr)", r"\det\bigl(I\bigr)"),
        ("", r"y=1\mbox{ if }x>0", r"y=1\text{ if }x>0"),
        (r"\newcommand{\gev}{\,\mbox{GeV}}", r"10\gev", r"10\,\text{GeV}"),
    ],
)
def test_tex_portable_math_templates(declarations: str, original: str, expected: str) -> None:
    """常见包、重音和算子只有在本文件明确定义时才读作相应数学对象。"""
    result = parse(_math_document(declarations, original), file_suffix="tex")
    assert not result.diagnostics
    assert result.middle_json.pages[0].blocks[0].content[0].content == expected
    assert result.middle_json.extensions["docvortex_tex"]["originals"][0]["latex"] == original
    assert render_artifact(result.middle_json, "markdown").content.decode().strip() == "$" + expected + "$"


@pytest.mark.parametrize(
    ("declarations", "original"),
    [
        ("", r"\bm{x}+\dv{f}{t}"),
        (r"\usepackage[italicdiff]{physics}", r"\dv{f}{t}"),
        (r"\usepackage{physics}", r"\dv[3]{f}{t}"),
        (r"\usepackage{physics}", r"\dv{x}y"),
        (r"\usepackage{physics}", r"\pdv{x}t"),
        (r"\usepackage{physics}", r"\pdv{f}{t}{x}"),
        (r"\usepackage{physics}", r"\abs*{x}"),
        (r"\usepackage{physics}", r"\norm{x}+\dv{f}{x}(y)"),
        (r"\usepackage[opt]{mathtools}\DeclarePairedDelimiter\floor{\lfloor}{\rfloor}", r"\floor{x}"),
        (r"\def\Pair#1,#2{(#1,#2)}", r"\Pair{x},{y}"),
        (r"\def\Pair#2{#2}", r"\Pair{x}"),
        (r"\def{\vx}{x}", r"\vx"),
        (r"\def\vx{a+b}", r"\hat\vx"),
        (r"\newcommand{\bx}{\mathbf{x}}", "\\hat% note\n\\bx_i"),
        (r"\newcommand{\bx}{\mathbf{x}}", "\\bx+\\tilde% note\n{\\bx}"),
        (r"\def\vx{a+b}", "\\hat% note\n% more\n\\vx"),
        (r"\newcommand{\vx}{\mathbf{x}}", r"\frac\vx2"),
        (r"\newcommand{\vx}{\mathbf{x}}", r"\frac{1}\vx"),
        (r"\newcommand{\vx}{\mathbf{x}}", r"\sqrt\vx"),
        (r"\newcommand{\opX}{rank}", r"\operatorname\opX_{i}"),
        (r"\newcommand{\opX}{rank}", r"\operatorname*\opX_{i}"),
        (r"\newcommand{\vx}{\mathbf{x}}\newcommand{\hatX}[1]{\hat#1}", r"\hatX{\vx}"),
        (r"\newcommand{\vx}{x}", r"\mathrm {y}\\vx"),
        (r"\newcommand{\vx}{^^5cinput}", r"\vx"),
        (r"\newcommand{\vx}{x}", r"\verb|\vx|"),
        (r"\newcommand{\vx}{x}", r"\text{\vx}"),
        (r"\newcommand{\family}[1]{\mathcal #1}", r"\family{AB}"),
        (r"\newcommand{\vx}{x}", r"\textup{\vx}"),
        (r"\newcommand{\ov}[1]{\overline{#1}}", r"\ov\frac{1}{2}"),
        ("", r"\mbox{$x$}"),
        ("", r"\mbox{safe}+\notDeclared"),
        (r"\newcommand{\bs}{\boldsymbol}", r"\bs\frac{x}{y}"),
        (r"\newcommand{\Re}{\mathop{\rm Re}\nolimits}", r"\Re(z)"),
        (r"\renewcommand{\ker}{\mathop{\mathrm{Ker}}}", r"\ker \exp_a"),
        (r"\DeclareMathAlphabet{\altcal}{OMS}{unknown}{m}{n}", r"\altcal{A}"),
        (r"\usepackage{stmaryrd}", r"\left\llbracket x\right\rrbracket"),
        ("", r"\textsc{\unresolved}"),
        (r"\DeclareMathOperator*{\argmax}{arg\,max}", r"\argmax\limits_a Q_a"),
        (r"\DeclareMathOperator*{\argmax}{arg\,max}", "\\argmax% note\n\\limits_a Q_a"),
        (r"\usepackage{dsfont}", r"\mathds{1}"),
        (r"\usepackage{bbm}", r"\mathbbm{ABC}"),
        (r"\def\bX{x}\def\bX{y}", r"\bX"),
        (r"\iffalse\newcommand{\vx}{x}\fi", r"\vx"),
        (r"\newcommand{\vx}{\input{secrets}}", r"\vx"),
    ],
)
def test_tex_uncertain_math_is_not_rewritten(declarations: str, original: str) -> None:
    """未知命令、可选参数、动态定义和非数学内容不能触发局部猜测。"""
    result = parse(_math_document(declarations, original), file_suffix="tex")
    assert result.middle_json.pages[0].blocks[0].content[0].content == original
    assert not result.middle_json.extensions


def test_tex_package_and_nested_redefinitions_are_ambiguous() -> None:
    """跨包同名、局部覆盖与别名重绑定均不能沿用早先的宏含义。"""
    data = rb"""\documentclass{article}
\usepackage{physics}\usepackage{siunitx}
\newcommand{\vx}{x}
\newcommand{\vy}{y}
\begin{document}
$\qty{1}{\metre}$ $\qty(a)$ {\renewcommand{\vx}{z}$\vx$}
\let\vy\vx $\vy$
\end{document}"""
    result = parse(data, file_suffix="tex")
    block = result.middle_json.pages[0].blocks[0]
    assert [s.content for s in block.content if s.type == "equation_inline"] == [
        r"\qty{1}{\metre}",
        r"\qty(a)",
        r"\vx",
        r"\vy",
    ]
    assert not result.middle_json.extensions
    assert [d.code for d in result.diagnostics].count("tex_math_conflict") == 1


@pytest.mark.parametrize(
    ("source", "portable", "exported"),
    [
        (
            r"\begin{equation}\label{eq:example} A = \pi r^2\end{equation}",
            r"\begin{equation}  A = \pi r^2\end{equation}",
            r"\begin{equation}\label{eq:example} A = \pi r^2\end{equation}",
        ),
        (
            r"\begin{align}a &= \vx\\b &= \alpha\label{eq:b_2}x\end{align}",
            r"\begin{align}a &= \mathbf{x}\\b &= \alpha x\end{align}",
            r"\begin{align}a &= \mathbf{x}\\b &= \alpha\label{eq:b_2}x\end{align}",
        ),
        (
            r"\begin{eqnarray*}x&=&a+b\\y&=&c\end{eqnarray*}",
            r"\begin{array}{rcl}x&=&a+b\\y&=&c\end{array}",
            r"\begin{eqnarray*}x&=&a+b\\y&=&c\end{eqnarray*}",
        ),
        (
            r"\begin{multline}a+b\\+c=d\label{eq: split}\end{multline}",
            r"\begin{equation}\begin{gathered}a+b\\+c=d \end{gathered}\end{equation}",
            r"\begin{multline}a+b\\+c=d\label{eq: split}\end{multline}",
        ),
    ],
)
def test_tex_display_projection_roundtrip(tmp_path: Path, source: str, portable: str, exported: str) -> None:
    """检查实际兼容式和原始定位，并在脱离源文件后恢复含标签的 LaTeX 排版。"""
    data = (r"\newcommand{\vx}{\mathbf{x}}" + source).encode()
    result = parse(data, file_suffix="tex", keep_model_json=True)
    assert result.middle_json.pages[0].blocks[0].content == portable
    assert result.model_json.extensions == result.middle_json.extensions
    assert result.middle_json.extensions["docvortex_tex"]["originals"][0]["latex"] == source
    result.save_bundle(tmp_path / "bundle")
    middle = load_bundle(tmp_path / "bundle").middle_json
    assert portable in render_artifact(middle, "markdown").content.decode()
    assert exported in render_artifact(middle, "latex").content.decode()
    middle.pages[0].blocks[0].content = "x+y"
    assert exported not in render_artifact(middle, "latex").content.decode()


def test_tex_restored_inner_display_keeps_math_mode() -> None:
    """恢复内层 aligned 标签后仍要补回解析时剥离的数学环境。"""
    inner = r"\begin{aligned}a&=1\label{a}\\b&=2\end{aligned}"
    middle = parse((r"\[" + inner + r"\]").encode(), file_suffix="tex").middle_json
    assert r"\label{a}" not in middle.pages[0].blocks[0].content
    expected = "\n".join((r"\begin{equation*}", inner, r"\end{equation*}"))
    assert expected in render_artifact(middle, "latex").content.decode()


@pytest.mark.parametrize(
    "source",
    [
        r"\begin{equation}\label{key}\missing{x}\end{equation}",
        r"\begin{equation}\label{key}\tag{\ref{other}}x\end{equation}",
        r"\begin{align}x&=1\label{a}\\y&=2\label{b}\end{align}",
        r"\begin{equation}x\label{\name}\end{equation}",
        r"\begin{equation}x_{\label{key}y}\end{equation}",
        r"\begin{equation}\label{key}\end{equation}",
        "\\begin{equation}x%\\label{key}\n\\end{equation}",
    ],
)
def test_tex_uncertain_display_is_preserved(source: str) -> None:
    """未知命令、动态编号、多标签、嵌套标签和注释都不能丢失。"""
    result = parse(source.encode(), file_suffix="tex")
    assert result.middle_json.pages[0].blocks[0].content == source
    assert not result.middle_json.extensions


@pytest.mark.parametrize("prefix", [r"\newif\ifdraft", r"\usepackage{ifthen}\ifthenelse{a}{x}{y}"])
def test_preamble_declarations_after_closed_arguments(prefix: str) -> None:
    """声明条件开关或读完三组参数后，可继续使用无条件的顶层定义。"""
    result = parse(_math_document(prefix + r"\newcommand{\X}{\mathcal X}", r"\X"), file_suffix="tex")
    assert result.middle_json.pages[0].blocks[0].content[0].content == r"\mathcal{X}"


@pytest.mark.parametrize(
    "prefix",
    [
        r"\newif\ifdraft\ifdraft\newcommand{\X}{y}\fi",
        r"\usepackage{ifthen}\ifthenelse{flag}{\newcommand{\X}{a}}{\newcommand{\X}{b}}",
        r"\newcommand{\X}{x}\usepackage{ifthen}\ifthenelse{flag}{}{\renewcommand{\X}{y}}",
    ],
)
def test_preamble_branches_never_choose_a_value(prefix: str) -> None:
    """条件内定义和可能被条件重绑的名称都不展开。"""
    result = parse(_math_document(prefix, r"\X"), file_suffix="tex")
    assert result.middle_json.pages[0].blocks[0].content[0].content == r"\X"
    assert not result.middle_json.extensions


def test_spaced_limit_operator_does_not_create_a_multiplication_sign() -> None:
    """含窄间距的算子不能把声明用的星号显示为 Word 或 EPUB 中的乘号。"""
    raw = _math_document(r"\DeclareMathOperator*{\argMin}{arg\,min}", r"\argMin_{x} f(x)")
    middle = parse(raw, file_suffix="tex").middle_json
    assert r"\argMin" not in middle.pages[0].blocks[0].content[0].content
    for target, part, tag in (("docx", "word/document.xml", "oMath"), ("epub", "EPUB/text/content.xhtml", "math")):
        with ZipFile(BytesIO(render_artifact(middle, target).content)) as archive:
            node = etree.fromstring(archive.read(part)).find(f".//{{*}}{tag}")
            assert node is not None
            text = "".join(node.itertext()).replace(" ", "")
            assert "argmin" in text and "*" not in text
