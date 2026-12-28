from __future__ import annotations

import struct
from io import BytesIO

import pytest
from _legacy_ppt_test_utils import (
    _ppt_container,
    _ppt_record,
    build_deep_nested_ppt,
    build_equation_ppt,
    build_multimaster_ppt,
    build_sparse_notes_ppt,
)
from _span_test_utils import inline

from docvortex.analyzers.native import PptModel
from docvortex.analyzers.native._shared.hyperlink import sanitize_hyperlink_target
from docvortex.analyzers.native.office.errors import (
    LegacyOfficeEncryptedError,
    LegacyOfficeMalformedError,
    LegacyOfficeResourceLimitError,
)
from docvortex.analyzers.native.office.ppt import parser as ppt_parser
from docvortex.analyzers.native.office.ppt.models import PptPresentation, PptSlide
from docvortex.analyzers.native.office.ppt.ppt_converter import PptConverter
from docvortex.analyzers.native.office.ppt.records import PptRecord, RecordBudget
from docvortex.analyzers.native.office.ppt.style_text import CharacterRun, StyleRuns
from docvortex.schema import BlockType


def test_ppt_model_preserves_slide_pages_and_sparse_notes() -> None:
    """验证旧版 PPT 始终逐 slide 分页，并按 slide id 绑定稀疏备注。"""

    pages = PptModel().predict(BytesIO(build_sparse_notes_ppt()))

    assert len(pages) == 2
    assert pages[0] == [{"type": BlockType.TEXT, "content": inline("First slide text")}]
    assert pages[1] == [
        {"type": BlockType.TEXT, "content": inline("Second slide text")},
        {"type": BlockType.PAGE_FOOTNOTE, "content": inline("Notes for the second slide")},
    ]


def test_ppt_converter_preserves_empty_slide_positions() -> None:
    """验证空白或隐藏 slide 仍在 model-list 中保留对应空页。"""

    presentation = PptPresentation(slides=[PptSlide(slide_id=1), PptSlide(slide_id=2, hidden=True)])

    assert PptConverter._presentation_to_pages(presentation) == [[], []]


@pytest.mark.parametrize("missing_slide", [False, True])
def test_ppt_blank_wps_presentation(missing_slide: bool) -> None:
    """只有母版的空白演示保留一个空页，有幻灯片引用却无法解析时仍报错。"""
    master_ref = _ppt_record(0, 0x03F3, struct.pack("<IIIII", 2, 0, 0, 0x80000000, 0))
    content = _ppt_container(1, 0x0FF0, master_ref)
    if missing_slide:
        content += _ppt_container(0, 0x0FF0, _ppt_record(0, 0x03F3, struct.pack("<IIIII", 3, 0, 0, 256, 0)))
    document = _ppt_container(0, 0x03E8, content)
    stream = document + _ppt_container(0, 0x03F8, b"")
    directory_offset = len(stream)
    stream += _ppt_record(0, 0x1772, struct.pack("<III", 1 | (2 << 20), 0, len(document)))
    current_user = _ppt_record(0, 0x0FF6, struct.pack("<III", 20, 0xE391C05F, len(stream)))
    stream += _ppt_record(0, 0x0FF5, struct.pack("<IIIIIIHH", 0, 0, 0, directory_offset, 1, 3, 0, 0))
    if missing_slide:
        with pytest.raises(LegacyOfficeMalformedError):
            ppt_parser.parse_ppt_document(stream, current_user=current_user)
    else:
        presentation = ppt_parser.parse_ppt_document(stream, current_user=current_user)
        assert PptConverter._presentation_to_pages(presentation) == [[]]


def test_ppt_keeps_small_picture_when_it_is_the_only_content(monkeypatch: pytest.MonkeyPatch) -> None:
    """仅有一张窄幅图片的演示页不能因装饰图过滤变成空页。"""

    def small_picture(*args: object) -> bool:
        """将样例中的对象预览图视为小图。"""
        return True

    monkeypatch.setattr(ppt_parser, "_is_small_picture", small_picture)
    pages = PptModel().predict(BytesIO(build_equation_ppt([b"invalid MTEF"])))
    assert pages[0][0]["type"] == BlockType.IMAGE


