"""处理 Pages 正文和页面布局两种文档模式，按锚点与画布位置安排对象。"""

from __future__ import annotations

from collections.abc import Callable

from docvortex.content.spans import text_spans
from docvortex.errors import DocumentError, ResourceLimitError
from docvortex.result import Diagnostic
from docvortex.schema import BlockType, VISUAL_TYPE_MAPPING

from ..._shared.xycut import sort_entries
from .text import Block, _MAX_PAGES, storage_blocks, storage_pages


def _reading_order(identifiers: list[int], elements: dict) -> list[int]:
    """沿用幻灯片的 XYCut 分栏。避免对大量碎形状做高开销递归切分。"""
    entries = []
    for identifier in identifiers:
        element = elements.get(str(identifier), {})
        x, y, width, height = (element.get(name) or 0 for name in ("x", "y", "width", "height"))
        entries.append({"id": identifier, "bbox": (x, y, x + width, y + height)})
    entries.sort(key=lambda entry: (entry["bbox"][1], entry["bbox"][0]))
    ordered = sort_entries(entries) if len(entries) <= 256 else entries
    return [entry["id"] for entry in ordered]


def pages_document(
    text: dict, elements: dict, emit: Callable[[int], list[Block]], diagnostics: list[Diagnostic]
) -> list[list[Block]]:
    """只遍历正文和画布可达对象，排除母版、未引用的文字存储及隐藏正文。"""
    storages = text["storages"]
    emitted_notes: set[int] = set()
    contents = text.get("contents", {}).copy()
    captions = text.get("captions", {}).copy()

    def inline_object(identifier: int) -> list[Block]:
        """只投影当前对象的可见题注或已排好版的目录文字，避免从全局样式表重复生成。"""
        target = contents.pop(str(identifier), None)
        if target is not None:
            entries = storages.get(str(target), {}).get("text", "").splitlines()
            leaves = [{"type": BlockType.TEXT, "content": text_spans(line)} for line in entries if line.strip()]
            return [{"type": BlockType.INDEX, "ilevel": 0, "content": leaves}] if leaves else []
        blocks = emit(identifier)
        caption = storages.get(str(captions.pop(str(identifier), None)))
        if caption:
            owner = elements.get(str(identifier), {}).get("kind")
            kind = VISUAL_TYPE_MAPPING.get(owner, {}).get("caption", BlockType.TEXT)
            for block in storage_blocks({**caption, "list": []}):
                blocks.append({"type": kind, "content": block["content"]})
        return blocks

    def note(identifier: int) -> list[Block]:
        """脚注只取所引用的正文，引用标记不冒充自动编号。"""
        if identifier in emitted_notes:
            return []
        emitted_notes.add(identifier)
        storage = storages.get(str(identifier))
        if storage is None:
            diagnostics.append(Diagnostic("missing_footnote", "Pages footnote body is missing"))
            return []
        return [
            {"type": BlockType.PAGE_FOOTNOTE, "content": block["content"]} for block in storage_blocks({**storage, "list": []})
        ]

    # 同一文字串可跨多个框排版，仅在原始流的第一个存在的框中输出。
    for thread in text["threads"]:
        boxes = [elements[str(identifier)] for identifier in thread["boxes"] if str(identifier) in elements]
        if boxes and str(thread["storage"]) in storages:
            boxes[0]["text"] = thread["storage"]
            for box in boxes[1:]:
                box["text"] = None

    floating: dict[int, list[int]] = {}
    for key, item in elements.items():
        if item.get("page") is not None:
            floating.setdefault(item["page"], []).append(int(key))

    pages: list[list[Block]] = [[]]
    if text["layout"]:
        count = max(len(text["sections"]), max(floating, default=0) + 1)
        if count > _MAX_PAGES:
            raise ResourceLimitError("Pages layout exceeds the logical page limit")
        pages = [[] for _ in range(count)]
    else:
        body = storages.get(str(text["body"]))
        if body is None:
            raise DocumentError("open_failed", "Pages body storage is missing")
        # 部分单页海报的正文仅由对象锚点组成，此时浮动标题和锚定栏应在同一画布排序。
        if floating.keys() == {0} and "\f" not in body["text"] and not body["text"].replace("\ufffc", "").strip():
            floating[0].extend(target for _, target in body.get("attachments", ()) if target is not None)
        else:
            pages = storage_pages(body, emit=inline_object, note=note)

    for page, identifiers in sorted(floating.items()):
        # 文字处理模式缺少物理分页信息，浮动对象按原页序保存在最近可用的逻辑页。
        for identifier in _reading_order(identifiers, elements):
            pages[min(page, len(pages) - 1)].extend(inline_object(identifier))
    return pages
