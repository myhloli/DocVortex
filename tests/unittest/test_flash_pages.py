"""验证 Pages 两种文档模式和 iWork 共享文字存储的源坐标语义。"""

from pathlib import Path

import pytest

import docvortex
from docvortex.analyzers.native.office.iwork.pages import pages_document
from docvortex.analyzers.native.office.iwork.text import storage_blocks
from docvortex.errors import DocumentError, ResourceLimitError
from docvortex.postprocess.pages import blocks_to_page_info
from _span_test_utils import inline, inline_text, inline_urls


def test_pages_document_and_inline_styles() -> None:
    """中文及非 BMP 文字从真实 IWA 解码后保留段落，并可独立读取来源属性。"""
    path = Path(__file__).resolve().parents[1] / "fixtures/iwork/sample.pages"
    result = docvortex.parse(path)
    assert result.middle_json.metadata == docvortex.extract_metadata(path.read_bytes()).metadata
    assert result.middle_json.metadata.file_suffix == "pages"
    assert [inline_text(block.content) for block in result.middle_json.pages[0].blocks] == [
        "DocVortex 文档",
        "中文与 emoji 🐱",
        "第二段。",
    ]


def test_utf16_runs_end_at_nil_and_keep_surrogate_pair() -> None:
    """代理对内部的错误边界应忽略，合法字符样式和安全链接按原始 UTF-16 范围落位。"""
    storage = {
        "text": "🧪甲乙丙丁",
        "character": [[1, 8], [2, 7], [4, None], [5, 8]],
        "styles": {"7": {"parent": 8, "bold": 0, "italic": 1}, "8": {"bold": 1}},
        "link": [[2, 3], [3, None], [4, 4]],
        "links": {"3": "https://example.org/", "4": "javascript:bad()"},
    }
    content = storage_blocks(storage)[0]["content"]
    assert inline_text(content) == "🧪甲乙丙丁"
    assert inline_urls(content) == ["https://example.org/"]
    assert content[0] == inline("🧪")[0]
    assert content[1]["content"] == inline("甲", styles=["italic"])
    assert content[2:] == [*inline("乙", styles=["italic"]), *inline("丙"), *inline("丁", styles=["bold"])]


def test_pages_section_attachments_and_footnotes() -> None:
    """按 UTF-16 锚点放回表格、目录和脚注，显式分节与分页保留真实空白页。"""
    text = {
        "body": 1,
        "layout": False,
        "threads": [],
        "contents": {"50": 6},
        "storages": {
            "1": {"text": "🧪\ufffc文\x0e\x04\f\ufffc", "attachments": [[2, 7], [7, 50]], "notes": [[4, 2]]},
            "2": {"text": "\ufffc 注释"},
            "3": {"text": "未引用的模板字符串"},
            "6": {"text": "第一章\t1\n第二章\t5"},
        },
    }

    def emit(identifier: int) -> list[dict]:
        """用固定表格验证正文中唯一可达对象的归属。"""
        assert identifier == 7
        return [{"type": "table", "content": "<table><tr><td>8</td></tr></table>"}]

    pages = pages_document(text, {}, emit, [])
    assert len(pages) == 3
    page = blocks_to_page_info(pages[0], page_idx=0)
    assert [block.type for block in page.blocks] == ["text", "table", "text", "page_footnote"]
    assert inline_text(page.blocks[-1].content) == "注释"
    assert not pages[1]
    assert pages[2][0]["type"] == "index"
    assert [inline_text(block["content"]) for block in pages[2][0]["content"]] == ["第一章\t1", "第二章\t5"]


