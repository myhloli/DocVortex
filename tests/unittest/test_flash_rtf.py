from __future__ import annotations

from io import BytesIO
from pathlib import Path
from zipfile import ZipFile

from _span_test_utils import inline, inline_text

from docvortex import parse
from docvortex.analyzers.native import RtfModel
from docvortex.render import render_docx, render_html, render_markdown
from docvortex.schema import BlockType

_PROJECT_ROOT = Path(__file__).resolve().parents[2]


_SEMANTIC_RTF = _PROJECT_ROOT / "tests" / "fixtures" / "rtf" / "semantic.rtf"


_PNG_HEX = (
    b"89504e470d0a1a0a0000000d494844520000000200000002080600000072b60d24"
    b"0000001549444154789c6394acb8f39f81818181094480300024350270cd4262d30000000049454e44ae426082"
)


def _complex_rtf() -> bytes:
    """读取覆盖标题、列表、表格、公式、注释、链接和图片的确定性 RTF。"""
    return _SEMANTIC_RTF.read_bytes()


def test_rtf_font_codepages_and_unicode_surrogates_are_exact() -> None:
    """验证 per-font CP1251/CP932、多字节 hex 和 UTF-16 代理对恢复。"""
    russian = b"".join(f"\\'{value:02x}".encode("ascii") for value in "Привет".encode("cp1251"))
    japanese = b"".join(f"\\'{value:02x}".encode("ascii") for value in "こんにちは".encode("cp932"))
    source = b"".join(
        [
            rb"{\rtf1\ansi{\fonttbl{\f0\fcharset204 Arial;}{\f1\fcharset128 MS Gothic;}}",
            rb"\pard\f0 ",
            russian,
            rb" \f1 ",
            japanese,
            rb" \u-10179?\u-8704?\par}",
        ]
    )

    pages = RtfModel().predict(BytesIO(source))

    assert pages == [[{"type": BlockType.TEXT, "content": inline("Привет こんにちは 😀")}]]


def test_rtf_upr_prefers_unicode_branch_without_leaking_ansi_fallback() -> None:
    """验证 Unicode-aware parser 在 upr 中只输出 ud 分支。"""
    source = rb"{\rtf1\ansi Before {\upr{?}{\*\ud{\u20013?}}} After\par}"

    pages = RtfModel().predict(BytesIO(source))

    assert pages == [[{"type": BlockType.TEXT, "content": inline("Before 中 After")}]]


def test_rtf_inherited_style_honors_explicit_formatting_resets() -> None:
    """验证 derived stylesheet 的 b0/i0/ul0/strike0 覆盖基样式开启值。"""
    source = (
        rb"{\rtf1\ansi{\stylesheet{\s0\b\i\ul\strike Base;}{\s1\sbasedon0\b0\i0\ul0\strike0 Derived;}}\pard\s1 Reset text\par}"
    )

    pages = RtfModel().predict(BytesIO(source))

    assert pages == [[{"type": BlockType.TEXT, "content": inline("Reset text")}]]


def test_rtf_large_roman_list_start_falls_back_to_decimal() -> None:
    """验证超出规范范围的 Roman 起始值直接回退十进制而不线性扩张。"""
    source = b"".join(
        [
            rb"{\rtf1\ansi{\*\listtable{\list{\listlevel\levelnfc1\levelstartat2147483647}\listid7}}",
            rb"{\*\listoverridetable{\listoverride\listid7\listoverridecount0\ls2}}",
            rb"\pard\ls2\ilvl0 item\par}",
        ]
    )

    pages = RtfModel().predict(BytesIO(source))

    assert pages[0][0]["type"] == BlockType.LIST
    assert pages[0][0]["content"][0]["list_label"] == "2147483647."


