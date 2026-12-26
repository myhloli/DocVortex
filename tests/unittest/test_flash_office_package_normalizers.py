from __future__ import annotations

import xml.etree.ElementTree as ET
from io import BytesIO
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

import docx
import pytest
from docx.oxml import parse_xml
from docx.oxml.ns import nsdecls
from lxml import etree

import docvortex
from docvortex.analyzers.native.office.docx.package_normalizer import normalize_docx_package
from docvortex.analyzers.native.office.pptx.package_normalizer import normalize_pptx_package
from docvortex.analyzers.native.office.xlsx.package_normalizer import normalize_xlsx_package

_PACKAGE_RELATIONSHIPS_NS = "http://schemas.openxmlformats.org/package/2006/relationships"


_SPREADSHEETML_NS = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"


def _zip_bytes(members: dict[str, bytes]) -> bytes:
    """把合成成员写成确定性的 OOXML 测试包。"""
    output = BytesIO()
    with ZipFile(output, "w", ZIP_DEFLATED) as archive:
        for name, data in members.items():
            archive.writestr(name, data)
    return output.getvalue()


def test_docx_normalizer_removes_missing_internal_relationship() -> None:
    """验证 DOCX 仍删除指向缺失成员的内部 relationship。"""
    relationships = f"""
        <Relationships xmlns="{_PACKAGE_RELATIONSHIPS_NS}">
          <Relationship Id="rId1" Type="urn:test" Target="word/missing.xml"/>
        </Relationships>
    """.encode()
    source = _zip_bytes(
        {
            "[Content_Types].xml": b"<Types/>",
            "_rels/.rels": relationships,
        }
    )

    normalized = normalize_docx_package(source)

    with ZipFile(BytesIO(normalized)) as archive:
        root = etree.fromstring(archive.read("_rels/.rels"))
    assert list(root) == []


def test_pptx_normalizer_translates_strict_ooxml_uri() -> None:
    """验证 PPTX 仍把 Strict PresentationML URI 转为 Transitional URI。"""
    strict_uri = b"http://purl.oclc.org/ooxml/presentationml/main"
    transitional_uri = b"http://schemas.openxmlformats.org/presentationml/2006/main"
    source = _zip_bytes({"ppt/presentation.xml": b'<p:presentation xmlns:p="' + strict_uri + b'"/>'})

    normalized = normalize_pptx_package(source)

    with ZipFile(BytesIO(normalized)) as archive:
        presentation = archive.read("ppt/presentation.xml")
    assert strict_uri not in presentation
    assert transitional_uri in presentation


def test_xlsx_normalizer_fills_empty_style_fill() -> None:
    """验证 XLSX 仍为空 fill 补充 patternFill。"""
    styles = f"""
        <styleSheet xmlns="{_SPREADSHEETML_NS}">
          <fills count="1"><fill/></fills>
        </styleSheet>
    """.encode()
    source = _zip_bytes({"xl/styles.xml": styles})

    normalized = normalize_xlsx_package(source)

    with ZipFile(BytesIO(normalized)) as archive:
        root = ET.fromstring(archive.read("xl/styles.xml"))
    pattern_fill = root.find(f".//{{{_SPREADSHEETML_NS}}}patternFill")
    assert pattern_fill is not None


def _word_run(text: str, properties: str = "") -> str:
    """生成一个保留空白的 Word run。"""
    return f'<w:r>{properties}<w:t xml:space="preserve">{text}</w:t></w:r>'


def _word_ruby(base: str, reading: str) -> str:
    """生成 Word“拼音指南”写出的 ruby 内容，base 为一个或多个 run。"""
    return (
        '<w:ruby><w:rubyPr><w:rubyAlign w:val="distributeSpace"/><w:hps w:val="10"/></w:rubyPr>'
        f"<w:rt>{_word_run(reading)}</w:rt><w:rubyBase>{base}</w:rubyBase></w:ruby>"
    )