def test_ppt_model_applies_per_slide_master_styles() -> None:
    """验证每页按自身 master id 继承 bullet、粗体和斜体，而不是固定首个母版。"""

    pages = PptModel().predict(BytesIO(build_multimaster_ppt()))

    assert pages == [
        [
            {
                "type": BlockType.LIST,
                "attribute": "unordered",
                "ilevel": 0,
                "content": [
                    {
                        "type": BlockType.TEXT,
                        "content": inline("Alpha master body text", styles=["bold"]),
                    }
                ],
            }
        ],
        [
            {
                "type": BlockType.TEXT,
                "content": inline("Beta master body text", styles=["italic"]),
            }
        ],
    ]


def test_ppt_record_depth_is_a_hard_resource_limit() -> None:
    """验证恶意深层 PPT records 在递归前触发固定资源限制。"""

    with pytest.raises(LegacyOfficeResourceLimitError, match="max_record_depth"):
        PptModel().predict(BytesIO(build_deep_nested_ppt()))


def test_ppt_encryption_marker_is_rejected_before_record_parsing() -> None:
    """验证 Current User 加密标志在读取文档记录前返回稳定错误。"""

    current_user = bytearray(20)
    struct.pack_into("<H", current_user, 2, 0x0FF6)
    struct.pack_into("<I", current_user, 12, 0xF3D1_C4DF)

    with pytest.raises(LegacyOfficeEncryptedError, match="password-protected"):
        ppt_parser.parse_ppt_document(b"not parsed", current_user=bytes(current_user))


def test_safe_ppt_hyperlink_schemes_are_explicit() -> None:
    """验证外链白名单保留 Web/邮件链接并拒绝本地或脚本目标。"""

    assert sanitize_hyperlink_target("https://example.com/a", allowed_schemes=ppt_parser._ALLOWED_LINK_SCHEMES) == (
        "https://example.com/a"
    )
    assert sanitize_hyperlink_target("mailto:user@example.com", allowed_schemes=ppt_parser._ALLOWED_LINK_SCHEMES) == (
        "mailto:user@example.com"
    )
    assert sanitize_hyperlink_target("file:///tmp/a", allowed_schemes=ppt_parser._ALLOWED_LINK_SCHEMES) is None
    assert sanitize_hyperlink_target("javascript:alert(1)", allowed_schemes=ppt_parser._ALLOWED_LINK_SCHEMES) is None


def test_ppt_hyperlink_range_splits_utf16_and_style_boundaries() -> None:
    """验证非 BMP 字符的 UTF-16 链接范围可跨字符样式边界准确拆分。"""

    interactive_atom = struct.pack("<II8x", 0, 7)
    container_payload = struct.pack("<HHI", 0, ppt_parser.RT_INTERACTIVE_INFO_ATOM, len(interactive_atom)) + interactive_atom
    records = [
        PptRecord(
            offset=0,
            version=0xF,
            instance=0,
            record_type=ppt_parser.RT_INTERACTIVE_INFO,
            payload=container_payload,
        ),
        PptRecord(
            offset=0,
            version=0,
            instance=0,
            record_type=ppt_parser.RT_TEXT_INTERACTIVE_INFO_ATOM,
            payload=struct.pack("<II", 1, 4),
        ),
    ]
    spans = ppt_parser._interactive_spans(
        records,
        {7: "https://example.com"},
        RecordBudget(),
    )
    paragraphs = ppt_parser._build_paragraphs(
        "A😀BC",
        StyleRuns(
            characters=[
                CharacterRun(count=3, bold=True),
                CharacterRun(count=2, italic=True),
            ]
        ),
        [],
        spans,
    )

    assert [(run.text, run.bold, run.italic, run.hyperlink) for run in paragraphs[0].runs] == [
        ("A", True, False, None),
        ("😀", True, False, "https://example.com"),
        ("B", False, True, "https://example.com"),
        ("C", False, True, None),
    ]
