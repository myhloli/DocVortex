"""将 iWork 画布中的独立表格按原有边界投影到 Office 模型块。"""

from __future__ import annotations

import html
from collections.abc import Callable
from datetime import datetime, timedelta
from decimal import ROUND_HALF_UP, Decimal, localcontext
from io import StringIO

from .....content.spans import text_spans
from .....errors import DocumentError, ResourceLimitError
from .....result import Diagnostic
from .....schema import BlockType
from ..limits import MAX_GRID_SLOTS


def _display_value(value: str | float, unit: str = "", places: int | None = None) -> str:
    """日期使用 Numbers 原生的无时区纪元，十进制按当前格式显示，不重算公式。"""
    if unit == "date":
        date = datetime(2001, 1, 1) + timedelta(seconds=float(value))
        return date.isoformat(sep=" ").removesuffix(" 00:00:00")
    if not unit and places is None:
        return str(value)
    with localcontext() as context:
        context.prec = 36
        context.rounding = ROUND_HALF_UP
        number = Decimal(value)
        if unit == "%":
            number = number.scaleb(2)
        if abs(number.adjusted()) > 64:
            text = str(number)
        elif places is not None:
            text = f"{number:.{places}f}"
        else:
            text = format(number.normalize(), "f")
    return f"{text}%" if unit == "%" else f"{text} {unit}".rstrip()


def _table_html(table: dict, diagnostics: list[Diagnostic]) -> str:
    """以原表坐标记录单元格，只在序列化时跳过隐藏行列和合并的覆盖格。"""
    rows, cols = table["rows"], table["columns"]
    if rows * cols > MAX_GRID_SLOTS:
        raise ResourceLimitError("iWork table exceeds the grid limit")
    hidden_rows = set(table["hidden_rows"])
    hidden_cols = set(table["hidden_columns"])
    cells = {}
    for row, col, *payload in table["cells"]:
        if row in hidden_rows or col in hidden_cols:
            continue
        try:
            text = _display_value(*payload)
        except OverflowError:
            diagnostics.append(Diagnostic("iwork_invalid_date", f"Invalid date in {table['name']} at ({row}, {col})"))
            continue
        if text:
            cells[row, col] = "<br>".join(html.escape(text).splitlines())
    if not cells:
        return ""

    # 表尾的空白模板行列无需写出，内部空格和跨越空白区的合并范围必须保留。
    bottom = max(r for r, _ in cells) + 1
    right = max(c for _, c in cells) + 1
    spans = {}
    covered = bytearray(rows * cols) if table["merges"] else bytearray()
    for r, c, height, width in table["merges"]:
        if not (0 <= r < r + height <= rows and 0 <= c < c + width <= cols):
            raise DocumentError("open_failed", "Invalid iWork merged cell range")
        if r in hidden_rows or c in hidden_cols:
            # 合并起点不可见时保留其余空白单元格，防止后续列向前错位。
            continue
        for i in range(r, r + height):
            start = i * cols + c
            if any(covered[start : start + width]):
                raise DocumentError("open_failed", "Overlapping iWork merged cells")
            covered[start : start + width] = b"\x01" * width
        h = sum(i not in hidden_rows for i in range(r, r + height))
        w = sum(i not in hidden_cols for i in range(c, c + width))
        spans[r, c] = (f' rowspan="{h}"' if h > 1 else "") + (f' colspan="{w}"' if w > 1 else "")
        bottom, right = max(bottom, r + height), max(right, c + width)

    output = StringIO()
    output.write("<table>")
    for r in range(bottom):
        if r in hidden_rows:
            continue
        output.write("<tr>")
        for c in range(right):
            if c in hidden_cols or (covered and covered[r * cols + c] and (r, c) not in spans):
                continue
            tag = "th" if r < table["header_rows"] or c < table["header_columns"] else "td"
            output.write(f"<{tag}{spans.get((r, c), '')}>{cells.get((r, c), '')}</{tag}>")
        output.write("</tr>")
    output.write("</table>")
    return output.getvalue()


def table_blocks(table: dict, diagnostics: list[Diagnostic]) -> list[dict]:
    """保留可见表名，区分空白表格和无法解码的旧版行存储。"""
    name = table["name"]
    if problem := table["problem"]:
        message = f"Cannot decode iWork table {name!r}: {problem}"
        if not table["cells"]:
            code = "file_type_unsupported" if "no version-5 cell storage" in problem else "open_failed"
            raise DocumentError(code, message)
        diagnostics.append(Diagnostic("iwork_incomplete_table", message))
    if table["unresolved"]:
        diagnostics.append(Diagnostic("iwork_uncached_value", f"Unavailable cell values in {name!r}: {table['unresolved']}"))
    content = _table_html(table, diagnostics)
    if not content:
        return []
    blocks = []
    if name and table["show_name"]:
        blocks.append({"type": BlockType.TABLE_CAPTION, "content": text_spans(name)})
    blocks.append({"type": BlockType.TABLE, "content": content})
    return blocks


def numbers_pages(
    sheets: list[dict], emit: Callable[[int], list[dict]], ordered: Callable[[list[int]], list[int]]
) -> list[list[dict]]:
    """每个可见工作表单独分页，同一画布中的表格、图表和文本框按几何顺序输出。"""
    pages = [[block for identifier in ordered(sheet["drawables"]) for block in emit(identifier)] for sheet in sheets]
    if sum(bool(page) for page in pages) > 1:
        for sheet, page in zip(sheets, pages, strict=True):
            if page and sheet["name"]:
                title = text_spans(sheet["name"])
                if page[0]["type"] == BlockType.TABLE_CAPTION and page[0]["content"] == title:
                    page.pop(0)
                page.insert(0, {"type": BlockType.PARAGRAPH_TITLE, "level": 2, "content": title})
    return pages
