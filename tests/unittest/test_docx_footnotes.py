"""DOCX 普通脚注的引用、编号及逻辑页归属。"""

import re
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

from _native_test_utils import analyze_native_test_document
from _span_test_utils import inline_text, inline_urls
from docvortex.analyzers.native.office.docx.docx_converter import DocxConverter
from docvortex.render import render_docx, render_epub, render_html, render_latex, render_markdown, render_pdf
from docvortex.schema import PageFootnoteBlock


def _docx(body: str, notes: str, comments: str = "", *, footnote_path: str = "/notes/sources.xml") -> bytes:
    """通过包关系指定脚注部件，避免依赖固定文件名。"""
    doc = Document()
    for i, node in enumerate(parse_xml(f"<w:body {nsdecls('w')}>{body}</w:body>")):
        doc.element.body.insert(i, node)
    xml = f"<w:footnotes {nsdecls('w')}>{notes}</w:footnotes>"
    part = Part(PackURI(footnote_path), CONTENT_TYPE.WML_FOOTNOTES, xml.encode(), doc.part.package)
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
    assert (first.anchor, second.anchor) == ("footnote-1", "footnote-2")
    assert body.anchor == "footnote-ref-1"
    assert inline_urls(first.content) == inline_urls(second.content) == ["#footnote-ref-1"]
    assert inline_urls(body.content) == [f"#{first.anchor}", f"#{second.anchor}"]
    assert body.content[1].content[0].styles == ["superscript"]
    assert inline_text(first.content) == "[1] Deep-learning\nSecond line"
    assert inline_text(second.content) == "[2] Data source"


