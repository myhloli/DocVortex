"""数字文字批处理覆盖三类数字、Unicode 语义及输入状态失效。"""

import copy
from types import SimpleNamespace

from docvortex.analyzers.native.pdf import graphics
from docvortex.analyzers.native.pdf.models import _LineItem


def line(text):
    """构造无几何副作用的真实内部行对象。"""
    return _LineItem(text=text, bbox=(0.0, 0.0, 3.0, 10.0), angle=0, source_index=1, effective_height=10.0)


def test_numeric_grammar_and_stable_sources():
    """在不同顺序下核对三类数字的真实成员、重复位置、Unicode 空白和八字符上限。"""
    values = [
        "1",
        "−1",
        "１.٢",
        "\x1c1\x1f",
        "1,2,3%",
        "123456789",
        "\u20031\u2003",
        "+2,3%",
        "-3.45",
        "1.",
        "1,,2",
        "²",
        "中",
        "1 2",
        "",
        "−12.5%",
        "１２３４５６７８",
        "1,2",
        "  1 %",
        "−",
    ]
    lines = [line(text) for text in values]
    lines.append(lines[0])
    expected = (
        [0, 1, 2, 3, 6, 8, 16, 20],
        [0, 1, 2, 3, 5, 6, 7, 8, 15, 16, 17, 20],
        [0, 2, 3, 4, 5, 6, 7, 8, 16, 17, 20],
    )
    for mode in (2, 0, 1, 0, 2):
        actual = graphics._numeric_graphic_lines(lines, mode)
        assert [id(item) for item in actual] == [id(lines[i]) for i in expected[mode]]


def test_numeric_cache_text_mutation_and_copy():
    """文字变化使缓存失效，语义和几何不写入缓存。"""
    item = line("12")
    assert graphics._numeric_graphic_lines([item], 0) == [item]
    item.text = "abc"
    assert graphics._numeric_graphic_lines([item], 0) == []
    item.text = "−12"
    assert graphics._numeric_graphic_lines([item], 1) == [item]
    cloned = copy.deepcopy(item)
    cloned.text = "other"
    assert graphics._numeric_graphic_lines([cloned], 1) == []
    item.semantic_type = "formula"
    item.effective_height = 0.0
    assert graphics._numeric_graphic_lines([item], 1) == [item]


def test_numeric_raster_reads_current_geometry(monkeypatch):
    """文字缓存命中时仍重新判断角度、语义、字号及宽度。"""
    item = line("12")
    source = SimpleNamespace(lines=[item], image_bboxes=[])
    observed = []
    monkeypatch.setattr(graphics, "_raster_axis_tick_groups", lambda values: observed.append(values) or [])
    graphics._detect_native_raster_axis_graphics(source)
    assert observed[-1] == [item]
    for attr, value in (
        ("angle", 90),
        ("semantic_type", "formula"),
        ("effective_height", 0.0),
        ("bbox", (0.0, 0.0, 100.0, 10.0)),
    ):
        previous = getattr(item, attr)
        setattr(item, attr, value)
        graphics._detect_native_raster_axis_graphics(source)
        assert observed[-1] == []
        setattr(item, attr, previous)
