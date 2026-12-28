"""验证空表格和整数框与常规浮点框共享来源顺序及分组。"""

from docvortex.analyzers.native.pdf._table_recovery import text
from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableGlyph


def test_table_row_and_cell_groups_keep_original_glyphs():
    """空表和同一行中的混合数值坐标均保留原字形对象。"""
    assert text._assign_visual_rows([], 5.0) == []
    assert text._native_cell_visual_groups([], 5.0) == []
    left = NativeTableGlyph(0, 1, "A", (0, 0, 5, 5), 0)
    right = NativeTableGlyph(1, 2, "B", (5.0, 0.0, 10.0, 5.0), 0)
    for group in (text._assign_visual_rows, text._native_cell_visual_groups):
        (row,) = group([left, right], 5.0)
        assert row[0] is left and row[1] is right
