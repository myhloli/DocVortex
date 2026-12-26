"""Numbers 工作表、表格结果及可见范围的回归测试。"""

from io import BytesIO
from pathlib import Path
from zipfile import ZipFile

import pytest
from bs4 import BeautifulSoup

from docvortex import parse, render_artifact
from docvortex.analyzers.native.office.iwork.tables import numbers_pages, table_blocks
from docvortex.errors import DocumentError, ResourceLimitError
from docvortex.schema import BlockType

SAMPLE = Path(__file__).parents[1] / "fixtures/iwork/sample.numbers"


def _table(**values: object) -> dict:
    """构建与 Rust 表格投影一致的稀疏数据，便于精确校验单元格语义。"""
    return {
        "name": "费用",
        "show_name": True,
        "rows": 4,
        "columns": 3,
        "cells": [],
        "header_rows": 1,
        "header_columns": 0,
        "hidden_rows": [],
        "hidden_columns": [],
        "merges": [],
        "problem": None,
        "unresolved": 0,
        **values,
    }


def test_numbers_keeps_saved_formula_result_and_table_caption() -> None:
    """读取实际 Numbers 包，检查源表名、Unicode、公式缓存和无内容的尾列。"""
    result = parse(SAMPLE)
    assert not result.diagnostics
    assert result.middle_json.metadata.document.page_count_kind == "sheet"
    [page] = result.middle_json.pages
    [table] = page.blocks
    assert table.type == BlockType.TABLE
    caption, body = table.content
    assert caption.content[0].content == "Q1"
    rows = BeautifulSoup(body.content, "html.parser").find_all("tr")
    assert [[c.get_text() for c in row.find_all(["th", "td"])] for row in rows] == [
        ["Region", "Units"],
        ["Zürich", "1240"],
        ["", "980"],
        ["", "2220"],
    ]
    assert "2220" in render_artifact(result.middle_json, "markdown").content.decode()


@pytest.mark.parametrize("part", ["Tile-", "DataList-"])
def test_numbers_missing_referenced_parts_fail_explicitly(part: str) -> None:
    """缺少数据分块或字符串字典时不能返回空表或悄悄删除列名。"""
    data = BytesIO()
    with ZipFile(SAMPLE) as original, ZipFile(data, "w") as altered:
        for name in original.namelist():
            if part not in name:
                altered.writestr(name, original.read(name))
    with pytest.raises(DocumentError, match="Missing iWork table") as error:
        parse(data.getvalue(), file_suffix="numbers")
    assert error.value.code == "open_failed"


def test_numbers_multiple_tables_preserve_sheet_and_drawing_order() -> None:
    """同名表格按画布顺序独立输出，空工作表不被删除。"""
    sheets = [
        {"name": "一", "drawables": [2, 1]},
        {"name": "空", "drawables": []},
        {"name": "二", "drawables": [3]},
    ]

    def emit(identifier: int) -> list[dict]:
        """模拟按绘图对象 ID 取出重名的独立表格。"""
        return table_blocks(_table(cells=[[0, 0, str(identifier)]]), [])

    first, blank, last = numbers_pages(sheets, emit, sorted)
    assert first[0]["content"][0]["content"] == "一"
    assert last[0]["content"][0]["content"] == "二"
    assert not blank
    assert [BeautifulSoup(b["content"], "html.parser").get_text() for b in first if b["type"] == BlockType.TABLE] == ["1", "2"]


def test_numbers_formats_typed_values_without_losing_decimal_precision() -> None:
    """区分普通文本、十进制缓存和日期，保留跨日时间与显式小数位。"""
    table = _table(
        show_name=False,
        cells=[
            [0, 0, "<i>\n金额&"],
            [0, 1, "0.125", "%", 1],
            [0, 2, "0.5", "%", None],
            [1, 0, "123456789012345678.235", "CNY", 2],
            [1, 1, -1, "date"],
            [1, 2, 86400, "date"],
        ],
    )
    [block] = table_blocks(table, [])
    assert "&lt;i&gt;<br>金额&amp;" in block["content"]
    assert [c.get_text() for c in BeautifulSoup(block["content"], "html.parser").find_all(["th", "td"])] == [
        "<i>金额&",
        "12.5%",
        "50%",
        "123456789012345678.24 CNY",
        "2000-12-31 23:59:59",
        "2001-01-02",
    ]


def test_numbers_merges_clip_hidden_rows_and_columns() -> None:
    """隐藏行列与合并区域相交时按可见坐标修正跨度，后续列仍然对齐。"""
    table = _table(
        columns=4,
        cells=[[0, 0, "总计"], [0, 3, "备注"], [1, 3, "隐藏"], [3, 1, "隐藏"], [3, 3, "保留"]],
        merges=[[0, 0, 3, 3]],
        hidden_rows=[1],
        hidden_columns=[1],
    )
    content = table_blocks(table, [])[-1]["content"]
    assert '<th rowspan="2" colspan="2">总计</th><th>备注</th>' in content
    assert "<tr><td></td><td></td><td>保留</td></tr>" in content
    assert "隐藏" not in content


def test_numbers_blank_unsupported_and_oversized_tables_are_distinct() -> None:
    """合法空表无输出，旧存储和超限表分别返回明确错误。"""
    assert table_blocks(_table(), []) == []
    with pytest.raises(DocumentError) as error:
        table_blocks(_table(problem="row 0: no version-5 cell storage"), [])
    assert error.value.code == "file_type_unsupported"
    with pytest.raises(ResourceLimitError):
        table_blocks(_table(rows=2_000_000), [])
    with pytest.raises(DocumentError, match="Overlapping"):
        table_blocks(_table(cells=[[0, 0, "A"]], merges=[[0, 0, 2, 1], [1, 0, 2, 1]]), [])
