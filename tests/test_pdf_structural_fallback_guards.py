"""检验密集公式与多栏正文的结构门槛及字符读取时机。"""

from unittest.mock import Mock

import pytest

from docvortex.analyzers.native.pdf.layout_gutter_risk import collapsed_column_risk
from docvortex.analyzers.native.pdf.layout_overlap_risk import dense_equation_cluster
from docvortex.analyzers.native.pdf.layout_risk_scoring import score_layout_pages


def _lanes(count=3):
    """各栏有八个紧接的字形，栏沟宽为半个 em；行数恰在下界。"""
    rows = []
    for y in range(10, 90, 10):
        chars = []
        for col in range(count):
            for i in range(8):
                left = col * 42 + i * 5
                chars.append(dict(char="a", bbox=(left, y, left + 5, y + 7), origin=(left, y + 7), font={"size": 8}))
        rows.append({"spans": [{"chars": chars}]})
    return rows


def test_multigutter_requires_populated_lanes_and_shared_baselines():
    """密排三栏为阳性；单栏沟、非文字栏或只有少数行排满时保留原生。"""
    block = dict(type="text", bbox=(0, 0, 1, 1), lines=[{"bbox": (0, y / 10, 1, y / 10 + 0.05)} for y in range(8)])
    rows = _lanes()
    assert score_layout_pages([[block]], page_size=lambda _: (124, 100), source_lines=lambda _: rows) == (0.7,)
    for row in rows[:2]:
        row["spans"][0]["chars"][-1]["char"] = "1"
    assert collapsed_column_risk([block], lambda: (124, 100), lambda: rows) is None
    assert collapsed_column_risk([block], lambda: (82, 100), lambda: _lanes(2)) is None


@pytest.mark.parametrize(
    "overrides",
    [
        {"angle": 90},
        {"type": "list"},
        {"bbox": (0, 0, 0.59, 0.9)},
        {"bbox": (0, 0, 0.8, 0.044)},
        {"lines": [{}] * 7},
    ],
)
def test_gutter_prefilter_never_opens_source(overrides):
    """未满足候选框形状时，页面尺寸和字形 getter 均不调用。"""
    absent = Mock(side_effect=AssertionError("非候选页不读源几何"))
    block = {"type": "text", "bbox": (0, 0, 0.8, 0.5), "lines": [{}] * 8, **overrides}
    assert collapsed_column_risk([block], absent, absent) is None


def test_equation_cluster_requires_disjoint_pairs_in_both_families():
    """同一短栏带内须有六式及两类独立边；旋转、远栏、远行和共享顶点都不足。"""

    def block(kind, y):
        """把框放入同一栏内的指定高度。"""
        return dict(type=kind, bbox=(0.1, y, 0.4, y + 0.025))

    blocks = [block("equation", y) for y in (0.1, 0.115, 0.15, 0.165, 0.20, 0.235)]
    texts = [block("text", y) for y in (0.10, 0.15)]
    assert dense_equation_cluster(blocks + texts)[0] == 30
    for alternative in (
        blocks[:-1] + texts,
        blocks[:-1] + [dict(blocks[-1], angle=90)] + texts,
        blocks[:-1] + [dict(blocks[-1], bbox=(0.5, 0.23, 0.6, 0.25))] + texts,
        blocks[:-1] + [block("equation", 0.38)] + texts,
        blocks + texts[:1],
        [*blocks[:3], block("equation", 0.28), *blocks[4:], *texts],
    ):
        assert dense_equation_cluster(alternative) is None