def test_rtf_model_recovers_unicode_styles_and_structures() -> None:
    """验证完整 typed RTF 链路生成稳定单页 raw blocks。"""
    stream = BytesIO(_complex_rtf())

    pages = RtfModel().predict(stream)

    assert not stream.closed
    assert len(pages) == 1
    blocks = pages[0]
    assert [block["type"] for block in blocks].count(BlockType.TABLE) == 1
    assert [block["type"] for block in blocks].count(BlockType.IMAGE) == 1
    assert [block["type"] for block in blocks].count(BlockType.CODE) == 1
    title = blocks[0]
    assert title["type"] == BlockType.PARAGRAPH_TITLE
    assert title["level"] == 2
    assert title["anchor"] == "heading"
    assert any(set(span.get("styles", [])) == {"bold", "italic"} for span in title["content"])
    body = next(
        block for block in blocks if block.get("type") == BlockType.TEXT and "Unicode" in inline_text(block.get("content"))
    )
    assert "中文" in inline_text(body["content"])
    assert any("superscript" in span.get("styles", []) for span in body["content"])
    link = next(
        block for block in blocks if block.get("type") == BlockType.TEXT and "Jump heading" in inline_text(block.get("content"))
    )
    assert any(span.get("type") == "hyperlink" and span.get("url") == "#heading" for span in link["content"])
    assert "javascript:" not in str(link["content"])
    assert blocks[-3:] == [
        {"type": BlockType.HEADER, "content": inline("Header text")},
        {"type": BlockType.FOOTER, "content": inline("Footer text")},
        {"type": BlockType.PAGE_FOOTNOTE, "content": inline("[1] Foot body.")},
    ]
    code = next(block for block in blocks if block.get("type") == BlockType.CODE)
    assert code["content"] == "first()\nsecond()"
    table = next(block for block in blocks if block.get("type") == BlockType.TABLE)
    assert 'colspan="2"' in table["content"]
    assert "<th" in table["content"]


def test_rtf_page_controls_remain_inside_one_semantic_page() -> None:
    """验证 page/column 只保留换行，sect 只结束段落。"""
    pages = RtfModel().predict(BytesIO(rb"{\rtf1\ansi A\page B\column C\sect D\par}"))

    assert len(pages) == 1
    assert pages[0] == [
        {"type": BlockType.TEXT, "content": inline("A\nB\nC")},
        {"type": BlockType.TEXT, "content": inline("D")},
    ]


def test_rtf_nested_and_merged_tables_preserve_content() -> None:
    """验证 nested table、cellx 投影及纵向 continuation 不丢可见文本。"""
    source = rb"""{\rtf1\ansi
\trowd\clvmgf\cellx1000\cellx2000 A\cell B\cell\row
\trowd\clvmrg\cellx1000\cellx2000 \cell C\cell\row
\trowd\cellx1000\cellx2000
\pard\intbl\itap2 N1\nestcell N2\nestcell{\*\nesttableprops\trowd\cellx500\cellx1000\nestrow}
\pard\intbl outer\cell\row}"""

    pages = RtfModel().predict(BytesIO(source))

    tables = [block for block in pages[0] if block["type"] == BlockType.TABLE]
    assert len(tables) == 1
    html = tables[0]["content"]
    assert 'rowspan="2"' in html
    assert html.count("<table>") == 2
    assert all(text in html for text in ("A", "B", "C", "N1", "N2", "outer"))


def test_rtf_math_picture_is_only_used_when_formula_conversion_fails() -> None:
    """验证 Office Math 成功时去重预览，失败时保留首个安全 fallback 图片。"""
    valid = b"".join(
        [
            rb"{\rtf1{\mmath{\*\moMath{\mr x}}{\mmathPict{\pict\pngblip ",
            _PNG_HEX,
            rb"}}}}",
        ]
    )
    invalid = b"".join(
        [
            rb"{\rtf1{\mmath{\*\moMath{\munknown x}}{\mmathPict{\pict\pngblip ",
            _PNG_HEX,
            rb"}}}}",
        ]
    )

    valid_blocks = RtfModel().predict(BytesIO(valid))[0]
    invalid_blocks = RtfModel().predict(BytesIO(invalid))[0]

    assert [block["type"] for block in valid_blocks] == [BlockType.EQUATION]
    assert [block["type"] for block in invalid_blocks] == [BlockType.IMAGE]


def test_rtf_unknown_destination_and_unbalanced_tail_recover_visible_text() -> None:
    """验证未知 ignorable destination 不泄漏，缺尾括号仍保留已恢复正文。"""
    source = rb"{\rtf1\ansi{\*\unknown hidden}\pard visible\par"

    pages = RtfModel().predict(BytesIO(source))

    assert pages == [[{"type": BlockType.TEXT, "content": inline("visible")}]]


def test_rtf_source_html_is_rendered_as_inert_text() -> None:
    """验证源文档中的活动 HTML 外观不会进入 HTML renderer DOM。"""
    middle = parse(b"{\\rtf1\\ansi visible <script>alert(1)</script> and x < y\\par}", file_suffix="rtf").middle_json

    html = render_html(middle, standalone=False)
    markdown = render_markdown(middle)

    assert "<script>" not in html
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in html
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in markdown


