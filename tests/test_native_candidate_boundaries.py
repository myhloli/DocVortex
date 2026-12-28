"""原生候选索引覆盖小规模、重复边界与非连续查询。"""

from types import SimpleNamespace

import pytest

from docvortex._compute_backend import get_native
from docvortex.analyzers.native.pdf import table_rules as rules


@pytest.mark.parametrize("count", [0, 1, 15, 16, 31, 32])
def test_row_bounds_small_inputs_keep_original_coordinates(count):
    """索引不再按页面大小退回 Python，单个坐标继续引用首个原框。"""
    rows = [SimpleNamespace(bbox=(float(index), -0.0, float(index + 2), 3.0)) for index in range(count)]
    prepared = rules._RuleRowBounds(rows)
    assert prepared.native is not None
    result = prepared.bbox(rows)
    if count:
        assert result == (0.0, -0.0, float(count + 1), 3.0)
        assert result[1] is rows[0].bbox[1]
    else:
        assert result is None


def test_native_segments_preserve_stable_order_and_row_gap():
    """相同中心保留原行顺序，实际垂直间距决定后续分段。"""
    centers = [2, 1, 1, 20]
    boxes = [[0, 2, 1, 3], [0, 0, 1, 1], [0, 1, 1, 2], [0, 20, 1, 21]]
    index = get_native().PreparedRuleCandidates(
        [], [(y, 1, box, [i]) for i, (y, box) in enumerate(zip(centers, boxes, strict=True))]
    )
    assert index.partition_with_segments(0, len(centers), 0, 0, 1)[2] == [[1, 2, 0], [3]]
