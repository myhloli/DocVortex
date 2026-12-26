import html
import re
from unittest.mock import Mock

import pytest
import markdown
from bs4 import BeautifulSoup

from docvortex.options import LatexDelimitersConfig
from docvortex.render._internal.markdown import table as table_module
from docvortex.render._internal.markdown.table import format_embedded_html, render_html_table

DELIMITERS = LatexDelimitersConfig()


def test_render_html_table_uses_first_row_when_th_is_absent() -> None:
    """验证普通 td 首行可作为 GFM 表头。"""
    html = "<table><tr><td>A</td><td>B</td></tr><tr><td>1</td><td>2</td></tr></table>"

    assert render_html_table(html, asset_base_url="", delimiters=DELIMITERS) == "\n".join(
        ["| A | B |", "| --- | --- |", "| 1 | 2 |"]
    )


def test_render_html_table_literal_emphasis_and_explicit_markup() -> None:
    """单元格的星号和下划线按原值回读，同时保留显式强调、代码和公式的语义。"""
    source = (
        "<table><tr><th>Value</th></tr><tr><td>*ERROR*</td></tr><tr><td>*_*_*_*_</td></tr>"
        "<tr><td><em>ok</em> <code>a_b</code> <eq>x_1*y</eq></td></tr></table>"
    )
    rendered = render_html_table(source, asset_base_url="", delimiters=DELIMITERS)
    cells = BeautifulSoup(markdown.markdown(rendered, extensions=["tables"]), "html.parser").find_all("td")
    assert [c.get_text() for c in cells[:2]] == ["*ERROR*", "*_*_*_*_"]
    assert cells[2].em.get_text() == "ok" and cells[2].code.get_text() == "a_b"
    assert "$x_1*y$" in rendered


def test_render_html_table_preserves_supported_inline_markup() -> None:
    """验证简单单元格保留链接、强调、代码、换行和上下标。"""
    html = (
        "<table><tr><th>Item</th><th>Note</th></tr>"
        "<tr><td><code>x|y</code></td>"
        '<td><a href="https://example.com">docs</a><br><strong>ready</strong><sup>2</sup></td></tr>'
        "</table>"
    )

    assert render_html_table(html, asset_base_url="", delimiters=DELIMITERS) == "\n".join(
        [
            "| Item | Note |",
            "| --- | --- |",
            r"| `x\|y` | [docs](https://example.com)<br>**ready**<sup>2</sup> |",
        ]
    )


def test_render_html_table_uses_markdown_only_for_simple_style_sets() -> None:
    """验证标准 HTML 标签按有效样式集合选择 Markdown 或完整 HTML wrapper。"""
    html = (
        "<table><tr><td><strong>bold</strong></td><td><em>italic</em></td>"
        "<td><s>strike</s></td><td><em><strong>both</strong></em></td>"
        "<td><strong><u>complex</u></strong></td>"
        "<td><s><strong>mixed</strong></s></td>"
        "<td><sup><strong>script</strong></sup></td></tr></table>"
    )

    assert render_html_table(html, asset_base_url="", delimiters=DELIMITERS) == "\n".join(
        [
            (
                "| **bold** | *italic* | ~~strike~~ | ***both*** | "
                "<strong><u>complex</u></strong> | <s><strong>mixed</strong></s> | "
                "<strong><sup>script</sup></strong> |"
            ),
            "| --- | --- | --- | --- | --- | --- | --- |",
        ]
    )


def test_render_html_table_escapes_angle_brackets_from_text_nodes() -> None:
    """验证实体解码后的文本尖括号不会重新变成可执行 Markdown HTML。"""
    html = (
        "<table><tr><th>Name</th><th>Value</th></tr>"
        "<tr><td>unsafe</td><td>&lt;script&gt;alert(1)&lt;/script&gt;</td></tr></table>"
    )

    rendered = render_html_table(html, asset_base_url="", delimiters=DELIMITERS)

    assert rendered == "\n".join(
        [
            "| Name | Value |",
            "| --- | --- |",
            "| unsafe | &lt;script>alert(1)&lt;/script> |",
        ]
    )
    parsed = BeautifulSoup(markdown.markdown(rendered, extensions=["tables"]), "html.parser")
    assert parsed.find("script") is None
    assert parsed.find_all("td")[1].get_text() == "<script>alert(1)</script>"


