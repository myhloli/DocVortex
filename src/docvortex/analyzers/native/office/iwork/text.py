"""将 iWork 共享文字存储投影为原生标题、列表、富文本和嵌入对象。"""

from __future__ import annotations

import re
from collections.abc import Callable, Iterator
from typing import Any

from docvortex.content.spans import text_spans
from docvortex.errors import ResourceLimitError
from docvortex.schema import BlockType

from ..rich_text import OfficeRichTextSegment, build_rich_text_from_segments

Block = dict[str, Any]
_BREAKS = re.compile(r"[\n\r\x04\x05\f\u2029]")
_CONTROLS = re.compile(r"[\x00-\x08\x0b-\x1f\ufffc]")
_HEADING = re.compile(r"heading\s*([1-5]?)", re.I)
_MAX_PAGES = 10000


def _style(styles: dict, style_id: int | None) -> dict:
    """只在有限的继承链内补齐缺省字段，保留直接格式显式关闭的属性。"""
    resolved: dict = {}
    for _ in range(16):
        style = styles.get(str(style_id))
        if not style:
            break
        for key, value in style.items():
            resolved.setdefault(key, value)
        style_id = style.get("parent")
        if style_id is None:
            break
    return resolved


def _pieces(storage: dict) -> Iterator[tuple[str, dict, dict]]:
    """按 UTF-16 码元合并稀疏属性事件，忽略越界和切开代理对的边界。"""
    raw = storage["text"].encode("utf-16-le")
    events: dict[int, dict] = {0: {}}
    for key in ("paragraph", "depth", "list", "character", "link", "deleted", "attachments", "notes"):
        for index, target in storage.get(key, ()):
            offset = 2 * index
            if offset >= len(raw) or 0xDC <= raw[offset + 1] <= 0xDF:
                continue
            if target is None and key in ("paragraph", "depth", "list"):
                continue
            events.setdefault(offset, {})[key] = target

    starts = sorted(events)
    active: dict = {}
    for start, end in zip(starts, [*starts[1:], len(raw)], strict=True):
        current = events[start]
        active.update(current)
        if not active.get("deleted"):
            yield raw[start:end].decode("utf-16-le"), active, current


def _text_block(segments: list[OfficeRichTextSegment], paragraph: dict) -> Block | None:
    """仅把明确命名的标题样式投影成标题，其余段落保留原始文字及行内样式。"""
    spans = build_rich_text_from_segments(segments, trim_plain_edges=True)
    if not spans:
        return None
    name = paragraph.get("name", "").casefold().split("paragraphstyle-")[-1]
    if name == "title":
        return {"type": BlockType.DOC_TITLE, "level": 1, "content": spans}
    heading = _HEADING.fullmatch(name)
    if heading or name == "chapter":
        level = int(heading.group(1) or 1) + 1 if heading else 2
        return {"type": BlockType.PARAGRAPH_TITLE, "level": level, "content": spans}
    return {"type": BlockType.TEXT, "content": spans}


def _append_paragraph(page: list[Block], block: Block, depth: int, labels: list[int]) -> None:
    """按当前层级的显式项目符号组织连续列表，缺失上级时保守压平层级。"""
    # 标题框常在同一题名中手动换行，同一存储内相邻的题名段共用一级标题。
    if page and page[-1]["type"] == block["type"] == BlockType.DOC_TITLE:
        page[-1]["content"].extend([*text_spans(" "), *block["content"]])
        return
    kind = labels[depth] if depth < len(labels) else 0
    if block["type"] != BlockType.TEXT or kind not in (2, 3):
        page.append(block)
        return
    attribute = "ordered" if kind == 3 else "unordered"
    items = page
    while items and items[-1]["type"] == BlockType.LIST and items[-1]["ilevel"] < depth:
        items = items[-1]["content"]
    if not items or items[-1]["type"] != BlockType.LIST or items[-1]["attribute"] != attribute or items[-1]["ilevel"] != depth:
        items.append({"type": BlockType.LIST, "attribute": attribute, "ilevel": depth, "content": []})
    items[-1]["content"].append(block)


def storage_pages(
    storage: dict,
    *,
    emit: Callable[[int], list[Block]] | None = None,
    note: Callable[[int], list[Block]] | None = None,
) -> list[list[Block]]:
    """按源文档明确分隔符形成逻辑页，把对象放回锚点，页面脚注排在所属页末。"""
    pages: list[list[Block]] = [[]]
    notes: list[Block] = []
    segments: list[OfficeRichTextSegment] = []
    styles = storage.get("styles", {})
    links = storage.get("links", {})

    def flush() -> None:
        """把相邻的行内片段按当前段落样式一次性规范化。"""
        if not segments:
            return
        if block := _text_block(segments, paragraph):
            _append_paragraph(pages[-1], block, state.get("depth", 0), _style(styles, state.get("list")).get("labels", []))
        segments.clear()

    def append_fragment(fragment: str) -> None:
        """过滤对象标记，将软换行保留在段内，避免输出时粘连两侧文字。"""
        if text := _CONTROLS.sub("", fragment):
            segments.append(OfficeRichTextSegment(text.replace("\u2028", "\n"), flags, url))

    for value, state, current in _pieces(storage):
        paragraph = _style(styles, state.get("paragraph"))
        combined = paragraph | _style(styles, state.get("character"))
        flags = [name for name in ("bold", "italic", "underline", "strikethrough") if combined.get(name)]
        if combined.get("script") in (1, 2):
            flags.append("superscript" if combined["script"] == 1 else "subscript")
        url = links.get(str(state.get("link")))
        if emit and current.get("attachments") and value.startswith("\ufffc"):
            flush()
            pages[-1].extend(emit(current["attachments"]))
        if note and current.get("notes") and value.startswith("\x0e"):
            notes.extend(note(current["notes"]))

        start = 0
        for match in _BREAKS.finditer(value):
            append_fragment(value[start : match.start()])
            flush()
            if match[0] in ("\x04", "\f"):
                if len(pages) >= _MAX_PAGES:
                    raise ResourceLimitError("iWork text exceeds the logical page limit")
                pages[-1].extend(notes)
                notes.clear()
                pages.append([])
            start = match.end()
        append_fragment(value[start:])
    flush()
    pages[-1].extend(notes)
    return pages


def storage_blocks(storage: dict, *, emit: Callable[[int], list[Block]] | None = None) -> list[Block]:
    """文本框及演讲者文字的分隔符仅断段，分页由外层画布决定。"""
    return [block for page in storage_pages(storage, emit=emit) for block in page]