@pytest.mark.parametrize("fallback", [False, True])
def test_docx_visible_footnotes_share_numbering_across_tables_and_sections(monkeypatch, fallback: bool) -> None:
    """仅可见引用跨节连续编号，列表及两条表格解析路径都只保留前向链接。"""
    if fallback:
        monkeypatch.setattr(DocxConverter, "_preparse_tables_with_mammoth", lambda *_: [])
    data = _docx(
        '<w:customXml><w:p><w:r><w:footnoteReference w:id="8"/></w:r></w:p></w:customXml>'
        '<w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr>'
        '<w:r><w:t>Item</w:t><w:footnoteReference w:id="5"/></w:r></w:p>'
        '<w:tbl><w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid><w:tr><w:tc>'
        '<w:p><w:r><w:t>Cell</w:t><w:footnoteReference w:id="6"/></w:r></w:p></w:tc></w:tr></w:tbl>'
        "<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>End</w:t></w:r></w:p>"
        '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr>'
        '<w:del><w:r><w:footnoteReference w:id="3"/></w:r></w:del>'
        '<w:r><w:rPr><w:vanish/></w:rPr><w:footnoteReference w:id="7"/></w:r>'
        '<w:r><w:t>Title</w:t><w:footnoteReference w:id="4"/></w:r></w:p>',
        '<w:footnote w:id="2"><w:p><w:r><w:t>Unused</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="3"><w:p><w:r><w:t>Deleted</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="4"><w:p><w:r><w:t>Title note</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="5"><w:p><w:r><w:t>Item note</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="6"><w:p><w:r><w:t>Cell note</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="7"><w:p><w:r><w:t>Hidden</w:t></w:r></w:p></w:footnote>'
        '<w:footnote w:id="8"><w:p><w:r><w:t>Skipped</w:t></w:r></w:p></w:footnote>',
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    items, table, _, first, second = middle.pages[0].blocks
    title, third = middle.pages[1].blocks
    assert items.type == "list" and table.type == "table" and title.type == "paragraph_title"
    assert (first.anchor, second.anchor, third.anchor) == ("footnote-1", "footnote-2", "footnote-3")
    assert inline_text(items.content[0].content).endswith("Item[1]")
    assert inline_urls(items.content[0].content) == ["#footnote-1"]
    assert 'Cell<a href="#footnote-2"><sup>[2]</sup></a>' in table.body.content
    assert not inline_urls(first.content) and not inline_urls(second.content)
    assert inline_text(title.content) == "Title[3]" and inline_urls(title.content) == ["#footnote-3"]
    assert title.anchor == "footnote-ref-3" and inline_urls(third.content) == ["#footnote-ref-3"]
    assert [inline_text(n.content) for n in (first, second, third)] == ["[1] Item note", "[2] Cell note", "[3] Title note"]


@pytest.mark.parametrize("fallback", [False, True])
@pytest.mark.parametrize(
    ("part", "unmatched"),
    [
        ("mixed", '<w:footnoteReference w:id="99"/>'),
        ("empty", "<w:footnoteReference/>"),
        ("broken", '<w:footnoteReference w:id="99"/>'),
    ],
)
def test_docx_skipped_table_footnotes_leave_no_links(monkeypatch, fallback: bool, part: str, unmatched: str) -> None:
    """两条表格路径都不应为跳过的引用生成链接，后续有效脚注仍从 1 开始。"""
    if fallback:
        monkeypatch.setattr(DocxConverter, "_preparse_tables_with_mammoth", lambda *_: [])
    notes = '<w:footnote w:id="2"><w:p/></w:footnote>'
    if part == "mixed":
        notes += (
            '<w:footnote w:id="1"><w:p><w:r><w:t>Hidden</w:t></w:r></w:p></w:footnote>'
            '<w:footnote w:id="3"><w:p><w:r><w:t>Deleted</w:t></w:r></w:p></w:footnote>'
            '<w:footnote w:id="4"><w:p><w:r><w:t>Paper</w:t></w:r></w:p></w:footnote>'
        )
    elif part == "broken":
        notes = "<broken"
    data = _docx(
        '<w:tbl><w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid><w:tr><w:tc><w:p>'
        '<w:r><w:rPr><w:vanish/></w:rPr><w:footnoteReference w:id="1"/></w:r>'
        '<w:del><w:r><w:footnoteReference w:id="3"/></w:r></w:del>'
        f'<w:r><w:t>Ce</w:t><w:footnoteReference w:id="2"/>{unmatched}'
        "<w:t>ll</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"
        '<w:p><w:r><w:t>Body</w:t><w:footnoteReference w:id="4"/></w:r></w:p>',
        notes,
        footnote_path="/word/footnotes.xml",
    )
    converter = DocxConverter()
    converter.convert(BytesIO(data))
    table, body, *footnotes = converter.pages[0]
    if not fallback:
        assert len(converter._mammoth_tables_html) == 1 and converter._mammoth_tables_html[0] is not None
    for html in [table["content"], *converter._mammoth_tables_html]:
        assert BeautifulSoup(html, "html.parser").get_text(strip=True) == "Cell"
        assert "#footnote-" not in html
    if part == "mixed":
        (note,) = footnotes
        assert inline_text(body["content"]) == "Body[1]"
        assert inline_urls(body["content"]) == ["#footnote-1"]
        assert note["anchor"] == "footnote-1" and inline_text(note["content"]) == "[1] Paper"
    else:
        assert inline_text(body["content"]) == "Body" and not footnotes


@pytest.mark.parametrize("bookmark", ["footnote-1", "source"])
def test_docx_footnote_and_comment_with_same_id_keep_separate_links(bookmark: str) -> None:
    """原书签和复杂域目标均不被占用，先引用的批注排在普通脚注之后并共用回链。"""
    data = _docx(
        '<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>'
        r'<w:r><w:instrText> HYPERLINK \l "footnote-1" </w:instrText></w:r>'
        '<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Original</w:t></w:r>'
        '<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>'
        f'<w:p><w:bookmarkStart w:id="5" w:name="{bookmark}"/><w:r><w:t>Source</w:t></w:r>'
        '<w:r><w:commentReference w:id="2"/></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>',
        '<w:footnote w:id="2"><w:p><w:r><w:t>Paper</w:t></w:r></w:p></w:footnote>',
        '<w:comment w:id="2" w:author=""><w:p><w:r><w:t>Review</w:t></w:r></w:p></w:comment>',
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    original, body, note, comment = middle.pages[0].blocks
    assert inline_urls(original.content) == ["#footnote-1"]
    assert inline_text(body.content) == "Source[C1][1]"
    assert inline_text(note.content) == "[1] Paper"
    assert inline_text(comment.content) == "[C1] Review"
    assert body.anchor == bookmark and note.anchor == "footnote-1-2" and comment.anchor == "word-comment-1"
    assert inline_urls(body.content) == [f"#{comment.anchor}", f"#{note.anchor}"]
    assert inline_urls(note.content) == inline_urls(comment.content) == [f"#{bookmark}"]


@pytest.mark.parametrize("broken", ["footnotes", "comments"])
def test_docx_broken_note_part_preserves_other_notes_and_table_preparse(broken: str) -> None:
    """任一部件损坏时，正文、另一类注释和 Mammoth 表格预解析仍然可用。"""
    data = _docx(
        '<w:p><w:r><w:t>Body</w:t><w:footnoteReference w:id="1"/><w:commentReference w:id="1"/></w:r></w:p>'
        '<w:tbl><w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid><w:tr><w:tc>'
        "<w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        "<broken" if broken == "footnotes" else '<w:footnote w:id="1"><w:p><w:r><w:t>Paper</w:t></w:r></w:p></w:footnote>',
        "<broken"
        if broken == "comments"
        else '<w:comment w:id="1" w:author=""><w:p><w:r><w:t>Review</w:t></w:r></w:p></w:comment>',
        footnote_path="/word/footnotes.xml",
    )
    converter = DocxConverter()
    converter.convert(BytesIO(data))
    body, table, note = converter.pages[0]
    label, text = ("[C1]", "Review") if broken == "footnotes" else ("[1]", "Paper")
    assert inline_text(body["content"]) == f"Body{label}"
    assert inline_text(note["content"]) == f"{label} {text}"
    assert inline_urls(body["content"]) == [f"#{note['anchor']}"]
    assert inline_urls(note["content"]) == [f"#{body['anchor']}"]
    assert "Cell" in table["content"]
    assert converter._mammoth_tables_html[0] is not None and "Cell" in converter._mammoth_tables_html[0]


def test_docx_footnote_export_links() -> None:
    """核验六种导出格式中的脚注链接和回链各有唯一的实际目标。"""
    data = _docx(
        '<w:p><w:r><w:t>Source</w:t><w:footnoteReference w:id="9"/></w:r></w:p>',
        '<w:footnote w:id="9"><w:p><w:r><w:t>Paper</w:t></w:r></w:p></w:footnote>',
    )
    middle, _ = analyze_native_test_document(data, file_suffix="docx")
    body, note = middle.pages[0].blocks
    markdown = render_markdown(middle)
    assert f'href="#{note.anchor}"' in markdown and f"](#{body.anchor})" in markdown
    for anchor in (body.anchor, note.anchor):
        assert markdown.count(f'id="{anchor}"') == 1

    with ZipFile(BytesIO(render_epub(middle))) as archive:
        epub = archive.read(next(name for name in archive.namelist() if name.endswith("content.xhtml")))
    for soup in (BeautifulSoup(render_html(middle), "html.parser"), BeautifulSoup(epub, "xml")):
        targets = [link["href"][1:] for link in soup.select('a[href^="#"]')]
        assert len(targets) == len(set(targets)) == 2
        assert all(len(soup.find_all(id=target)) == 1 for target in targets)

    pdf = PdfReader(BytesIO(render_pdf(middle)))
    page = pdf.pages[0]
    destinations = [ref.get_object()["/Dest"] for ref in page["/Annots"]]
    assert len(destinations) == 2 and all(dest[0].idnum == page.indirect_reference.idnum for dest in destinations)
    assert len({dest[3] for dest in destinations}) == 2

    latex = render_latex(middle)
    targets = re.findall(r"\\hyperlink{([^}]+)}", latex)
    assert len(targets) == len(set(targets)) == 2
    assert all(latex.count(r"\hypertarget{" + target + "}") == 1 for target in targets)

    with ZipFile(BytesIO(render_docx(middle))) as archive:
        root = etree.fromstring(archive.read("word/document.xml"))
    targets = [node.get(qn("w:anchor")) for node in root.iter(qn("w:hyperlink"))]
    bookmarks = [node.get(qn("w:name")) for node in root.iter(qn("w:bookmarkStart"))]
    assert len(targets) == len(set(targets)) == 2
    assert all(bookmarks.count(target) == 1 for target in targets)
