"""页面和文档只持有绑定对象，取出的数据独立于 PDFium 生命周期。"""

from __future__ import annotations

import json
import os
from pathlib import Path
from threading import RLock
from typing import Literal
from weakref import WeakValueDictionary

from PIL import Image

from ..._bridge import invoke
from ..._compute_backend import get_native
from ...assets import ImageArtifact, ImageFormat
from ...schema import BBox
from .native_contracts import (
    DEFAULT_RENDER_MAX_EDGE,
    DEFAULT_RENDER_SCALE,
    PDFDrawingLine,
    PDFImageInfo,
    PDFLinkAnnotation,
    PDFMetadataKey,
    PDFPageImage,
    PDFPageTextGeometry,
    PDFPageVectorGeometry,
    PDFPathInfo,
)
from .snapshot import PDFPageSnapshot
from .text import Char, Line, _character, get_lines_from_chars


def _geometry(raw):
    """将 JSON 索引还原为整型，并使几何坐标与旧 SDK 的元组对应。"""
    return PDFPageTextGeometry(
        [_character(v) for v in raw["chars"]],
        *({int(i): tuple(v) for i, v in raw[key].items()} for key in ("tight_bboxes", "origins", "loose_bboxes")),
    )


def _record(cls, record):
    """将原生绘图记录中的坐标列表还原为不可变坐标。"""
    for k, value in record.items():
        if isinstance(value, list):
            record[k] = tuple(tuple(x) if isinstance(x, list) else x for x in value)
    return cls(**record)


def _vectors(value):
    """构造不再持有页面句柄的矢量证据。"""
    return PDFPageVectorGeometry(
        tuple(_record(PDFDrawingLine, v) for v in value["drawing_lines"]),
        tuple(_record(PDFPathInfo, v) for v in value["path_infos"]),
    )


def _rgb(data):
    """将独立像素交给 Pillow，缓冲区生命周期由新图像管理。"""
    raw, size, scale = data
    return Image.frombytes("RGB", tuple(size), raw), scale


class PDFPage:
    def __init__(self, pdf_doc: "PDFDocument", idx: int) -> None:
        """保留文档引用和源页号，不直接持有页面指针。"""
        self.pdf_doc = pdf_doc
        self._idx = idx

    @property
    def size(self) -> tuple[float, float]:
        """返回视觉页尺寸。"""
        return self.pdf_doc.page_size(self._idx)

    @property
    def rotation(self) -> Literal[0, 90, 180, 270]:
        """只读返回当前页声明的标准旋转角度。"""

        return self.pdf_doc.page_rotation(self._idx)

    def get_char_count(self) -> int:
        """读取当前页字符数。"""
        return self.pdf_doc.page_char_count(self._idx)

    def get_chars(self, *, visible_only: bool = False) -> list[Char]:
        """读取页面字符，可选择仅保留可见文字。"""
        return self.pdf_doc.get_page_chars(self._idx, visible_only=visible_only)

    def get_chars_with_geometry(self, *, visible_only: bool = False) -> PDFPageTextGeometry:
        """一次读取字符及 Hybrid TXT 匹配所需的额外几何，可选择仅保留可见文字。"""
        return self.pdf_doc.get_page_chars_with_geometry(self._idx, visible_only=visible_only)

    def get_text_snapshot(self, *, visible_only: bool = False):
        """按可见性模式复用原生文本快照。"""
        return self.pdf_doc._text_owner(self._idx, visible_only)

    def get_snapshot(self, *, visible_only: bool = False) -> PDFPageSnapshot:
        """取得可脱离文档使用的页面证据，可选择仅保留页面实际绘制的文字。"""
        return self.pdf_doc.get_page_snapshot(self._idx, visible_only=visible_only)

    def get_drawing_lines(self) -> list[PDFDrawingLine]:
        """读取当前页已规范到视觉页面坐标的横竖 drawing。"""

        return self.pdf_doc.get_page_drawing_lines(self._idx)

    def get_path_infos(self) -> list[PDFPathInfo]:
        """读取当前页及嵌套 Form 中已规范到视觉页面坐标的 Path 摘要。"""

        return self.pdf_doc.get_page_path_infos(self._idx)

    def get_vector_geometry(self) -> PDFPageVectorGeometry:
        """一次读取当前页的绘图线和路径摘要，由调用方显式管理复用范围。"""
        return self.pdf_doc.get_page_vector_geometry(self._idx)

    def get_link_annotations(self) -> list[PDFLinkAnnotation]:
        """读取当前页已规范到视觉页面坐标的外部 URI Link 注解。"""

        return self.pdf_doc.get_page_link_annotations(self._idx)


