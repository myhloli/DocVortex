"""DOC / DOCX 文字批注到可跳转页面脚注的端到端回归。"""

from io import BytesIO
from zipfile import ZipFile

import pytest
from bs4 import BeautifulSoup
from docx import Document
from docx.opc.constants import CONTENT_TYPE, RELATIONSHIP_TYPE
from docx.opc.packuri import PackURI
from docx.opc.part import Part
from docx.oxml import parse_xml
from docx.oxml.ns import nsdecls, qn
from lxml import etree
from pypdf import PdfReader

from _legacy_doc_test_utils import build_doc, utf16_cp
from _native_test_utils import analyze_native_test_document
from _span_test_utils import inline_text, inline_urls
from docvortex.analyzers.native.office.docx.docx_converter import DocxConverter
from docvortex.render import (
    render_docx,
    render_epub,
    render_html,
    render_latex,
    render_markdown,
    render_pdf,
    render_structured_content,
)
from docvortex.schema import MiddleJson, PageFootnoteBlock


def _docx(body: str, notes: str, extensions: str = "") -> bytes:
    """把批注放在非标准路径，通过真实 OPC 关系绑定正文和扩展部件。"""
    document = Document()
    fragment = parse_xml(f"<w:body {nsdecls('w', 'r')}>{body}</w:body>")
    for index, node in enumerate(list(fragment)):
        document.element.body.insert(index, node)
    xml = f"<w:comments {nsdecls('w', 'w14')}>{notes}</w:comments>"
    part = Part(PackURI("/review/notes.xml"), CONTENT_TYPE.WML_COMMENTS, xml.encode(), document.part.package)
    document.part.relate_to(part, RELATIONSHIP_TYPE.COMMENTS)
    if extensions:
        ext = f'<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">{extensions}</w15:commentsEx>'
        part = Part(PackURI("/review/threads.xml"), "application/xml", ext.encode(), document.part.package)
        document.part.relate_to(part, "http://schemas.microsoft.com/office/2011/relationships/commentsExtended")
    output = BytesIO()
    document.save(output)
    return output.getvalue()


def _note(key: int, text: str, author: str = "") -> str:
    """构造单段批注，便于分别控制源顺序、编号和作者。"""
    return (
        f'<w:comment w:id="{key}" w:author="{author}"><w:p w14:paraId="{key:08X}">'
        f"<w:r><w:annotationRef/><w:t>{text}</w:t></w:r></w:p></w:comment>"
    )


def _ref(key: int) -> str:
    """构造 Word 正文中的单点批注引用。"""
    return f'<w:r><w:commentReference w:id="{key}"/></w:r>'


def _thread_docx() -> bytes:
    """构造具有独立正文引用、已解决回复和文字修订的同一批注线程。"""
    return _docx(
        '<w:p><w:bookmarkStart w:id="3" w:name="_Toc77"/><w:r><w:t>交付期</w:t></w:r>'
        "<w:del><w:r><w:delText>旧文</w:delText></w:r></w:del>"
        '<w:commentRangeStart w:id="42"/><w:ins><w:r><w:t>15天</w:t></w:r></w:ins>'
        '<w:commentRangeEnd w:id="42"/>'
        f"{_ref(42)}{_ref(7)}<w:r><w:t>。</w:t></w:r></w:p>",
        '<w:comment w:id="42" w:author="张三"><w:p w14:paraId="00000001"><w:r><w:t>第一行</w:t></w:r></w:p>'
        '<w:p w14:paraId="0000002A"><w:del><w:r><w:delText>已删除的意见</w:delText></w:r></w:del>'
        "<w:moveFrom><w:r><w:t>移出内容</w:t></w:r></w:moveFrom>"
        "<w:moveTo><w:r><w:t>请确认</w:t></w:r></w:moveTo></w:p></w:comment>"
        + _note(7, "已确认", "李四")
        + _note(8, "补充回复", "王五"),
        '<w15:commentEx w15:paraId="0000002A" w15:done="1"/>'
        '<w15:commentEx w15:paraId="00000007" w15:paraIdParent="0000002A" w15:done="1"/>'
        '<w15:commentEx w15:paraId="00000008" w15:paraIdParent="00000007"/>',
    )


def test_docx_final_text_resolved_thread_and_bookmark() -> None:
    """主批注和多级回复只用一个编号，保留作者、换行及正文原有书签。"""
    middle, model = analyze_native_test_document(_thread_docx(), file_suffix="docx")
    body, note = middle.pages[0].blocks
    assert isinstance(note, PageFootnoteBlock)
    assert inline_text(body.content) == "交付期15天[C1]。"
    assert body.anchor == "_Toc77"
    assert inline_urls(body.content) == ["#word-comment-1"]
    assert body.content[1].content[0].styles == ["superscript"]
    assert inline_text(note.content) == "[C1] 张三　第一行\n请确认\n李四　已确认\n王五　补充回复"
    assert inline_urls(note.content) == ["#_Toc77"]
    assert note.anchor == "word-comment-1"
    assert all(text not in model.model_dump_json() for text in ("旧文", "已删除的意见", "移出内容"))
    assert MiddleJson.from_json(middle.to_json()) == middle


