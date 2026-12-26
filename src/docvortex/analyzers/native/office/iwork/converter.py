"""以源文档的画布归属和文字锚点为准，投影 iWork 模型块。"""

from __future__ import annotations

import base64
from html import escape
from io import BytesIO
from zipfile import BadZipFile, ZipFile, ZIP_DEFLATED, ZIP_STORED
from zlib import error as ZlibError

from PIL import Image

from .....content.spans import text_spans
from .....document.iwork import open_iwork, properties, read_member
from .....errors import DocumentError, ResourceLimitError
from .....result import Diagnostic
from .....schema import BlockType, DocumentProperties
from ..image import serialize_office_image
from ..limits import MAX_ASSET_TOTAL_BYTES, MAX_RECORD_DEPTH
from .pages import pages_document
from .tables import numbers_pages, table_blocks
from .text import Block, storage_blocks


def _media_uri(data: bytes, name: str) -> str | None:
    """原样保留可直接导出的位图，单独渲染 iWork 作为图片引用的矢量 PDF 首页。"""
    if data.startswith(b"%PDF"):
        from .....document.pdf import PDFDocument

        with PDFDocument(data, render_max_edge=2048) as pdf:
            data = pdf.render_image(0, image_format="png", scale=2).data
    with Image.open(BytesIO(data), formats=["JPEG", "PNG", "GIF", "WEBP", "TIFF", "BMP"]) as image:
        if image.width * image.height > 64_000_000:
            raise ResourceLimitError("iWork image exceeds pixel limit")
        if image.format in {"PNG", "JPEG", "WEBP"}:
            image.verify()
            return f"data:image/{image.format.lower()};base64,{base64.b64encode(data).decode('ascii')}"
    return serialize_office_image(data, part_name=name)


def _chart(chart: dict) -> list[Block]:
    """保留图表的横纵轴标签与数据，缺少网格时不伪造图像。"""
    if not chart or not chart["rows"]:
        return []
    labels = chart["labels"]
    rows = []
    if columns := chart["columns"]:
        header = ([""] if labels else []) + columns
        rows.append("<tr>" + "".join(f"<th>{escape(label)}</th>" for label in header) + "</tr>")
    for position, row in enumerate(chart["rows"]):
        label = labels[position] if position < len(labels) else ""
        heading = f"<th>{escape(label)}</th>" if labels else ""
        cells = "".join(f"<td>{escape(value)}</td>" for value in row)
        rows.append(f"<tr>{heading}{cells}</tr>")
    return [{"type": BlockType.CHART, "content": "<table>" + "".join(rows) + "</table>"}]


