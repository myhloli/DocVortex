"""只在固定纸宽重排时拆分大表，验证坐标、表头、合并关系和预算。"""

import pytest

from docvortex.render._internal.common.html_table import (
    MAX_TABLE_COLUMNS,
    MAX_TABLE_ROWS,
    MAX_TABLE_SLOTS,
    HtmlTableError,
    parse_html_tables,
)


def test_table_reflow_respects_merged_headers_and_first_column() -> None:
    """按完整列组切开季度表，合并标题和数据列在同一分片内，不能重复或丢失原单元格。"""
    heads = "".join(f'<th colspan="4">M{i}</th>' for i in range(12))
    values = "".join(f"<td>{i}</td>" for i in range(48))
    source = f'<table><tr><th rowspan="2">ID</th>{heads}</tr><tr>{values}</tr></table>'
    (original,) = parse_html_tables(source)
    parts = parse_html_tables(source, split_large=True)
    assert original.column_count == sum(g.column_count for g in parts) == 49
    assert len(parts) > 1
    assert all(g.header_rows == (0,) and g.row_count == 2 for g in parts)
    assert [c.tag.text for g in parts for c in g.cells if c.row == 1] == [str(i) for i in range(48)]
    for g in parts:
        for c in g.cells:
            if c.colspan == 4:
                first = next(value for value in g.cells if value.row == 1 and value.column == c.column)
                assert int(first.tag.text) == int(c.tag.text[1:]) * 4


@pytest.mark.parametrize(("rows", "columns"), [(600, 1), (1, 600), (105, 98)])
def test_table_reflow_handles_large_rectangles_with_bounded_parts(rows: int, columns: int) -> None:
    """仅顶层重排可突破单片尺寸，所有分片仍满足原预算且每个坐标只保留一次。"""
    source = (
        "<table>"
        + "".join("<tr>" + "".join(f"<td>{y},{x}</td>" for x in range(columns)) + "</tr>" for y in range(rows))
        + "</table>"
    )
    with pytest.raises(HtmlTableError):
        parse_html_tables(source)
    parts = parse_html_tables(source, split_large=True)
    assert all(g.row_count <= MAX_TABLE_ROWS and g.column_count <= MAX_TABLE_COLUMNS for g in parts)
    assert all(g.row_count * g.column_count <= MAX_TABLE_SLOTS for g in parts)
    assert sum(len(g.cells) for g in parts) == rows * columns
    assert len({c.tag.text for g in parts for c in g.cells}) == rows * columns


def test_table_reflow_rejects_unbounded_or_unsplittable_spans() -> None:
    """禁止按合并格膨胀的超限网格，不能为强行切片破坏原始跨列关系。"""
    with pytest.raises(HtmlTableError):
        parse_html_tables('<table><tr><td colspan="101">X</td></tr></table>', split_large=True)
    source = '<table><tr><td rowspan="500" colspan="101">X</td></tr>' + "<tr></tr>" * 499 + "</table>"
    with pytest.raises(HtmlTableError, match="occupancy exceeds"):
        parse_html_tables(source, split_large=True)