def test_docx_references_bind_to_visible_section_and_do_not_steal_links() -> None:
    """跨段引用落在真实引用位置，原有同名书签、已有链接和同段两条批注保持独立。"""
    data = _docx(
        '<w:p><w:pPr><w:sectPr/></w:pPr><w:bookmarkStart w:id="4" w:name="word-comment-1"/>'
        '<w:commentRangeStart w:id="12"/><w:r><w:t>开始</w:t></w:r></w:p>'
        '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:commentRangeEnd w:id="12"/>'
        '<w:hyperlink w:anchor="word-comment-1"><w:r><w:t>结束</w:t>'
        '<w:commentReference w:id="12"/><w:t>余文</w:t></w:r></w:hyperlink>'
        f"{_ref(8)}</w:p>",
        _note(8, "相同") + _note(12, "相同"),
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    first, second = middle.pages
    assert len(first.blocks) == 1 and first.blocks[0].anchor == "word-comment-1"
    title, note1, note2 = second.blocks
    assert title.type == "paragraph_title"
    assert inline_text(title.content) == "结束[C1]余文[C2]"
    assert inline_urls(title.content) == ["#word-comment-1", f"#{note1.anchor}", "#word-comment-1", f"#{note2.anchor}"]
    assert len({first.blocks[0].anchor, title.anchor, note1.anchor, note2.anchor}) == 4
    assert inline_urls(note1.content) == inline_urls(note2.content) == [f"#{title.anchor}"]
    assert [inline_text(n.content) for n in (note1, note2)] == ["[C1] 相同", "[C2] 相同"]


@pytest.mark.parametrize("fallback", [False, True])
def test_docx_table_and_list_only_link_to_notes(monkeypatch, fallback: bool) -> None:
    """实际列表项及两条 Mammoth 表格路径保留前向链接，不臆造回跳目标。"""
    if fallback:
        monkeypatch.setattr(DocxConverter, "_preparse_tables_with_mammoth", lambda *_: [])
    data = _docx(
        '<w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr>'
        f"<w:r><w:t>列表</w:t></w:r>{_ref(2)}</w:p>"
        '<w:tbl><w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid><w:tr><w:tc><w:p>'
        f"<w:moveFrom><w:r><w:t>移出</w:t></w:r>{_ref(1)}</w:moveFrom>"
        f"<w:moveTo><w:r><w:t>单元格</w:t></w:r>{_ref(3)}</w:moveTo><w:r><w:t>后文</w:t></w:r>"
        "</w:p></w:tc></w:tr></w:tbl>",
        _note(3, "表格意见") + _note(2, "列表意见") + _note(1, "已移出"),
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    items, table, first, second = middle.pages[0].blocks
    assert items.type == "list" and table.type == "table"
    assert inline_urls(items.content[0].content) == [f"#{first.anchor}"]
    assert f'单元格<a href="#{second.anchor}"><sup>[C2]</sup></a>后文' in table.body.content
    assert "移出" not in table.body.content
    assert [inline_text(n.content) for n in (first, second)] == ["[C1] 列表意见", "[C2] 表格意见"]
    assert not inline_urls(first.content) and not inline_urls(second.content)


def test_docx_missing_deleted_empty_and_duplicate_comments() -> None:
    """残缺批注、重复记录与删除内容不产生悬空上标，也不占用有效编号。"""
    data = _docx(
        f"<w:p><w:del>{_ref(1)}</w:del><w:moveFrom>{_ref(2)}</w:moveFrom>"
        f"<w:r><w:t>正文</w:t></w:r>{_ref(99)}{_ref(3)}{_ref(4)}{_ref(4)}</w:p>",
        _note(1, "删除") + _note(2, "移出") + _note(3, " ") + _note(4, "保留") + _note(4, "重复") + _note(5, "孤立"),
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    body, note = middle.pages[0].blocks
    assert inline_text(body.content) == "正文[C1]"
    assert inline_text(note.content) == "[C1] 保留"


def test_docx_deleted_reply_does_not_reappear_in_visible_thread() -> None:
    """只有删除区域引用的回复不随主批注泄露，损坏的书签也不能导致整篇转换失败。"""
    data = _docx(
        '<w:p><w:bookmarkStart w:id="1" w:name="bad&lt;name"/>'
        f"<w:r><w:t>正文</w:t></w:r>{_ref(1)}<w:del>{_ref(2)}</w:del></w:p>",
        _note(1, "保留") + _note(2, "删除意见"),
        '<w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000001"/>',
    )
    middle, model = analyze_native_test_document(data, file_suffix="docx")
    body, note = middle.pages[0].blocks
    assert inline_urls(body.content) == [f"#{note.anchor}"]
    assert not inline_urls(note.content)
    assert inline_text(note.content) == "[C1] 保留"
    assert "删除意见" not in model.to_json()


def test_only_rendered_references_consume_numbers() -> None:
    """忽略未投影的段落后，单元格和下一段仍按实际可见顺序连续编号。"""
    data = _docx(
        f"<w:customXml><w:p>{_ref(1)}</w:p></w:customXml>"
        '<w:tbl><w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid><w:tr><w:tc>'
        f"<w:p><w:r><w:t>表格</w:t></w:r>{_ref(2)}</w:p></w:tc></w:tr></w:tbl>"
        f"<w:p><w:r><w:t>正文</w:t></w:r>{_ref(3)}</w:p>",
        _note(1, "无引用") + _note(2, "表内") + _note(3, "表外"),
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    table, text, first, second = middle.pages[0].blocks
    assert f'<a href="#{first.anchor}"><sup>[C1]</sup></a>' in table.body.content
    assert inline_text(text.content) == "正文[C2]" and inline_urls(text.content) == [f"#{second.anchor}"]
    assert [inline_text(n.content) for n in (first, second)] == ["[C1] 表内", "[C2] 表外"]


def test_docx_invalid_threads_and_converter_reuse() -> None:
    """相互引用时不猜测父子关系，复用转换器也不沿用上一份文件的编号和内容。"""
    data = _docx(
        f"<w:p>{_ref(2)}{_ref(1)}</w:p>",
        _note(1, "one") + _note(2, "two"),
        '<w15:commentEx w15:paraId="00000001" w15:paraIdParent="00000002"/>'
        '<w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000001"/>',
    )
    converter = DocxConverter()
    converter.convert(BytesIO(data))
    assert [inline_text(b["content"]) for b in converter.pages[0]] == ["[C1][C2]", "[C1] two", "[C2] one"]
    converter.convert(BytesIO(_docx(f"<w:p>{_ref(1)}</w:p>", _note(1, "next"))))
    assert [inline_text(b["content"]) for b in converter.pages[0]] == ["[C1]", "[C1] next"]
    converter.convert(BytesIO(_docx(f"<w:p><w:r><w:t>正文</w:t></w:r>{_ref(1)}</w:p>", "<broken")))
    assert [inline_text(b["content"]) for b in converter.pages[0]] == ["正文"]


def test_doc_comments_use_utf16_section_and_separate_footnote_numbers() -> None:
    """二进制 DOC 按 UTF-16 CP 对齐，主批注与回复合并且不挤占普通脚注编号。"""
    first = "合同😀\x02期限15天\x05\x05。\r"
    text = first + "付款期限\x05。\r"
    data = build_doc(
        text,
        footnote_text="原脚注\r",
        section_ends=[utf16_cp(first), utf16_cp(text)],
        comments=[("甲", "确认日期\r签约前", None), ("乙", "已确认", 0), ("", "确认日期", None)],
    )
    middle, _ = analyze_native_test_document(data, file_suffix="doc")
    body, old_note, note = middle.pages[0].blocks
    tail, last = middle.pages[1].blocks
    assert inline_text(body.content) == "合同😀[1]期限15天[C1]。"
    assert inline_text(old_note.content) == "[1] 原脚注"
    assert inline_text(note.content) == "[C1] 甲　确认日期\n签约前\n乙　已确认"
    assert inline_text(tail.content) == "付款期限[C2]。"
    assert inline_text(last.content) == "[C2] 确认日期"
    for source, target in ((body, note), (tail, last)):
        assert inline_urls(source.content) == [f"#{target.anchor}"]
        assert inline_urls(target.content) == [f"#{source.anchor}"]


def test_doc_comments_preserve_field_results_and_skip_deleted_text() -> None:
    """压缩的批注 story 仅输出域结果，删除修订隐藏上标及内容。"""
    fields = [("A", "Date \x13 DATE \x14May\x15", None)]
    data = build_doc("Body\x05\r", compressed=True, comments=fields)
    middle, _ = analyze_native_test_document(data, file_suffix="doc")
    assert inline_text(middle.pages[0].blocks[-1].content) == "[C1] A　Date May"
    deleted = build_doc("Body\x05\r", comments=fields, piece_prm=b"\x00\x08\x01")
    _, model = analyze_native_test_document(deleted, file_suffix="doc")
    assert model.pages == [[]]


@pytest.mark.parametrize("suffix", ["doc", "docx"])
def test_existing_field_does_not_claim_comment_from_next_section(suffix: str) -> None:
    """前一节复杂域与批注默认锚点同名时，脚注和回跳必须属于实际引用所在节。"""
    instruction = r' HYPERLINK \l "word-comment-1" '
    if suffix == "doc":
        first = f"\x13{instruction}\x14原链接\x15\r"
        text = first + "正文\x05\r"
        data = build_doc(text, section_ends=[utf16_cp(first), utf16_cp(text)], comments=[("甲", "意见", None)])
    else:
        data = _docx(
            '<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:fldChar w:fldCharType="begin"/></w:r>'
            f"<w:r><w:instrText>{instruction}</w:instrText></w:r>"
            '<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>原链接</w:t></w:r>'
            '<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>'
            f"<w:p><w:r><w:t>正文</w:t></w:r>{_ref(1)}</w:p>",
            _note(1, "意见", "甲"),
        )
    middle, model = analyze_native_test_document(data, file_suffix=suffix)
    (original,) = middle.pages[0].blocks
    body, note = middle.pages[1].blocks
    assert inline_urls(original.content) == ["#word-comment-1"]
    assert note.anchor != "word-comment-1"
    assert inline_urls(body.content) == [f"#{note.anchor}"]
    assert inline_urls(note.content) == [f"#{body.anchor}"]
    assert "word-comment-pending-" not in model.to_json()


def test_doc_comments_inside_hyperlink_keep_their_target() -> None:
    """超链接字段内的批注使用独立目标，左右原文仍跳转到字段指定的地址。"""
    data = build_doc('\x13 HYPERLINK "https://example.org" \x14左\x05右\x15\r', comments=[("甲", "意见", None)])
    middle, _ = analyze_native_test_document(data, file_suffix="doc")
    body, note = middle.pages[0].blocks
    assert inline_text(body.content) == "左[C1]右"
    assert inline_urls(body.content) == ["https://example.org", f"#{note.anchor}", "https://example.org"]


def test_doc_comment_table_reference_has_no_backlink() -> None:
    """二进制 DOC 单元格引用在表格 HTML 中定位，脚注不回跳到无锚点的表格。"""
    data = build_doc("cell\x05\x07", comments=[("甲", "意见", None)])
    middle, _ = analyze_native_test_document(data, file_suffix="doc")
    table, note = middle.pages[0].blocks
    assert table.type == "table"
    assert f'cell<a href="#{note.anchor}"><sup>[C1]</sup></a>' in table.body.content
    assert not inline_urls(note.content)


def test_thread_replies_keep_line_breaks_in_exports() -> None:
    """多段批注与回复在重排 PDF、LaTeX、结构化内容中均保留独立行。"""
    middle, _ = analyze_native_test_document(_thread_docx(), file_suffix="docx")
    pdf = PdfReader(BytesIO(render_pdf(middle)))
    assert "请确认\n李四" in pdf.pages[0].extract_text()
    assert len(pdf.pages[0]["/Annots"]) == 2
    latex = render_latex(middle)
    assert r"请确认\DocVortexLineBreak{}\textbf{李四}" in latex
    assert latex.count(r"\hyperlink{") == 2
    note = render_structured_content(middle)["pages"][0]["blocks"][-1]
    assert note["type"] == "page_footnote" and note["anchor"] == "word-comment-1"
    assert "请确认\n**李四**" in note["content"]


@pytest.mark.parametrize("suffix", ["doc", "docx"])
def test_word_comment_export_links(suffix: str) -> None:
    """核验 Markdown、HTML、EPUB 和导出 DOCX 的实际书签目标。"""
    data = _thread_docx() if suffix == "docx" else build_doc("正文\x05\r", comments=[("甲", "请确认", None)])
    middle, _ = analyze_native_test_document(data, file_suffix=suffix)
    body, note = middle.pages[0].blocks
    markdown = render_markdown(middle)
    for anchor in (body.anchor, note.anchor):
        assert f"#{anchor}" in markdown and markdown.count(f'id="{anchor}"') == 1
    with ZipFile(BytesIO(render_epub(middle))) as archive:
        epub = archive.read(next(name for name in archive.namelist() if name.endswith("content.xhtml")))
    for soup in (BeautifulSoup(render_html(middle), "html.parser"), BeautifulSoup(epub, "xml")):
        links = soup.select('a[href^="#"]')
        assert len(links) == 2
        assert all(len(soup.find_all(id=link["href"][1:])) == 1 for link in links)
    with ZipFile(BytesIO(render_docx(middle))) as archive:
        root = etree.fromstring(archive.read("word/document.xml"))
    targets = [node.get(qn("w:anchor")) for node in root.iter(qn("w:hyperlink"))]
    bookmarks = [node.get(qn("w:name")) for node in root.iter(qn("w:bookmarkStart"))]
    assert len(set(targets)) == 2 and all(bookmarks.count(target) == 1 for target in targets)