def test_pages_layout_paints_visible_boxes_in_page_order() -> None:
    """页面布局忽略隐藏正文和母版，多个框共享的文字流只输出一次。"""
    text = {
        "body": 1,
        "layout": True,
        "sections": [0, 1],
        "threads": [{"boxes": [12, 14], "storage": 3}],
        "storages": {"1": {"text": "隐藏正文"}, "2": {"text": "标题"}, "3": {"text": "跨页段落"}},
    }
    elements = {
        "12": {"text": 3, "page": 0, "y": 120, "x": 0},
        "13": {"text": 2, "page": 0, "y": 20, "x": 0},
        "14": {"text": 3, "page": 1, "y": 10, "x": 0},
        "15": {"text": 1, "page": None, "y": 0, "x": 0},
    }

    def emit(identifier: int) -> list[dict]:
        """按生产入口的文本框引用读取，过滤无文字的图形。"""
        storage = text["storages"].get(str(elements[str(identifier)]["text"]))
        return storage_blocks(storage) if storage else []

    pages = pages_document(text, elements, emit, [])
    assert [inline_text(block["content"]) for block in pages[0]] == ["标题", "跨页段落"]
    assert pages[1] == []
    elements["14"]["page"] = 2**30
    with pytest.raises(ResourceLimitError):
        pages_document(text, elements, emit, [])


def test_pages_style_inheritance_lists_and_tracked_deletions() -> None:
    """段落样式沿用前一项，列表保留层级，修订删除内容不再出现在最终文稿中。"""
    storage = {
        "text": "章\n甲\n乙\n丙\n删除完",
        "styles": {"1": {"name": "text-4-paragraphstyle-Heading 2"}, "2": {"parent": 1}, "3": {"labels": [3, 2]}},
        "paragraph": [[0, 2], [2, 5], [4, None]],
        "list": [[2, 3], [8, 6]],
        "depth": [[4, 1], [6, 0]],
        "deleted": [[8, 8], [10, None]],
    }
    blocks = blocks_to_page_info(storage_blocks(storage), page_idx=0).blocks
    assert [b.type for b in blocks] == ["paragraph_title", "list", "text"]
    assert blocks[0].level == 3
    items = blocks[1].content
    assert inline_text(items[0].content) == "1. 甲"
    assert inline_text(items[1].content[0].content) == "- 乙"
    assert inline_text(items[2].content) == "2. 丙"
    assert inline_text(blocks[2].content) == "完"


def test_missing_pages_body_does_not_disclose_unused_text() -> None:
    """根对象缺失正文引用时明确报错，不拼接页眉、批注或其他存储。"""
    with pytest.raises(DocumentError, match="body storage"):
        pages_document({"body": 0, "layout": False, "threads": [], "storages": {"1": {"text": "other"}}}, {}, None, [])


def test_pages_poster_anchors_share_canvas_with_floating_title() -> None:
    """正文只有锚点的海报应先出现顶部标题，组后的可见题注只输出一次。"""
    text = {
        "body": 1,
        "layout": False,
        "threads": [],
        "captions": {"11": 4},
        "storages": {
            "1": {"text": "\ufffc\n", "attachments": [[0, 11]]},
            "2": {"text": "研究\n报告", "paragraph": [[0, 9]], "styles": {"9": {"name": "Title"}}},
            "3": {"text": "内容"},
            "4": {"text": "示意图说明"},
        },
    }
    elements = {
        "11": {"text": 3, "kind": "group", "page": None, "y": 90, "x": 30, "width": 300, "height": 300},
        "12": {"text": 2, "kind": "shape", "page": 0, "y": 10, "x": 50, "width": 260, "height": 30},
    }

    def emit(identifier: int) -> list[dict]:
        """模拟按 ID 取出文本框和组内文本。"""
        return storage_blocks(text["storages"][str(elements[str(identifier)]["text"])])

    blocks = pages_document(text, elements, emit, [])[0]
    assert [inline_text(block["content"]) for block in blocks] == ["研究 报告", "内容", "示意图说明"]
    assert blocks[0]["type"] == "doc_title"


def test_iwork_explicit_line_and_paragraph_separators() -> None:
    """真实报告用 U+2028 分隔院系、学校和日期，导出时保留换行且不破坏后续样式偏移。"""
    storage = {"text": "系名\u2028学校\u2029日期", "character": [[3, 4]], "styles": {"4": {"bold": 1}}}
    first, second = storage_blocks(storage)
    assert inline_text(first["content"]) == "系名\n学校"
    assert first["content"][-1] == {"type": "text", "content": "学校", "styles": ["bold"]}
    assert inline_text(second["content"]) == "日期"
