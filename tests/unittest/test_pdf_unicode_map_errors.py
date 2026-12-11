"""验证映射错误仅归属于原始码值和来源均可核实的提取字符。"""

import ctypes as ct
from pathlib import Path
from typing import cast
from unittest.mock import Mock

import pytest

from docvortex.document.pdf import Char, PDFDocument
from docvortex.document.pdf import native_text_geometry as geometry


@pytest.mark.parametrize("sample", ["mixed_elements_pages_07_10.pdf", "demo1.pdf"])
@pytest.mark.parametrize("visible_only", [False, True], ids=["full", "visible"])
def test_snapshot_indices_match_python_on_every_page(sample: str, visible_only: bool) -> None:
    """逐页核对完整和仅可见快照的最终几何，覆盖有错页面和干净页面。"""
    path = Path(__file__).resolve().parents[2] / "demo/pdfs" / sample
    with PDFDocument(str(path)) as document:
        for index in range(len(document)):
            page = document[index]
            snapshot = page.get_snapshot(visible_only=visible_only)
            owner = snapshot._native_text
            assert owner is not None
            errors = page._get_unicode_map_error_indices(snapshot.text_geometry.chars)
            assert owner.unicode_map_error_indices == tuple(sorted(errors))
            assert isinstance(snapshot.unicode_map_error_indices, frozenset)
            assert snapshot.unicode_map_error_indices == errors
            if sample == "demo1.pdf" and index == 0:
                assert owner.unicode_map_error_indices == ()
            if sample == "mixed_elements_pages_07_10.pdf" and index == 1:
                assert {1412, 1419} <= errors


@pytest.mark.parametrize("visible_only", [False, True])
def test_python_snapshot_keeps_error_indices_after_close(visible_only, monkeypatch) -> None:
    """强制走真实的 Python 提取路径，验证一次提取所得错误索引在文档关闭后可用。"""
    from docvortex.document.pdf import snapshot_bridge

    sample = Path(__file__).resolve().parents[2] / "demo/pdfs/mixed_elements_pages_07_10.pdf"
    with PDFDocument(str(sample)) as document:
        expected = document[1].get_snapshot(visible_only=visible_only).unicode_map_error_indices
    assert {1412, 1419} <= expected
    monkeypatch.setattr(snapshot_bridge, "read_text_snapshot", lambda *args, **kwargs: None)
    extract = Mock(wraps=geometry.get_chars)
    monkeypatch.setattr(geometry, "get_chars", extract)
    with PDFDocument(str(sample)) as document:
        snapshot = document[1].get_snapshot(visible_only=visible_only)
        assert snapshot._native_text is None
        assert document[1].get_snapshot(visible_only=visible_only) is snapshot
    assert isinstance(snapshot.unicode_map_error_indices, frozenset)
    assert snapshot.unicode_map_error_indices == expected
    extract.assert_called_once()


def test_real_map_errors_are_scoped_to_individual_glyphs() -> None:
    """同页目标行仅两个 ĸ 有错，上下两行的正常 TimesNewRoman 正文没有错误索引。"""
    sample = Path(__file__).resolve().parents[2] / "demo/pdfs/mixed_elements_pages_07_10.pdf"
    with PDFDocument(str(sample)) as document:
        page = document[1]
        for chars in (page.get_snapshot().text_geometry.chars, page.get_chars_with_geometry().chars):
            errors = page._get_unicode_map_error_indices(chars)
            target = [c for c in chars if 1410 <= c["char_idx"] <= 1421]
            assert "".join(c["char"] for c in target) == "S ĸ Ø, C ĸ Ø"
            assert [(c["char_idx"], c["char"]) for c in target if c["char_idx"] in errors] == [(1412, "ĸ"), (1419, "ĸ")]
            assert errors.isdisjoint(range(1380, 1409))
            assert errors.isdisjoint(range(1425, 1449))