class PDFDocument:
    """惰性打开 PDF，文档拥有一份源字节和可复用的渲染会话。"""

    def __init__(
        self,
        pdf_bytes_or_path: bytes | str,
        render_scale: float = DEFAULT_RENDER_SCALE,
        render_max_edge: int = DEFAULT_RENDER_MAX_EDGE,
        *,
        pagination=None,
    ):
        """保存输入，首次访问页面时在原生所有者线程上打开文档。"""
        data = pdf_bytes_or_path if isinstance(pdf_bytes_or_path, bytes) else Path(pdf_bytes_or_path).read_bytes()
        if pagination is not None:
            from ..pdf_pagination import prepare_long_page_pdf

            data = prepare_long_page_pdf(data, pagination=pagination).pdf_bytes
        self._pdf_bytes = data
        self.render_scale = render_scale
        self.render_max_edge = render_max_edge
        self._snapshot_owner = object()
        self._page_snapshots = WeakValueDictionary()
        self._text_snapshots = WeakValueDictionary()
        self._owner_pid = os.getpid()
        self._document_lock = RLock()
        self._handle = None
        self._render_session = None

    @staticmethod
    def from_image(
        image_bytes: bytes,
        render_scale: float = DEFAULT_RENDER_SCALE,
        render_max_edge: int = DEFAULT_RENDER_MAX_EDGE,
        *,
        pagination=None,
    ) -> PDFDocument:
        """按默认 DPI 或显式长图分页策略将单张图片包装成独立 PDF 文档。"""
        if pagination is None:
            data = invoke("image_pdf", image_bytes, render_scale, render_max_edge)
        else:
            from ..image_pagination import prepare_image_pdf

            data = prepare_image_pdf(image_bytes, pagination=pagination).pdf_bytes
        return PDFDocument(data, render_scale, render_max_edge)

    @property
    def _lock(self):
        """子进程没有原线程，即使只是关闭也不能等待继承的文档锁。"""
        if self._owner_pid != os.getpid():
            raise RuntimeError("Inherited PDF document after fork; use spawn")
        return self._document_lock

    @property
    def _native(self):
        """并发首次读取共享同一原生实例，关闭后可从源字节重新打开。"""
        with self._lock:
            if self._handle is None:
                self._handle = get_native().NativePdf(self._pdf_bytes, self.render_scale, self.render_max_edge)
            return self._handle

    def _read(self, what, index=0, visible=False):
        """跨线程传递独立的结构数据。"""
        return json.loads(invoke(self._native.read, what, index, visible))

    def get_render_session(self, *, threads: int | None = None, timeout: float | None = None):
        """保持每份文档只拥有一个会话，后续窗口复用第一次的配置。"""
        from .render_session import PDFRenderSession

        with self._lock:
            if self._render_session is None:
                self._render_session = PDFRenderSession(self.bytes, threads=threads, timeout=timeout)
            return self._render_session

    def close(self) -> None:
        """脱离锁后等待在途工作完成，重复调用不影响其他文档。"""
        with self._lock:
            session, handle = self._render_session, self._handle
            self._render_session = self._handle = None
            self._page_snapshots.clear()
            self._text_snapshots.clear()
        if session is not None:
            session.close()
        if handle is not None:
            handle.close()

    def __enter__(self):
        """在上下文中复用同一文档。"""
        return self

    def __exit__(self, *args):
        """正常完成和异常退出时均关闭资源。"""
        self.close()

    def __len__(self):
        """返回当前物理页数。"""
        return self.page_count

    def __getitem__(self, idx: int) -> PDFPage:
        """构造引用本对象的惰性页。"""
        return PDFPage(self, idx)

    @property
    def page_count(self) -> int:
        """返回实际可用的总页数。"""
        return self._read("count")

    @property
    def metadata(self) -> dict[PDFMetadataKey, str]:
        """读取源文件声明的元数据。"""
        return self._read("metadata")

    @property
    def bytes(self) -> bytes:
        """返回独立持有的源字节。"""
        return self._pdf_bytes

    def page_size(self, page_idx: int):
        """以点为单位返回视觉页尺寸。"""
        return tuple(self._read("size", page_idx))

    def page_rotation(self, page_idx: int):
        """读取源页旋转。"""
        return self._read("rotation", page_idx)

    def page_char_count(self, page_idx: int) -> int:
        """返回 PDFium 记录的字符数。"""
        return self._read("char_count", page_idx)

    def render_page(self, page_idx: int, *, scale: float | None = None) -> PDFPageImage:
        """将一页转换为独立的 Pillow 图像与实际比例。"""
        return PDFPageImage(*_rgb(invoke(self._native.page, page_idx, scale)))

    def render_image(
        self, page_idx: int, *, bbox: BBox | None = None, image_format: ImageFormat = "jpeg", scale: float | None = None
    ) -> ImageArtifact:
        """直接返回原生编码的页面或裁片。"""
        data, width, height = invoke(self._native.image, page_idx, bbox, image_format, scale)
        return ImageArtifact(data, image_format, width, height)

    def crop_image(self, bbox: BBox, page_idx: int) -> bytes:
        """按指定边界导出区域图像。"""
        return invoke(self._native.crop, page_idx, bbox)

    def get_page_chars(self, page_idx: int, *, visible_only: bool = False) -> list[Char]:
        """取出当前页的字符副本。"""
        return self.get_page_chars_with_geometry(page_idx, visible_only=visible_only).chars

    def get_page_chars_with_geometry(self, page_idx: int, *, visible_only: bool = False) -> PDFPageTextGeometry:
        """返回文本和定位侧表。"""
        return _geometry(self._read("text", page_idx, visible_only))

    def get_page_lines(self, page_idx: int, *, visible_only: bool = False) -> list[Line]:
        """使用同版的原生行分组内核。"""
        return get_lines_from_chars(self.get_page_chars(page_idx, visible_only=visible_only))

    def _text_owner(self, index, visible):
        """只读取字符层；在调用方持有期间复用原生字符与布局记录。"""
        key = (index, visible)
        with self._lock:
            value = self._text_snapshots.get(key)
            if value is None:
                value = invoke(self._native.text, index, visible)
                self._text_snapshots[key] = value
            return value

    def get_page_snapshot(self, page_idx: int, *, visible_only: bool = False) -> PDFPageSnapshot:
        """缓存仍在使用的只读快照，防止跨文档或可见性模式混用。"""
        key = (page_idx, visible_only)
        with self._lock:
            existing = self._page_snapshots.get(key)
            if existing is not None:
                return existing
            s = self._read("snapshot", page_idx, visible_only)
            out = PDFPageSnapshot(
                page_idx,
                tuple(s["size"]),
                s["rotation"],
                _geometry(s["text"]),
                _vectors(s["vectors"]),
                tuple(_record(PDFLinkAnnotation, v) for v in s["links"]),
                self._snapshot_owner,
                _unicode_map_error_indices=frozenset(s["errors"]),
            )
            self._page_snapshots[key] = out
            return out

    def get_page_vector_geometry(self, page_idx: int) -> PDFPageVectorGeometry:
        """一次读取路径和绘制线。"""
        return _vectors(self._read("vectors", page_idx))

    def get_page_drawing_lines(self, page_idx: int):
        """返回该页绘制线。"""
        return list(self.get_page_vector_geometry(page_idx).drawing_lines)

    def get_page_path_infos(self, page_idx: int):
        """返回该页路径摘要。"""
        return list(self.get_page_vector_geometry(page_idx).path_infos)

    def get_page_image_infos(self, page_idx: int):
        """保留图片来源、指纹及可见范围。"""
        return [_record(PDFImageInfo, v) for v in self._read("images", page_idx)]

    def get_page_image_bboxes(self, page_idx: int):
        """返回页面图像边界框。"""
        return list(map(tuple, self._read("image_boxes", page_idx)))

    def get_page_form_bboxes(self, page_idx: int):
        """返回 Form 边界框。"""
        return list(map(tuple, self._read("forms", page_idx)))

    def get_page_signature_bboxes(self, page_idx: int):
        """返回签名区域。"""
        return list(map(tuple, self._read("signatures", page_idx)))

    def get_page_link_annotations(self, page_idx: int):
        """按原始顺序读取外部 URI 注释。"""
        return [_record(PDFLinkAnnotation, v) for v in self._read("links", page_idx)]

    def classify(self) -> Literal["ocr", "txt"]:
        """使用原生分类器判断是否需要 OCR。"""
        return self._read("classify")

    def draw_layout_bbox(self, pages, output_path, *, page_indices=None):
        """输出布局标注供回读检查。"""
        from ...visualization import render_layout_pdf

        Path(output_path).write_bytes(render_layout_pdf(self.bytes, pages, page_indices=page_indices))
