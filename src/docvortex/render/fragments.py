"""复用 SDK 的 Markdown 片段与列表标记。"""

from dataclasses import dataclass
from typing import Literal, TypeAlias

from .._bridge import invoke
from ..content.inline import _call
from ..options import LatexDelimitersConfig
from ..schema import ImagePayloadBlock, InlineSpan

ListItemKind: TypeAlias = Literal["unordered", "ordered", "explicit", "none"]
OrderedListStyle: TypeAlias = Literal["decimal", "lower-alpha", "upper-alpha", "lower-roman", "upper-roman"]


@dataclass(frozen=True, slots=True)
class ListItem:
    """保存一个列表条目的原始标记、正文与 HTML 所需分类。"""

    marker: str | None
    body: list[InlineSpan]
    kind: ListItemKind
    value: int | None
    ordered_style: OrderedListStyle | None
    leading: str
    separator: str


def render_inline_content(content: list[InlineSpan], delimiters: LatexDelimitersConfig) -> str:
    """将行内语义编码为 Markdown，沿用共享的样式与公式规则。"""
    return _call("render", content, delimiters.model_dump_json())


def render_internal_link(label: str, anchor: str) -> str:
    """构造与共享 Markdown renderer 一致的内部链接。"""
    return invoke("render_internal_link", label, anchor)


def resolve_image_source(block: ImagePayloadBlock, asset_base_url: str = "") -> str | None:
    """按既有素材优先级解析图片引用，不写出文件。"""
    return invoke("resolve_image_source", block.to_json(indent=None), asset_base_url)


def normalize_image_source(source: str) -> str:
    """规范化素材路径，保持共享渲染器的 URL 与路径处理行为。"""
    return invoke("normalize_image_source", source)


def format_embedded_html(markup: str, *, asset_base_url: str, delimiters: LatexDelimitersConfig) -> str:
    """复用嵌入 HTML 的图片地址和公式分隔符处理。"""
    return invoke("format_embedded_html", markup, asset_base_url, delimiters.model_dump_json())


def strip_index_page_tail(content: list[InlineSpan]) -> list[InlineSpan]:
    """剥离目录尾部页码，保持行内样式和链接语义。"""
    return _call("index", content)


def parse_list_item_marker(content: list[InlineSpan]) -> ListItem:
    """解析列表标记并返回共享的不可变条目描述。"""
    return ListItem(**_call("list", content))
