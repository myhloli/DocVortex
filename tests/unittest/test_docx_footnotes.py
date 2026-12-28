"""DOCX 普通脚注的引用、编号及逻辑页归属。"""

from io import BytesIO

from docx import Document
from docx.opc.constants import CONTENT_TYPE, RELATIONSHIP_TYPE
from docx.opc.packuri import PackURI
from docx.opc.part import Part
from docx.oxml import parse_xml
from docx.oxml.ns import nsdecls

from _native_test_utils import analyze_native_test_document
from _span_test_utils import inline_text, inline_urls
from docvortex.render import render_markdown
from docvortex.schema import PageFootnoteBlock


def _docx(body: str, notes: str, comments: str = "") -> bytes:
    """通过包关系指定脚注部件，避免依赖固定文件名。"""
    doc = Document()
    for i, node in enumerate(parse_xml(f"<w:body {nsdecls('w')}>{body}</w:body>")):
        doc.element.body.insert(i, node)
    xml = f"<w:footnotes {nsdecls('w')}>{notes}</w:footnotes>"
    part = Part(PackURI("/notes/sources.xml"), CONTENT_TYPE.WML_FOOTNOTES, xml.encode(), doc.part.package)
    doc.part.relate_to(part, RELATIONSHIP_TYPE.FOOTNOTES)
    if comments:
        xml = f"<w:comments {nsdecls('w')}>{comments}</w:comments>"
        part = Part(PackURI("/word/comments.xml"), CONTENT_TYPE.WML_COMMENTS, xml.encode(), doc.part.package)
        doc.part.relate_to(part, RELATIONSHIP_TYPE.COMMENTS)
    output = BytesIO()
    doc.save(output)
    return output.getvalue()


def test_docx_footnotes_link_by_id_and_number_by_reference_order() -> None:
    """同段多个上标保留位置，脚注编号与部件顺序及 w:id 无关。"""
    data = _docx(
        '<w:p><w:r><w:t>Models</w:t><w:footnoteReference w:id="9"/><w:t>, data</w:t></w:r>'
        '<w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:t>.</w:t></w:r></w:p>',
        '<w:footnote w:id="1" w:type="continuationNotice"><w:p><w:r><w:t>Continued</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="2" w:type="normal"><w:p><w:r><w:footnoteRef/><w:t> Data source</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="9"><w:p><w:r><w:footnoteRef/><w:tab/><w:t>Deep</w:t><w:noBreakHyphen/><w:t>learning</w:t>'
        "</w:r></w:p><w:p><w:r><w:t>Second line</w:t></w:r></w:p></w:footnote>",
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    blocks = middle.pages[0].blocks
    assert inline_text(blocks[0].content) == "Models[1], data[2]."
    body, first, second = blocks
    assert isinstance(first, PageFootnoteBlock) and isinstance(second, PageFootnoteBlock)
    assert first.anchor and second.anchor and first.anchor != second.anchor
    assert inline_urls(body.content) == [f"#{first.anchor}", f"#{second.anchor}"]
    assert body.content[1].content[0].styles == ["superscript"]
    assert inline_text(first.content) == "[1] Deep-learning\nSecond line"
    assert inline_text(second.content) == "[2] Data source"


def test_docx_visible_footnotes_share_numbering_across_tables_and_sections() -> None:
    """删除和未引用的脚注不占编号，表格和正文的脚注落在各自的逻辑页。"""
    data = _docx(
        '<w:tbl><w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid><w:tr><w:tc>'
        '<w:p><w:r><w:t>Cell</w:t><w:footnoteReference w:id="6"/></w:r></w:p></w:tc></w:tr></w:tbl>'
        "<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>End</w:t></w:r></w:p>"
        '<w:p><w:del><w:r><w:footnoteReference w:id="3"/></w:r></w:del>'
        '<w:r><w:t>Body</w:t><w:footnoteReference w:id="4"/></w:r></w:p>',
        '<w:footnote w:id="3"><w:p><w:r><w:t>Deleted</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="4"><w:p><w:r><w:t>Body note</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="6"><w:p><w:r><w:t>Cell note</w:t></w:r></w:p></w:footnote>',
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    table, _, first = middle.pages[0].blocks
    body, second = middle.pages[1].blocks
    assert f'<a href="#{first.anchor}"><sup>[1]</sup></a>' in table.body.content
    assert inline_text(body.content) == "Body[2]"
    assert inline_urls(body.content) == [f"#{second.anchor}"]
    assert [inline_text(note.content) for note in (first, second)] == ["[1] Cell note", "[2] Body note"]


def test_docx_footnote_and_comment_with_same_id_keep_separate_links() -> None:
    """同 ID 的批注和脚注各自编号，导出链接不占用原文书签。"""
    data = _docx(
        '<w:p><w:bookmarkStart w:id="5" w:name="footnote-2"/><w:r><w:t>Source</w:t></w:r>'
        '<w:r><w:commentReference w:id="2"/></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>',
        '<w:footnote w:id="2"><w:p><w:r><w:t>Paper</w:t></w:r></w:p></w:footnote>',
        '<w:comment w:id="2" w:author=""><w:p><w:r><w:t>Review</w:t></w:r></w:p></w:comment>',
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    body, comment, note = middle.pages[0].blocks
    assert inline_text(body.content) == "Source[C1][1]"
    assert inline_text(comment.content) == "[C1] Review"
    assert inline_text(note.content) == "[1] Paper"
    assert body.anchor == "footnote-2" and len({body.anchor, comment.anchor, note.anchor}) == 3
    assert inline_urls(body.content) == [f"#{comment.anchor}", f"#{note.anchor}"]
    markdown = render_markdown(middle)
    assert f"#{note.anchor}" in markdown and markdown.count(f'id="{note.anchor}"') == 1