def test_render_html_table_preserves_ampersands_in_text_and_code() -> None:
    """验证 GFM 源码保留普通 &，且预览中的普通文本与代码都只解码一次。"""
    html = (
        "<table><tr><th>SGX1&amp;2</th><th>Code</th></tr>"
        "<tr><td>R&amp;D / M&amp;S / &amp;copy; / &amp;#38; / &amp;#x26;</td>"
        "<td><code>R&amp;D / &amp;copy; / &amp;#38;</code></td></tr></table>"
    )

    rendered = render_html_table(html, asset_base_url="", delimiters=DELIMITERS)

    assert rendered == "\n".join(
        [
            "| SGX1&2 | Code |",
            "| --- | --- |",
            "| R&D / M&S / &amp;copy; / &amp;#38; / &amp;#x26; | `R&D / &copy; / &#38;` |",
        ]
    )
    parsed = BeautifulSoup(markdown.markdown(rendered, extensions=["tables"]), "html.parser")
    assert parsed.th.get_text() == "SGX1&2"
    assert parsed.td.get_text() == "R&D / M&S / &copy; / &#38; / &#x26;"
    assert parsed.code.get_text() == "R&D / &copy; / &#38;"


def test_render_html_table_protects_long_numeric_and_html5_prefix_references() -> None:
    """验证缺少分号与未知实体保留原文，超长数值和 HTML5 前缀实体在渲染后不失真。"""
    source_html = (
        "<table><tr><th>Literal</th><th>Protected</th></tr>"
        "<tr><td>&amp;copy / cut&amp;copy / &amp;MadeUp;</td>"
        "<td>&amp;#12345678; / &amp;#x1234567; / &amp;#00000065; / &amp;#x0000041; / &amp;notit; / &amp;copy1;</td>"
        "</tr></table>"
    )

    rendered = render_html_table(source_html, asset_base_url="", delimiters=DELIMITERS)

    assert rendered == "\n".join(
        [
            "| Literal | Protected |",
            "| --- | --- |",
            (
                "| &copy / cut&copy / &MadeUp; | "
                "&amp;#12345678; / &amp;#x1234567; / &amp;#00000065; / &amp;#x0000041; / "
                "&amp;notit; / &amp;copy1; |"
            ),
        ]
    )
    rendered_html = markdown.markdown(rendered, extensions=["tables"])
    raw_cells = re.findall(r"<td>(.*?)</td>", rendered_html)
    assert [html.unescape(cell) for cell in raw_cells] == [
        "&copy / cut&copy / &MadeUp;",
        "&#12345678; / &#x1234567; / &#00000065; / &#x0000041; / &notit; / &copy1;",
    ]
    parsed = BeautifulSoup(rendered_html, "html.parser")
    assert parsed.find_all("td")[1].get_text() == ("&#12345678; / &#x1234567; / &#00000065; / &#x0000041; / &notit; / &copy1;")


def test_render_html_table_preserves_angle_brackets_backslashes_and_backticks_in_code() -> None:
    """验证表格行内代码不二次转义尖括号与反斜杠，并正确包裹首尾反引号。"""
    source_html = (
        "<table><tr><th>Compare</th><th>Tag</th><th>Path</th><th>Backticks</th><th>Pipe</th></tr>"
        "<tr><td><code>a &lt; b</code></td>"
        "<td><code>&lt;script&gt;alert(1)&lt;/script&gt;</code></td>"
        r"<td><code>a\b</code></td>"
        "<td><code>`x`</code></td>"
        "<td><code>x|y</code></td></tr></table>"
    )

    rendered = render_html_table(source_html, asset_base_url="", delimiters=DELIMITERS)

    assert rendered == "\n".join(
        [
            "| Compare | Tag | Path | Backticks | Pipe |",
            "| --- | --- | --- | --- | --- |",
            r"| `a < b` | `<script>alert(1)</script>` | `a\b` | `` `x` `` | `x\|y` |",
        ]
    )
    parsed = BeautifulSoup(markdown.markdown(rendered, extensions=["tables"]), "html.parser")
    assert parsed.find("script") is None
    codes = parsed.find_all("code")
    assert len(codes) == 5
    assert [code.get_text() for code in codes[:4]] == [
        "a < b",
        "<script>alert(1)</script>",
        r"a\b",
        "`x`",
    ]