def _docx_with_body(body: str) -> bytes:
    """把正文 XML 放进 python-docx 默认模板。"""
    document = docx.Document()
    fragment = parse_xml(f"<w:body {nsdecls('w')}>{body}</w:body>")
    for index, element in enumerate(list(fragment)):
        document.element.body.insert(index, element)
    output = BytesIO()
    document.save(output)
    return output.getvalue()


_RUBY_SENTENCE = _word_run("学习") + f"<w:r>{_word_ruby(_word_run('汉字'), 'hànzì')}</w:r>" + _word_run("的读音")


@pytest.mark.parametrize(
    ("body", "expected"),
    [
        (f"<w:p>{_RUBY_SENTENCE}</w:p>", "学习汉字的读音"),
        (f'<w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr>{_RUBY_SENTENCE}</w:p>', "- 学习汉字的读音"),
        (f'<w:p><w:hyperlink w:anchor="a">{_RUBY_SENTENCE}</w:hyperlink></w:p>', "[学习汉字的读音](#a)"),
        (
            '<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>'
            f"<w:tr><w:tc><w:tcPr/><w:p>{_RUBY_SENTENCE}</w:p></w:tc></w:tr></w:tbl>",
            "| 学习汉字的读音 |",
        ),
    ],
    ids=["paragraph", "list", "hyperlink", "table"],
)
def test_docx_phonetic_guide_keeps_base_text(tmp_path, body: str, expected: str) -> None:
    """验证带拼音指南的文字保留原文，且注音不混入正文。"""
    source = tmp_path / "ruby.docx"
    source.write_bytes(_docx_with_body(body))
    output = tmp_path / "ruby.md"

    docvortex.parse(source).export(output, output_format="markdown")

    markdown = output.read_text(encoding="utf-8")
    assert expected in markdown.splitlines()
    assert "hànzì" not in markdown


@pytest.mark.parametrize("encoding", ["UTF-8", "UTF-16"])
def test_docx_phonetic_guide_in_relocated_document(tmp_path: Path, encoding: str) -> None:
    """验证 word/ 目录外的 UTF-8、UTF-16 正文也保留注音原文。"""
    fixture = Path(__file__).resolve().parents[1] / "fixtures/docx/handmade-altpath.docx"
    with ZipFile(fixture) as archive:
        members = {name: archive.read(name) for name in archive.namelist()}
    root = etree.fromstring(members["content/main.xml"])
    root.find("{*}body").append(parse_xml(f"<w:p {nsdecls('w')}>{_RUBY_SENTENCE}</w:p>"))
    members["content/main.xml"] = etree.tostring(root, encoding=encoding, xml_declaration=True)
    source = tmp_path / "relocated.docx"
    source.write_bytes(_zip_bytes(members))
    output = tmp_path / "relocated.md"

    docvortex.parse(source).export(output, output_format="markdown")

    assert "学习汉字的读音" in output.read_text(encoding="utf-8").splitlines()


def test_docx_normalizer_unwraps_ruby_in_run_order() -> None:
    """验证 ruby 前后的同 run 内容保持顺序，外层与 base run 的格式都保留。"""
    bold = "<w:rPr><w:b/></w:rPr>"
    italic = "<w:rPr><w:i/></w:rPr>"
    base = _word_run("漢", bold) + _word_run("字")
    body = f"<w:p><w:r>{italic}<w:t>A</w:t>{_word_ruby(base, 'かんじ')}<w:t>B</w:t></w:r></w:p>"

    document = docx.Document(BytesIO(normalize_docx_package(_docx_with_body(body))))

    runs = document.paragraphs[0].runs
    assert [(run.text, run.bold, run.italic) for run in runs] == [
        ("A", None, True),
        ("漢", True, None),
        ("字", None, None),
        ("B", None, True),
    ]


def test_docx_normalizer_leaves_package_without_ruby_unchanged() -> None:
    """验证没有 ruby 的正常文档不会被重写。"""
    source = _docx_with_body(f"<w:p>{_word_run('ruby')}</w:p>")

    assert normalize_docx_package(source) == source