def test_rtf_literal_tag_protocol_remains_inert_text() -> None:
    """验证普通 RTF 标签外观原文只生成 TextSpan，不能注入公式或链接。"""
    source = (
        rb"{\rtf1\ansi literal <eq>x</eq> and "
        rb"<hyperlink><text>click</text><url>javascript:alert(1)</url></hyperlink>\par}"
    )

    pages = RtfModel().predict(BytesIO(source))
    middle = parse(source, file_suffix="rtf").middle_json
    markdown = render_markdown(middle)

    content = pages[0][0]["content"]
    assert "<eq>x</eq>" in inline_text(content)
    assert "<hyperlink>" in inline_text(content)
    assert all(span.get("type") == "text" for span in content)
    assert "](javascript:alert(1))" not in markdown


def test_rtf_footnote_literal_tag_protocol_remains_inert_text() -> None:
    """验证 RTF 脚注标签外观原文只生成 TextSpan，不能注入公式或链接。"""
    source = (
        rb"{\rtf1\ansi Body{\footnote <eq>x</eq> and "
        rb"<hyperlink><text>click</text><url>javascript:alert(1)</url></hyperlink>}\par}"
    )

    result = parse(source, file_suffix="rtf", keep_model_json=True)
    middle, model = result.middle_json, result.model_json
    footnote = next(block for block in model.pages[0] if block.get("type") == BlockType.PAGE_FOOTNOTE)
    markdown = render_markdown(middle)
    docx = render_docx(middle)
    with ZipFile(BytesIO(docx)) as package:
        relationships = package.read("word/_rels/document.xml.rels").decode("utf-8")

    assert "<eq>x</eq>" in inline_text(footnote["content"])
    assert "<hyperlink>" in inline_text(footnote["content"])
    assert all(span.get("type") == "text" for span in footnote["content"])
    assert "](javascript:alert(1))" not in markdown
    assert "javascript:alert(1)" not in relationships


def test_rtf_annotation_preserves_comment_as_page_footnote() -> None:
    """验证 annotation 正文进入页脚注块且不会生成虚假的正文脚注引用。"""
    source = rb"{\rtf1\ansi Before {\*\annotation Review comment} After\par}"

    pages = RtfModel().predict(BytesIO(source))

    assert pages[0][0]["type"] == BlockType.TEXT
    assert inline_text(pages[0][0]["content"]).split() == ["Before", "After"]
    assert "[1]" not in inline_text(pages[0][0]["content"])
    assert pages[0][1] == {"type": BlockType.PAGE_FOOTNOTE, "content": inline("[1] Review comment")}


def test_rtf_hidden_annotation_preserves_body_and_suppresses_metadata() -> None:
    """验证隐藏批注可恢复正文，同时作者和标识元数据不会泄漏。"""
    source = (
        rb"{\rtf1\ansi Body {\v {\*\atnauthor Alice}{\*\atnid AB}\chatn"
        rb"{\*\annotation Review <eq>x</eq> comment}} end\par}"
    )

    pages = RtfModel().predict(BytesIO(source))

    footnote = next(block for block in pages[0] if block.get("type") == BlockType.PAGE_FOOTNOTE)
    assert "Review <eq>x</eq> comment" in inline_text(footnote["content"])
    assert "Alice" not in inline_text(footnote["content"])
    assert "AB" not in inline_text(footnote["content"])
    assert all(span.get("type") == "text" for span in footnote["content"])


def test_rtf_equation_only_paragraph_preserves_note_reference() -> None:
    """验证纯公式段落仍保留脚注引用，不生成孤立脚注正文。"""
    source = rb"{\rtf1\ansi\pard {\mmath{\*\moMath{\mr x}}}{\footnote Foot.}\par}"

    pages = RtfModel().predict(BytesIO(source))

    assert pages[0][0]["type"] == BlockType.TEXT
    assert any(span.get("type") == "equation_inline" and span.get("content") == "x" for span in pages[0][0]["content"])
    assert "[1]" in inline_text(pages[0][0]["content"])
    assert pages[0][1] == {"type": BlockType.PAGE_FOOTNOTE, "content": inline("[1] Foot.")}


def test_rtf_object_keeps_safe_result_and_suppresses_objdata() -> None:
    """验证对象载荷不执行不泄漏，但显式 result 文本仍可恢复。"""
    pages = RtfModel().predict(BytesIO(rb"{\rtf1 before {\object{\*\objdata 41424344}{\result Visible object}} after\par}"))

    assert pages == [[{"type": BlockType.TEXT, "content": inline("before Visible object after")}]]


def test_rtf_malformed_vector_picture_is_locally_dropped() -> None:
    """验证伪装 WMF 的 bin 字节不会生成占位图或破坏周围正文。"""
    pages = RtfModel().predict(BytesIO(rb"{\rtf1 before {\pict\wmetafile8\bin5 abcde} after\par}"))

    assert pages == [
        [
            {"type": BlockType.TEXT, "content": inline("before")},
            {"type": BlockType.TEXT, "content": inline("after")},
        ]
    ]
