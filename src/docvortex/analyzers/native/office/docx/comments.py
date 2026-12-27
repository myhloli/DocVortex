"""读取 DOCX 批注及回复，将正文引用转换为普通的文档内上标链接。"""

from __future__ import annotations

from copy import deepcopy
from dataclasses import replace

from docx.oxml import parse_xml
from docx.text.run import Run
from lxml import etree

from ..opc import WORDPROCESSINGML_NS
from ..word_comments import WordComment, WordComments
from .run_text import _extract_run_text

_W = f"{{{WORDPROCESSINGML_NS}}}"
_PARA_ID = "{http://schemas.microsoft.com/office/word/2010/wordml}paraId"
_W15 = "{http://schemas.microsoft.com/office/word/2012/wordml}"


def _comment_id(element: etree._Element) -> int | None:
    """把批注及引用的十进制 ID 归一化，忽略缺失或损坏的 ID。"""
    try:
        return int(element.get(_W + "id", ""))
    except ValueError:
        return None


def _visible_run(run: etree._Element) -> bool:
    """只接受修订后仍可见的文字和批注引用，跳过删除行与文本框副本。"""
    for ancestor in run.iterancestors():
        if ancestor.tag in {_W + "del", _W + "moveFrom", _W + "txbxContent"}:
            return False
        if ancestor.tag == _W + "tr" and ancestor.find(f"{_W}trPr/{_W}del") is not None:
            return False
    properties = run.find(_W + "rPr")
    return properties is None or not any(
        child.tag in {_W + "vanish", _W + "webHidden"} and child.get(_W + "val") not in {"0", "false", "off"}
        for child in properties
    )


def _reply_parents(extended_xml: bytes | None) -> dict[str, str]:
    """按批注最后一段的 paraId 读取回复关系，已解决状态不影响导出。"""
    if not extended_xml:
        return {}
    try:
        root = etree.fromstring(extended_xml, etree.XMLParser(resolve_entities=False))
    except etree.XMLSyntaxError:
        return {}
    return {
        child.upper(): parent.upper()
        for entry in root.iter(_W15 + "commentEx")
        if (child := entry.get(_W15 + "paraId")) and (parent := entry.get(_W15 + "paraIdParent"))
    }


def _read_comments(xml: bytes, extended_xml: bytes | None) -> dict[int, WordComment]:
    """提取批注可见段落，保留换行和链接文字，不引入图片、域指令或删除内容。"""
    messages = {}
    owners: dict[str, int | None] = {}
    for element in parse_xml(xml).findall(_W + "comment"):
        key = _comment_id(element)
        if key is None or key in messages:
            continue
        lines = []
        para_id = ""
        for paragraph in element.iter(_W + "p"):
            para_id = paragraph.get(_PARA_ID, "").upper()
            line = "".join(
                _extract_run_text(Run(run, paragraph)) for run in paragraph.iter(_W + "r") if _visible_run(run)
            ).strip()
            if line:
                lines.append(line)
        if para_id:
            owners[para_id] = key if para_id not in owners else None
        messages[key] = (element.get(_W + "author", "").strip(), "\n".join(lines), para_id)

    parents = _reply_parents(extended_xml)
    return {
        key: WordComment(author, text, owners.get(parents.get(para_id, "")) if owners.get(para_id) == key else None)
        for key, (author, text, para_id) in messages.items()
    }


def _lift_marker(marker: etree._Element, link: etree._Element) -> None:
    """在引用处拆开 run 或已有超链接，保留两侧文字及格式，避免链接嵌套。"""
    container = marker.getparent()
    props = container.find(_W + "rPr")
    before = etree.Element(container.tag, container.attrib)
    for child in list(marker.itersiblings(preceding=True))[::-1]:
        if child is not props:
            before.append(child)
    if len(before):
        if props is not None:
            before.insert(0, deepcopy(props))
        container.addprevious(before)
    container.remove(marker)
    container.addprevious(link)
    if len(container) == int(props is not None):
        container.getparent().remove(container)


def replace_comment_references(
    main_xml: bytes, comments_xml: bytes, extended_xml: bytes | None, comments: WordComments
) -> bytes | None:
    """按正文引用顺序各输出一次主批注上标，两个表格解析路径共用规范化后的 XML。"""
    messages = _read_comments(comments_xml, extended_xml)
    if not messages:
        return None
    root = etree.fromstring(main_xml, etree.XMLParser(resolve_entities=False))
    # Mammoth 不展开 moveTo，python-docx 也只读取超链接的直属 run。
    # 在两者分流前展开最终可见的行内容器，批注引用才不会跟着移入文字丢失。
    etree.strip_tags(root, _W + "ins", _W + "moveTo")
    comments.reserve(node.get(_W + "name", "") for node in root.iter(_W + "bookmarkStart"))
    comments.reserve(node.get(_W + "anchor", "") for node in root.iter(_W + "hyperlink"))
    visible = {}
    hidden = set()
    for marker in root.iter(_W + "commentReference"):
        key = _comment_id(marker)
        run = marker.getparent()
        if key is None or key not in messages or run.tag != _W + "r":
            continue
        if _visible_run(run):
            visible.setdefault(key, marker)
        else:
            hidden.add(key)
    # 回复可以没有独立上标，但只在删除修订中出现的回复不能随主批注重新导出。
    for key in hidden - visible.keys():
        messages[key] = replace(messages[key], text="")
    comments.load(messages)
    changed = False
    for key, marker in visible.items():
        reference = comments.reference(key)
        if reference is None:
            continue
        label, anchor = reference
        link = etree.Element(_W + "hyperlink", {_W + "anchor": anchor})
        number = etree.SubElement(link, _W + "r")
        props = etree.SubElement(number, _W + "rPr")
        etree.SubElement(props, _W + "vertAlign", {_W + "val": "superscript"})
        etree.SubElement(number, _W + "t").text = label
        _lift_marker(marker, link)
        if link.getparent().tag == _W + "hyperlink":
            _lift_marker(link, link)
        changed = True
    if not changed:
        return None
    return etree.tostring(root, xml_declaration=True, encoding="UTF-8", standalone=True)
