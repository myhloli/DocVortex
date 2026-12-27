"""读取 tabular 的顶层行列节点，嵌套或歧义结构交给源码降级。"""

from __future__ import annotations

from html import escape
from typing import Any

from pylatexenc.latexwalker import LatexCharsNode, LatexCommentNode, LatexEnvironmentNode, LatexMacroNode, LatexSpecialsNode

from ....errors import ResourceLimitError
from ..office.limits import MAX_GRID_SLOTS
from .inline import InlineParser, argument, source


def _cell_html(spans: list[dict[str, Any]]) -> str:
    """转义单元格文字并沿用原生表格的公式标记。"""
    parts = []
    for span in spans:
        if span["type"] == "hyperlink":
            parts.append(f'<a href="{escape(span["url"])}">{_cell_html(span["content"])}</a>')
            continue
        text = escape(span["content"], quote=False)
        if span["type"] == "equation_inline":
            parts.append(f"<eq>{text}</eq>")
        elif span["type"] == "code_inline":
            parts.append(f"<code>{text}</code>")
        else:
            for style, tag in (("bold", "strong"), ("italic", "em"), ("superscript", "sup"), ("subscript", "sub")):
                if style in span.get("styles", []):
                    text = f"<{tag}>{text}</{tag}>"
            parts.append(text.replace("\n", "<br/>"))
    return "".join(parts)


def _rows(nodes: list[Any]) -> list[list[list[Any]]] | None:
    """只切分直接子节点的 & 和双反斜线，保留转义字符和公式内部对齐。"""
    rows = []
    row: list[list[Any]] = [[]]
    for node in nodes:
        if isinstance(node, LatexEnvironmentNode):
            return None
        if isinstance(node, LatexCommentNode):
            continue
        if isinstance(node, LatexSpecialsNode) and node.specials_chars == "&":
            row.append([])
        elif isinstance(node, LatexMacroNode) and node.macroname in {"\\", "tabularnewline"}:
            rows.append(row)
            row = [[]]
        elif isinstance(node, LatexMacroNode) and node.macroname in {
            "hline",
            "cline",
            "toprule",
            "midrule",
            "bottomrule",
            "cmidrule",
            "rule",
            "specialrule",
        }:
            continue
        else:
            row[-1].append(node)
    if len(row) > 1 or any(not isinstance(n, LatexCharsNode) or n.chars.strip() for n in row[0]):
        rows.append(row)
    return rows


def table_html(parts: list[str | list[dict[str, Any]]]) -> str:
    """在整张表验证成功且公式已转换后，才转义并拼接单元格。"""
    return "".join(part if isinstance(part, str) else _cell_html(part) for part in parts)


def parse_table(node: LatexEnvironmentNode, parser: InlineParser) -> list[str | list[dict[str, Any]]] | None:
    """保留单元格 Span，验证各行宽度和显式跨格占位，拒绝猜测缺失单元格。"""
    rows = _rows(node.nodelist)
    if not rows:
        return None
    width = None
    covered: dict[int, int] = {}
    output: list[str | list[dict[str, Any]]] = ["<table><tbody>"]
    for y, row in enumerate(rows):
        x = 0
        output.append("<tr>")
        for cell in row:
            visible = [n for n in cell if not isinstance(n, LatexCharsNode) or n.chars.strip()]
            if covered.get(x, 0) > y:
                if visible:
                    return None
                x += 1
                continue
            attrs = ""
            colspan = 1
            merged = [n for n in visible if getattr(n, "macroname", None) in {"multicolumn", "multirow"}]
            if merged:
                if len(visible) != 1:
                    return None
                obj = merged[0]
                count = source(argument(obj, 0)).strip()
                if not count.isdecimal() or len(count) > 6 or int(count) < 1:
                    return None
                size = int(count)
                if obj.macroname == "multirow":
                    if y + size > len(rows):
                        return None
                    covered[x] = y + size
                    attrs = f' rowspan="{size}"'
                else:
                    colspan = size
                    attrs = f' colspan="{size}"'
                cell = argument(obj)
            if parser.table_slots + (x + colspan) * len(rows) > MAX_GRID_SLOTS:
                raise ResourceLimitError("TeX tables exceed the grid limit")
            if colspan > 1 and any(covered.get(i, 0) > y for i in range(x, x + colspan)):
                return None
            output.extend((f"<td{attrs}>", parser.spans(cell), "</td>"))
            x += colspan
        if width is not None and width != x:
            return None
        width = x
        output.append("</tr>")
    output.append("</tbody></table>")
    parser.table_slots += len(rows) * width
    return output
