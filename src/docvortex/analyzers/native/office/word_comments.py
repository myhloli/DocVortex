"""将 Word 正文中的普通脚注和批注线程投影为带引用的页面脚注。"""

from __future__ import annotations

from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Iterable, Iterator
from uuid import uuid4

from ....content.links import sanitize_hyperlink_target
from ....content.spans import append_hyperlink_span, append_text_span, text_spans
from ....schema import RAW_CAPTION, BlockType

if TYPE_CHECKING:
    from bs4 import Tag


@dataclass(frozen=True, slots=True)
class WordComment:
    """一条批注或回复；父键来自文件明确记录的回复关系。"""

    author: str
    text: str
    parent: int | None = None


def _group_comments(comments: dict[int, WordComment]) -> dict[int, list[WordComment]]:
    """按源顺序归入主批注，缓存祖先并将断链、环路中的批注独立处理。"""
    roots: dict[int, int] = {}
    for key in comments:
        current = key
        path: set[int] = set()
        while current not in roots:
            if current in path:
                roots.update((item, item) for item in path)
                break
            path.add(current)
            parent = comments[current].parent
            if parent is None or parent not in comments:
                break
            current = parent
        root = roots.get(current, current)
        for item in path:
            roots.setdefault(item, root)

    groups: dict[int, list[WordComment]] = {}
    for key, comment in comments.items():
        if not comment.text:
            continue
        root = roots[key]
        group = groups.setdefault(root, [])
        if key == root:
            group.insert(0, comment)
        else:
            group.append(comment)
    return groups


def _block_links(block: dict[str, Any]) -> Iterator[tuple[str, dict[str, Any] | Tag]]:
    """枚举实际输出的可更新链接，表格只在编号变化时回写单元格 HTML。"""
    content = block.get("content")
    if block["type"] == BlockType.TABLE:
        if isinstance(content, str) and ("#word-comment-" in content or "#footnote-" in content):
            from bs4 import BeautifulSoup

            soup = BeautifulSoup(content, "html.parser")
            changed = False
            for link in soup.find_all("a", href=True):
                href = link["href"]
                yield href, link
                changed |= link["href"] != href
            if changed:
                block["content"] = str(soup)
    elif block["type"] in (BlockType.LIST, BlockType.INDEX):
        for child in content:
            yield from _block_links(child)
    elif isinstance(content, list):
        for span in content:
            if span.get("type") == "hyperlink":
                yield span["url"], span


def _note_content(label: str, target: str | None, group: list[WordComment]) -> list[dict[str, Any]]:
    """合并一组作者和文字，给有有效回跳目标的脚注编号添加链接。"""
    content: list[dict[str, Any]] = []
    append_hyperlink_span(content, text_spans(label), target)
    for index, message in enumerate(group):
        append_text_span(content, "\n" if index else " ")
        if message.author:
            append_text_span(content, message.author, ["bold"])
            append_text_span(content, "　")
        append_text_span(content, message.text)
    return content


class WordComments:
    """为普通脚注和批注独立编号，共用文档内的锚点和上标链接。"""

    def __init__(self) -> None:
        """各文档独立保存已占用的书签和等待挂载的批注。"""
        self._groups: dict[int, list[WordComment]] = {}
        self._reserved: set[str] = set()
        self._pending_comments: dict[str, list[WordComment]] = {}
        self._pending_footnotes: dict[str, str] = {}

    def load(self, comments: dict[int, WordComment]) -> None:
        """预先关联回复，使正文只需按主批注键取一次上标。"""
        self._groups = _group_comments(comments)

    def reserve(self, anchors: Iterable[str]) -> None:
        """预留源文档的书签和内部链接目标，避免覆盖原始跳转。"""
        self._reserved.update(anchor.strip() for anchor in anchors)

    def _anchor(self, name: str) -> str:
        """为批注或回跳段落分配确定且不重名的锚点。"""
        candidate = name
        suffix = 1
        while candidate in self._reserved:
            suffix += 1
            candidate = f"{name}-{suffix}"
        self._reserved.add(candidate)
        return candidate

    def reference(self, key: int) -> tuple[str, str] | None:
        """用仅在解析阶段有效的目标标识合成引用，避免与原文复杂域的链接混淆。"""
        group = self._groups.pop(key, None)
        if not group:
            return None
        number = len(self._pending_comments) + 1
        anchor = f"word-comment-pending-{uuid4().hex}"
        self._pending_comments[f"#{anchor}"] = group
        return f"[C{number}]", anchor

    def footnote_reference(self, text: str) -> tuple[str, str]:
        """暂存普通脚注，待正文投影后按可见引用顺序分配编号和锚点。"""
        anchor = f"footnote-pending-{uuid4().hex}"
        self._pending_footnotes[f"#{anchor}"] = text
        return f"[{len(self._pending_footnotes)}]", anchor

    def is_reference(self, url: str) -> bool:
        """按本次转换登记的地址判断链接是否为脚注或批注上标。"""
        return url in self._pending_comments or url in self._pending_footnotes

    def _note_target(self, block: dict[str, Any], prefix: str, number: int) -> str | None:
        """只有能公开锚点的正文块才建立回链，同段脚注和批注共用已有锚点。"""
        if block["type"] not in (BlockType.TEXT, BlockType.DOC_TITLE, BlockType.PARAGRAPH_TITLE, RAW_CAPTION):
            return None
        if not block.get("anchor"):
            block["anchor"] = self._anchor(f"{prefix}-{number}")
        return sanitize_hyperlink_target(f"#{block['anchor']}", allow_fragment=True)

    def append_notes(self, pages: list[list[dict[str, Any]]]) -> None:
        """只在实际保留引用的逻辑页末尾追加脚注，列表及表格不生成回链。"""
        if not self._pending_comments and not self._pending_footnotes:
            return
        # 复杂域的目标到投影完成才全部可见，先预留原有地址，再为可见上标分配稳定编号。
        self.reserve(
            url[1:]
            for page in pages
            for block in page
            for url, _ in _block_links(block)
            if url.startswith(("#word-comment-", "#footnote-")) and not self.is_reference(url)
        )
        comment_number = 0
        footnote_number = 0
        for page in pages:
            footnotes: list[dict[str, Any]] = []
            comment_notes: list[dict[str, Any]] = []
            for block in page:
                for url, link in _block_links(block):
                    text = self._pending_footnotes.pop(url, None)
                    if text is not None:
                        footnote_number += 1
                        destination = "#" + self._anchor(f"footnote-{footnote_number}")
                        label = f"[{footnote_number}]"
                        target = self._note_target(block, "footnote-ref", footnote_number)
                        content: list[dict[str, Any]] = []
                        append_hyperlink_span(content, text_spans(label), target)
                        append_text_span(content, f" {text}")
                        notes = footnotes
                    else:
                        group = self._pending_comments.pop(url, None)
                        if group is None:
                            continue
                        comment_number += 1
                        destination = "#" + self._anchor(f"word-comment-{comment_number}")
                        label = f"[C{comment_number}]"
                        target = self._note_target(block, "word-comment-ref", comment_number)
                        content = _note_content(label, target, group)
                        notes = comment_notes
                    if isinstance(link, dict):
                        link.update(url=destination, content=text_spans(label, ["superscript"]))
                    else:
                        link["href"] = destination
                        link.string.replace_with(label)
                    notes.append({"type": BlockType.PAGE_FOOTNOTE, "anchor": destination[1:], "content": content})
            page.extend(footnotes)
            page.extend(comment_notes)