def test_render_html_table_preserves_reference_split_across_inline_tags() -> None:
    """验证去掉透明标签后拼成的字面实体仍按原文显示。"""
    html = "<table><tr><th>Value</th></tr><tr><td>R<span>&amp;</span>D / &amp;<span>co</span>py;</td></tr></table>"

    rendered = render_html_table(html, asset_base_url="", delimiters=DELIMITERS)

    assert rendered == "| Value |\n| --- |\n| R&D / &amp;copy; |"
    parsed = BeautifulSoup(markdown.markdown(rendered, extensions=["tables"]), "html.parser")
    assert parsed.td.get_text() == "R&D / &copy;"


def test_render_html_table_escapes_formula_pipes_without_changing_latex() -> None:
    """验证 GFM 源码转义公式竖线，Markdown 解析后恢复原始 LaTeX。"""
    formulas = [
        r"\left|x\right|",
        r"\|x\|",
        r"\begin{array}{c|c}x\end{array}",
    ]
    rows = "".join(
        f"<tr><td>F{index}</td><td><eq>{formula}</eq></td><td>ok</td></tr>" for index, formula in enumerate(formulas, start=1)
    )
    html = f"<table><tr><th>Name</th><th>Formula</th><th>Note</th></tr>{rows}</table>"

    rendered = render_html_table(html, asset_base_url="", delimiters=DELIMITERS)
    assert rendered is not None
    parsed = BeautifulSoup(markdown.markdown(rendered, extensions=["tables"]), "html.parser")
    parsed_rows = parsed.find_all("tr")

    assert [len(row.find_all(["th", "td"], recursive=False)) for row in parsed_rows] == [3, 3, 3, 3]
    assert [row.find_all("td", recursive=False)[1].get_text() for row in parsed_rows[1:]] == [
        f"${formula}$" for formula in formulas
    ]


def test_render_html_table_falls_back_for_span_attribute_even_when_value_is_one() -> None:
    """验证只要显式出现 rowspan/colspan 就按复杂 HTML 输出。"""
    html = '<table><tr><td colspan="1">A</td></tr></table>'

    assert render_html_table(html, asset_base_url="", delimiters=DELIMITERS) == html


def test_format_embedded_html_rewrites_relative_images_and_equations() -> None:
    """验证复杂 HTML 的相对图片和行内公式统一改写。"""
    html = '<table><tr><td><img src="images/a.png"><eq>x&lt;y</eq></td></tr></table>'

    formatted = format_embedded_html(html, asset_base_url="https://cdn.example/doc", delimiters=DELIMITERS)

    assert 'src="https://cdn.example/doc/images/a.png"' in formatted
    assert "$x<y$" in formatted


def test_format_embedded_html_keeps_absolute_and_data_images() -> None:
    """验证已经可访问的绝对图片来源不会重复添加 base URL。"""
    html = '<table><tr><td><img src="https://example.com/a.png"><img src="data:image/png;base64,AAAA"></td></tr></table>'

    formatted = format_embedded_html(html, asset_base_url="https://cdn.example/doc", delimiters=DELIMITERS)

    assert "https://cdn.example/doc/https://" not in formatted
    assert 'src="data:image/png;base64,AAAA"' in formatted


@pytest.mark.parametrize(
    "markup",
    [
        '<TABLE><TR><TH COLSPAN="1">head',
        "<table><tr><td rowspan>data",
        "<table/><table/>",
        "<table><tr><td><table/></td></tr></table>",
        "<table><thead><tr/><tr/></thead></table>",
        "<table><td><p>a</p><p>b</p></td></table>",
        "<table><td><img/></td></table>",
        '<table><td><span style="color:red"/></td></table>',
        '<TaBlE><Td><SPAN STYLE="x">a</SPAN></tD></TaBlE>',
        "<table><td><p>a</P><P>b</p></td></table>",
        '<table><td COLSPAN="2">a</td></table>',
        "<table><td><custom/></td></table>",
    ],
)
def test_complex_table_skips_dom(monkeypatch: pytest.MonkeyPatch, markup: str) -> None:
    """可确定的复杂结构直接输出原文，含大小写、无值属性、自闭合与缺失结束标签。"""
    monkeypatch.setattr(table_module, "BeautifulSoup", Mock(side_effect=AssertionError("不应构建 DOM")))
    assert render_html_table(markup, asset_base_url="", delimiters=DELIMITERS) == markup


