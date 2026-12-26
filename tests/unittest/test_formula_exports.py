"""检查公式在 LaTeX、DOCX 及 EPUB 中的原生转换和原位回退。"""

from io import BytesIO
from zipfile import ZipFile

import pytest
from lxml import etree

from docvortex.render import render_docx, render_epub, render_latex
from docvortex.render._internal.common import formula
from docvortex.render._internal.pdf.formula import FormulaRenderer, PdfFormulaError
from docvortex.schema import EquationBlock, MiddleJson, PageInfo, TextBlock


def _middle(*blocks: EquationBlock | TextBlock) -> MiddleJson:
    """构造仅含待检查公式的一页 TeX 中间结果。"""
    return MiddleJson(
        pages=[PageInfo(page_idx=0, blocks=list(blocks))],
        is_full_document=True,
        metadata={"file_suffix": "tex", "producer": {"name": "docvortex", "version": "test"}},
        extensions={},
    )


@pytest.mark.parametrize("name", ["eqnarray", "eqnarray*", "flalign*", "alignat", "displaymath"])
def test_latex_keeps_top_level_environments(name: str) -> None:
    """完整展示环境不能嵌入 equation*，内层矩阵仍需数学环境。"""
    source = rf"\begin{{{name}}}x=y\end{{{name}}}"
    matrix = r"\begin{matrix}a&b\end{matrix}"
    rendered = render_latex(
        _middle(
            EquationBlock(type="equation", index=0, content=source),
            EquationBlock(type="equation", index=1, content=matrix),
        )
    )
    assert rendered.count(source) == 1 and rendered.count(r"\begin{equation*}") == 1
    assert "\\begin{equation*}\n" + matrix + "\n\\end{equation*}" in rendered


@pytest.mark.parametrize(
    ("render", "part", "tag"),
    [(render_docx, "word/document.xml", "oMath"), (render_epub, "EPUB/text/content.xhtml", "math")],
)
def test_formula_exports_preserve_unknown_commands_outside_native_math(render, part: str, tag: str) -> None:
    """原生公式去除单纯的标签，未知命令则连同原始标签和上下文完整回退。"""
    labeled = r"\begin{equation}\alpha\label{eq:a_1}x=\frac12\end{equation}"
    unknown = r"\begin{equation}\label{eq:b}\ve{x}\end{equation}"
    middle = _middle(
        EquationBlock(type="equation", index=0, content=labeled),
        TextBlock(
            type="text",
            index=1,
            content=[
                {"type": "equation_inline", "content": r"^{\triangle}"},
                {"type": "text", "content": "before"},
                {"type": "equation_inline", "content": r"\ip{x}"},
                {"type": "text", "content": "after"},
            ],
        ),
        EquationBlock(type="equation", index=2, content=unknown),
    )
    with ZipFile(BytesIO(render(middle))) as archive:
        root = etree.fromstring(archive.read(part), parser=etree.XMLParser(resolve_entities=False, no_network=True))
    native = ["".join(node.itertext()) for node in root.findall(f".//{{*}}{tag}")]
    assert len(native) == 2 and "αx" in native[0] and "△" in native[1]
    assert "label" not in native[0] and "eq:a" not in native[0]
    visible = "".join(root.itertext())
    assert r"before\ip{x}after" in visible and unknown in visible
    assert labeled in render_latex(middle)


@pytest.mark.parametrize("source", [r"\label{x}", r"x\label{{a}}", r"\text{\label{a}}"])
def test_empty_or_ambiguous_labels_require_fallback(source: str) -> None:
    """空公式、非简单标签及正文中的字面标签不能被静默丢弃。"""
    with pytest.raises(ValueError):
        formula.latex_to_mathml(source, display="block")


def test_formula_definitions_never_reach_the_converter(monkeypatch: pytest.MonkeyPatch) -> None:
    """用户宏定义在可能展开它的转换库之前就应回退。"""

    def forbidden(*args, **kwargs) -> None:
        """此处若调用转换库，测试立即失败。"""
        pytest.fail("unexpected macro expansion")

    monkeypatch.setattr(formula, "convert", forbidden)
    with pytest.raises(ValueError):
        formula.latex_to_mathml(r"\newcommand{\x}{1}\x", display="inline")


def test_eqnarray_alignment_is_native_math_for_all_converters() -> None:
    """保留三列对齐与两行内容，避免直接输出裸 & 造成 XML 解析失败。"""
    source = r"\begin{eqnarray*}x & = & a+b\\ y & = & c\end{eqnarray*}"
    markup = etree.fromstring(formula.latex_to_mathml(source, display="block").encode())
    rows = markup.findall(".//{*}mtr")
    assert ["".join(row.itertext()) for row in rows] == ["x=a+b", "y=c"]
    assert all(len(row.findall("{*}mtd")) == 3 for row in rows)
    assert FormulaRenderer().render(source, inline=False, font_size=11).multiline


def test_pdf_label_is_not_drawn_as_math_and_unknown_macro_requires_fallback() -> None:
    """普通标签不污染 PDF 公式，未定义命令保留给上层执行可见源码回退。"""
    renderer = FormulaRenderer()
    annotated = renderer.render(r"\begin{equation}\label{a_b_c}x=y\end{equation}", inline=False, font_size=11)
    clean = renderer.render(r"\begin{equation}x=y\end{equation}", inline=False, font_size=11)
    assert annotated.width == pytest.approx(clean.width)
    with pytest.raises(PdfFormulaError):
        renderer.render(r"\dmodel{x}", inline=True, font_size=11)