def test_snapshot_checks_pre_repair_code_and_exact_error_flag(monkeypatch: pytest.MonkeyPatch) -> None:
    """保留真实的 NUL 字形修复，注入 1、-1、1 后只应返回最后一个未修复字符。"""
    path = Path(__file__).resolve().parent / "pdfs/flash_review_20261102/null_tounicode_type1.pdf"
    check = geometry.pdfium_c.FPDFText_HasUnicodeMapError
    factory = getattr(ct, "WINFUNCTYPE", ct.CFUNCTYPE)
    probe = factory(ct.c_int, *check.argtypes)(lambda _, i: -1 if i == 1 else 1)
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_HasUnicodeMapError", probe)
    with PDFDocument(str(path)) as document:
        page = document[0]
        snapshot = page.get_snapshot()
        chars = snapshot.text_geometry.chars
        assert [c["char"] for c in chars] == ["≥", "1", "0"]
        assert page._get_unicode_map_error_indices(chars) == {2}
        assert snapshot._native_text.unicode_map_error_indices == (2,)


def test_only_confirmed_unrepaired_single_sources_survive(monkeypatch: pytest.MonkeyPatch) -> None:
    """打乱位置并跳过原始索引，覆盖无映射证据、生成字符、代理对、合并来源和字形修复。"""
    # (原始索引、提取值、来源、PDFium 原码、映射错误标志、生成标志)
    cases = [
        (19, "ĸ", (19,), 312, 1, 0),
        (18, "ĸ", (18,), 312, 0, 0),
        (2, "\ufffd", (2,), 0xFFFD, -1, 0),
        (3, "\0", (3,), 0, 0, 0),
        (4, "\x0f", (4,), 15, 0, 0),
        (5, "ĸ", (5,), 312, 1, 1),
        (6, "\x02", (6,), 2, 1, 0),
        (7, "😀", (7, 8), 0xD83D, 1, 0),
        (9, "A", (9, 10), 65, 1, 0),
        (10, "ĸ", (10,), 312, 1, 0),
        (12, "α", (12,), 0, 1, 0),
    ]
    chars = [cast(Char, {"char_idx": i, "char": text, "source_indices": sources}) for i, text, sources, *_ in cases]
    rows = {row[0]: row for row in cases}
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_HasUnicodeMapError", lambda _, i: rows[i][4])
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_IsGenerated", lambda _, i: rows[i][5])
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_GetUnicode", lambda _, i: rows[i][3])
    textpage = Mock()
    textpage.count_chars.return_value = 20
    assert geometry._unicode_map_error_indices(textpage, chars) == {19}


@pytest.mark.parametrize("symbol", ["FPDFText_HasUnicodeMapError", "FPDFText_IsGenerated", "FPDFText_GetUnicode"])
def test_missing_pdfium_symbol_returns_empty_indices(symbol: str, monkeypatch: pytest.MonkeyPatch) -> None:
    """缺少任一必要接口时直接返回空索引，无需访问文本页。"""
    monkeypatch.delattr(geometry.pdfium_c, symbol)
    textpage = Mock()
    chars = [cast(Char, {"char_idx": 0, "char": "A", "source_indices": (0,)})]
    assert geometry._unicode_map_error_indices(textpage, chars) == frozenset()
    textpage.count_chars.assert_not_called()


def test_invalid_indices_never_reach_pdfium(monkeypatch: pytest.MonkeyPatch) -> None:
    """仅合法索引进入 C 接口，防止超大整数截断后命中页内字符。"""
    textpage = Mock()
    textpage.count_chars.return_value = 1146
    indices = [-1, 1146, 2**32 + 1145, True, 1145]
    chars = [cast(Char, {"char_idx": i, "char": "x", "source_indices": (i,)}) for i in indices]
    probe = Mock(return_value=1)
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_HasUnicodeMapError", probe)
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_IsGenerated", lambda *_: 0)
    monkeypatch.setattr(geometry.pdfium_c, "FPDFText_GetUnicode", lambda *_: ord("x"))
    assert geometry._unicode_map_error_indices(textpage, chars) == {1145}
    probe.assert_called_once_with(textpage.raw, 1145)
    textpage.count_chars.assert_called_once_with()