class _Canvas:
    """一次解析只展开可达对象，避免重复引用、循环组和母版内容进入正文。"""

    def __init__(self, package: ZipFile, index: dict, diagnostics: list[Diagnostic]) -> None:
        """共享样式与链接字典，图片按需取用，按文档累计资源预算。"""
        self.package = package
        self.index = index
        self.diagnostics = diagnostics
        self.elements = index["elements"]
        text = index["text"]
        self.storages = text["storages"]
        for storage in self.storages.values():
            storage["styles"] = text["styles"]
            storage["links"] = text["links"]
        self.emitted: set[int] = set()
        self.remaining = MAX_ASSET_TOTAL_BYTES
        self.encoded_bytes = 0
        self.images: dict[str, str | None] = {}

    def _image(self, item: dict) -> list[Block]:
        """按媒体注册表取原图，其次尝试该对象自己的缩略图；视频只取海报。"""
        ids = (item["poster"],) if item["kind"] == "movie" else (item["data"], item["poster"])
        for identifier in ids:
            path = self.index["media"].get(str(identifier))
            if not path or not path.startswith("Data/") or ".." in path.split("/"):
                continue
            info = self.package.NameToInfo.get(path)
            if info is None and not path.isascii():
                # 部分 Apple ZIP 文件省略 UTF-8 标志位，zipfile 会按 CP437 解码文件名。
                info = self.package.NameToInfo.get(path.encode().decode("cp437"))
            if info is None or info.compress_type not in (ZIP_STORED, ZIP_DEFLATED):
                continue
            if path not in self.images:
                if info.file_size > self.remaining:
                    raise ResourceLimitError("iWork media exceeds document budget")
                self.remaining -= info.file_size
                try:
                    self.images[path] = _media_uri(read_member(self.package, info), path)
                except DocumentError:
                    raise
                except (OSError, ValueError, RuntimeError, BadZipFile, ZlibError, Image.DecompressionBombError):
                    self.images[path] = None
            if uri := self.images[path]:
                self.encoded_bytes += len(uri)
                if self.encoded_bytes > MAX_ASSET_TOTAL_BYTES * 4 // 3:
                    raise ResourceLimitError("iWork image references exceed document budget")
                return [{"type": BlockType.IMAGE, "image_base64": uri}]
        self.diagnostics.append(Diagnostic("iwork_missing_image", "Cannot read the referenced image or poster"))
        return []

    def ordered(self, identifiers: list[int]) -> list[int]:
        """按画布纵横位置稳定排序，同坐标对象沿用文档中的顺序。"""

        def position(identifier: int) -> tuple[float, float]:
            """缺少定位数据的对象保留原始相对顺序。"""
            element = self.elements.get(str(identifier), {})
            return element.get("y") or 0, element.get("x") or 0

        return sorted(identifiers, key=position)

    def emit(self, identifier: int, depth: int = 0) -> list[Block]:
        """按引用展开表格、图表、图片、组及文字内容，防止循环引用导致递归失控。"""
        if identifier in self.emitted:
            return []
        if depth >= MAX_RECORD_DEPTH:
            raise ResourceLimitError("iWork object nesting exceeds the depth limit")
        self.emitted.add(identifier)
        key = str(identifier)
        if table := self.index["tables"].get(key):
            try:
                return table_blocks(table, self.diagnostics)
            except DocumentError as exc:
                # 早期表格缺失新单元格存储时仍可保留演示或文章的其他正文。
                if exc.code != "file_type_unsupported" or self.index["suffix"] == "numbers":
                    raise
                self.diagnostics.append(Diagnostic("iwork_unsupported_table", str(exc)))
                return []
        item = self.elements.get(key)
        if not item:
            self.diagnostics.append(Diagnostic("iwork_missing_object", f"Missing drawable {identifier}"))
            return []
        kind = item["kind"]
        if kind == "comment":
            return []
        if kind in ("image", "movie"):
            return self._image(item)
        if kind == "chart":
            blocks = _chart(self.index["charts"].get(key, {}))
            if not blocks:
                self.diagnostics.append(Diagnostic("iwork_missing_chart", "Chart has no readable data grid"))
            return blocks

        def nested(child: int) -> list[Block]:
            """对组与文字附件共用深度限制。"""
            return self.emit(child, depth + 1)

        if kind == "group":
            return [block for child in self.ordered(item["children"]) for block in nested(child)]
        if storage := self.storages.get(str(item["text"])):
            blocks = storage_blocks(storage, emit=nested)
            # 演示中正文框可以继承名为 Title 的样式，标题身份由幻灯片自身声明。
            if self.index["suffix"] == "key":
                for block in blocks:
                    if block["type"] in (BlockType.DOC_TITLE, BlockType.PARAGRAPH_TITLE):
                        block["type"] = BlockType.TEXT
                        block.pop("level", None)
            return blocks
        return []


def _keynote_pages(canvas: _Canvas) -> list[list[Block]]:
    """按放映树遍历可见页，优先使用真实标题，讲者备注沿用 ODP 的页面脚注。"""
    pages = []
    has_title = False
    for slide in canvas.index["slides"]:
        blocks = []
        for identifier in canvas.ordered(slide["drawables"]):
            if identifier == slide["number"]:
                continue
            items = canvas.emit(identifier)
            if identifier == slide["title"] and items:
                content = []
                for item in items:
                    if item["type"] in (BlockType.TEXT, BlockType.DOC_TITLE, BlockType.PARAGRAPH_TITLE):
                        if content:
                            content.extend(text_spans(" "))
                        content.extend(item["content"])
                    else:
                        blocks.append(item)
                if content:
                    title = BlockType.PARAGRAPH_TITLE if has_title else BlockType.DOC_TITLE
                    blocks.insert(0, {"type": title, "level": 2 if has_title else 1, "content": content})
                    has_title = True
            else:
                blocks.extend(items)
        if notes := slide["notes"].strip():
            blocks.append({"type": BlockType.PAGE_FOOTNOTE, "content": text_spans(notes)})
        pages.append(blocks)
    return pages


def convert_iwork(data: bytes, suffix: str) -> tuple[list[list[Block]], DocumentProperties, tuple[Diagnostic, ...]]:
    """从同一份索引生成语义页、源属性和诊断，处理完成后关闭归档。"""
    diagnostics: list[Diagnostic] = []
    with open_iwork(data, suffix, metadata_only=False) as (package, index):
        canvas = _Canvas(package, index, diagnostics)
        if suffix == "pages":
            pages = pages_document(index["text"], canvas.elements, canvas.emit, diagnostics)
        elif suffix == "numbers":
            hidden = set(index["hidden"])
            sheets = [sheet for sheet in index["sheets"] if sheet["id"] not in hidden]
            pages = numbers_pages(sheets, canvas.emit, canvas.ordered)
        else:
            pages = _keynote_pages(canvas)
        return pages or [[]], properties(index), tuple(diagnostics)
