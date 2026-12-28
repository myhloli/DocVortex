"""以旧规则独立验证新增批量内核，不由候选输出生成期望。"""

from dataclasses import replace
import math
import json
from pathlib import Path
import random

import pytest

from docvortex._compute_backend import get_native
from docvortex.analyzers.native.pdf import _graphic_geometry
from docvortex.analyzers.native.pdf.models import _PageSource
from docvortex.document.pdf.native_contracts import PDFPathInfo


_FROZEN = json.loads((Path(__file__).parent / "fixtures/native_graphic_groups_54.json").read_text(encoding="utf-8"))


@pytest.fixture
def native():
    """使用当前签名的必需扩展。"""
    return get_native()


def test_compound_baselines_randomized_and_large_nonchart_grid(native):
    """随机复合路径和大表格背景均逐项等价，未共线矩形不能贡献伪基线。"""
    rng = random.Random(8127)
    groups = [[], [(0.0, 0.0, 2.0, 4.0)]]
    groups.extend([tuple(float(rng.randrange(-10, 10)) for _ in range(4)) for _ in range(n)] for n in range(2, 70))
    groups.append([(float(x * 3), float(y * 3), float(x * 3 + 2), float(y * 3 + 2)) for x in range(24) for y in range(24)])
    for em in (0.0, 0.7, 1.0, 1.8):
        assert native.compound_baselines(groups, em) == [tuple(flags) for flags in _FROZEN["compound"][str(em)]]


@pytest.mark.parametrize("offset", [0.35, math.nextafter(0.35, math.inf), math.nextafter(0.35, -math.inf)])
def test_compound_baselines_support_and_tolerance_boundary(native, offset):
    """恰好三票和容差两侧按原浮点比较裁决，重复边不会给同框计两票。"""
    boxes = [(0.0, 0.0, 0.0, 2.0), (offset, 4.0, offset, 6.0), (offset, 8.0, offset, 10.0), (8.0, 12.0, 8.0, 14.0)]
    assert native.compound_baselines([boxes], 1.0) == [(offset <= 0.35, False)]


def test_compound_cache_reuses_geometry_but_rechecks_em_and_replacement(native, monkeypatch):
    """过滤文本可复用几何，字号改变或矩形被替换必须建立新判定。"""
    calls = []

    def measured(groups, em):
        """记录真正进入批量内核的路径，不用环境变量冒充命中次数。"""
        calls.append((groups, em))
        return native.compound_baselines(groups, em)

    from types import SimpleNamespace

    monkeypatch.setattr(_graphic_geometry, "get_native", lambda: SimpleNamespace(compound_baselines=measured))
    boxes = ((0.0, 0.0, 2.0, 5.0), (0.35, 8.0, 2.35, 13.0), (0.35, 16.0, 2.35, 21.0), (9.0, 24.0, 11.0, 29.0))
    path = PDFPathInfo((0.0, 0.0, 11.0, 29.0), 16, True, False, 0, 0, (10, 20, 30, 255), boxes)
    source = _PageSource((100.0, 100.0), [], [], [], path_infos=[path])
    assert _graphic_geometry.compound_baseline_flags(source, 1.0)[id(boxes)] == (True, False)
    _graphic_geometry.compound_baseline_flags(replace(source, lines=[]), 1.0)
    assert len(calls) == 1
    _graphic_geometry.compound_baseline_flags(source, 0.5)
    assert len(calls) == 2
    source.path_infos = [replace(path, rectangle_bboxes=tuple(reversed(boxes)))]
    _graphic_geometry.compound_baseline_flags(source, 0.5)
    assert len(calls) == 3


def test_isolated_path_grouping_preserves_order_and_inclusive_threshold(native):
    """核对完整合并顺序，阈值及两侧的相邻浮点值都必须直接返回分组。"""
    from types import SimpleNamespace
    from docvortex.analyzers.native.pdf.isolated_graphics import _isolated_path_groups

    rng = random.Random(551)
    for count in (1, 10, 100, 350):
        boxes = [
            (float(x), float(y), float(x + 2), float(y + 2))
            for x, y in [(rng.randrange(100), rng.randrange(100)) for _ in range(count)]
        ]
        paths = [SimpleNamespace(bbox=box) for box in boxes]
        expected = _FROZEN["isolated"][str(count)]
        assert native.isolated_path_groups(boxes, 2.0) == expected
        source = SimpleNamespace(isolated_path_cache={})
        result = _isolated_path_groups(source, paths, 2.0)
        identities = {id(path): index for index, path in enumerate(paths)}
        assert [[identities[id(path)] for path in group] for group in result] == expected
    for gap in (math.nextafter(0.35, -math.inf), 0.35, math.nextafter(0.35, math.inf)):
        boxes = [(-1.0, 0.0, 0.0, 1.0), (gap, 0.0, gap + 1.0, 1.0)]
        assert native.isolated_path_groups(boxes, 1.0) == ([[1, 0]] if gap <= 0.35 else [[0], [1]])


def test_overpaint_order_and_inclusive_bounds(native):
    """完全包含采用闭区间，早绘制、同序号、轻微越界和 NaN 框均不能删除文字。"""
    texts = [
        (1, 11, (0.0, 0.0, 10.0, 10.0)),
        (2, 12, (0.0, 0.0, 10.0, 10.0)),
        (3, 13, (-0.00001, 0.0, 10.0, 10.0)),
        (0, 14, (math.nan, 0.0, 10.0, 10.0)),
    ]
    assert native.overpainted_addresses(texts, [(2, (0.0, 0.0, 10.0, 10.0))]) == [11]


@pytest.mark.parametrize(
    "width,offset,accepted",
    [(1.0, 0.0, True), (20.0, 0.00049, True), (20.0, 0.00051, False), (20.0, 0.00101, False), (0.0001, 0.0, False)],
)
def test_filled_rectangle_needs_four_distinct_corners(width, offset, accepted):
    """坐标取整后四角必须可区分，极细路径不能成为文字遮挡矩形。"""
    from docvortex.document.pdf.native_contracts import _PathSubpath
    from docvortex.document.pdf.native_objects import _filled_rectangle_bbox

    points = [(-0.0, 0.0), (width, 0.0), (width + offset, 5.0), (-0.0, 5.0)]
    path = _PathSubpath(points, list(zip(points, points[1:])), True)
    result = _filled_rectangle_bbox(path)
    if accepted:
        assert result == (-0.0, 0.0, width + offset, 5.0)
        assert math.copysign(1.0, result[0]) == -1.0
    else:
        assert result is None