@pytest.mark.parametrize(
    "markup",
    [
        '<!-- <table><td colspan="2"> -->',
        "<code>&lt;table&gt;</code>",
        '<script>const s="<table>";</script>',
        '<table><tr><td><code>colspan="2"</code><!-- <img/> --></td></tr></table>',
        "<table><thead><tr><th>h</th></tr></thead><thead><tr/><tr/></thead></table>",
        "<table><thead><tr/><section><tr/></section></thead></table>",
        "<table><thead><tr><tr><td>nested rows</table>",
        "<table><tr><td><b>closed by parent</tr><img/></table>",
        "<div><table><tr><td>closed by wrapper</div><span style='x'/>",
    ],
)
def test_fast_classifier_agrees_with_dom_for_ambiguous_markup(markup: str) -> None:
    """用原判型核对注释、字面文本、嵌套表头与错位闭合的上下文。"""
    tables = BeautifulSoup(markup, "html.parser").find_all("table")
    expected = "no_table" if not tables else "complex" if table_module._is_complex_table(tables[0]) else "maybe_simple"
    assert table_module._classify_html_table_fast(markup) == expected


def test_omitted_cell_end_tags_defer_to_dom() -> None:
    """省略结束标签时保留 DOM 对嵌套单元格的原始裁决。"""
    markup = "<table><tr><td><p>first<td>next"
    assert table_module._classify_html_table_fast(markup) == "maybe_simple"
    assert render_html_table(markup, asset_base_url="", delimiters=DELIMITERS) == markup


def test_plain_table_only_parses_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """无表输入无需解析；常规逐格段落只走一次 DOM 解析。"""
    classifier = Mock(side_effect=AssertionError("普通表格不应流式预解析"))
    soup = Mock(wraps=BeautifulSoup)
    monkeypatch.setattr(table_module, "_classify_html_table_fast", classifier)
    monkeypatch.setattr(table_module, "BeautifulSoup", soup)
    assert render_html_table("<table-like>text</table-like>", asset_base_url="", delimiters=DELIMITERS) is None
    soup.assert_not_called()
    row = "<tr>" + "<td><p>value</p></td>" * 8 + "</tr>"
    markup = "<table>" + row * 1200 + "</table>"
    expected = table_module._convert_simple_table(BeautifulSoup(markup, "html.parser").table, DELIMITERS)
    output = render_html_table(markup, asset_base_url="", delimiters=DELIMITERS)
    assert output == expected
    assert output.count("value") == 9600
    soup.assert_called_once()
    classifier.assert_not_called()


@pytest.mark.parametrize("header_rows", [1, 2])
def test_chart_table_parses_once_for_header_row_count(header_rows: int, monkeypatch: pytest.MonkeyPatch) -> None:
    """两千行图表按表头行数选择一次解析，正文行不会误触发表头判型。"""
    header = "<TR><TH>name</TH><TH>value</TH></TR>"
    body = "<tr><td>x</td><td>1</td></tr>" * (2000 - header_rows)
    markup = f"<table><THEAD>{header * header_rows}</THEAD><tbody>{body}</tbody></table>"
    classifier = Mock(wraps=table_module._classify_html_table_fast)
    soup = Mock(wraps=BeautifulSoup)
    monkeypatch.setattr(table_module, "_classify_html_table_fast", classifier)
    monkeypatch.setattr(table_module, "BeautifulSoup", soup)
    output = render_html_table(markup, asset_base_url="", delimiters=DELIMITERS)
    if header_rows == 1:
        classifier.assert_not_called()
        soup.assert_called_once()
        assert output == "\n".join(["| name | value |", "| --- | --- |", *(["| x | 1 |"] * 1999)])
    else:
        classifier.assert_called_once_with(markup)
        soup.assert_not_called()
        assert output == markup


def test_unmatched_end_tags_skip_stack_search(monkeypatch: pytest.MonkeyPatch) -> None:
    """深层嵌套中的无匹配结束标签不扫描栈；用 DOM 核对最终判型。"""

    class Stack(list):
        """任何线性成员查询都使回归测试立即失败。"""

        def __contains__(self, tag):
            """捕获整栈成员扫描，避免依赖机器计时阈值。"""
            pytest.fail("结束标签应查询计数索引")

    parser = table_module._TableClassifier()
    parser.open_tags = Stack()
    monkeypatch.setattr(table_module, "_TableClassifier", lambda: parser)
    markup = "<table><tr><td>" + "<b>" * 500 + "</bogus>" * 20_000 + "</td></tr></table>"
    assert not table_module._is_complex_table(BeautifulSoup(markup, "html.parser").table)
    assert table_module._classify_html_table_fast(markup) == "maybe_simple"
    assert not parser.open_tags and not parser.open_tag_counts
