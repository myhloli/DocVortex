"""用可见的物理行验证 HTML 合行及表底漏交付的独立数据行。"""

import re

from lxml import etree, html

from .geometry import _bbox_area, _bbox_overlap_in_first
from .layout_native_conflicts import _source_rows

_NUMBER = re.compile(r"\d+(?:\.\d+)?")
_FORMATTED_NUMBER = re.compile(r"[+-]?(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?%?")
_MEASUREMENT = re.compile(r"(?:\d+\.\d+|\d{2,})")
_VALUE = re.compile(r"[()\d.,±+−–%/-]+")
_TOTAL = re.compile(r"合计|总计|小计|\b(?:total|subtotal|sum)\b", re.I)
_NOTE = re.compile(r"^(?:notes?\b|sources?\b|注[：:]|资料来源|数据来源|来源)", re.I)


def _joined_columns(rows, cells, depth, *, measurement_pair=False):
    """在同一 HTML 行的不同单元格验证相同起始基线、对齐列内的连续值。"""
    # 若整格在一条物理基线上已经存在，不能把相邻行中的短数字凑成同一个值。
    physical_values = {value for _, parts, _ in rows for _, value in parts}
    cells = [(j, cell) for j, cell in enumerate(cells) if "".join(cell.split()) not in physical_values]
    # 窄列中的单个金额或百分数也可能跨两条基线，不能作为二行合并证据。
    singles = {j for j, cell in cells if _FORMATTED_NUMBER.fullmatch("".join(cell.split()))} if depth == 2 else set()
    if len(cells) - len(singles) < 2:
        return False
    hits = {}
    ambiguous_pair = False
    for i, (y, parts, em) in enumerate(rows):
        for box, value in parts:
            if not _VALUE.fullmatch(value) or not _NUMBER.search(value):
                continue
            values = [value]
            for _, following, _ in rows[i + 1 : i + 2 if measurement_pair else None]:
                matches = [
                    text
                    for rect, text in following
                    if min(abs(rect[0] - box[0]), abs(rect[2] - box[2]), abs(rect[0] + rect[2] - box[0] - box[2]) / 2) < em
                    and _VALUE.fullmatch(text)
                    and _NUMBER.search(text)
                ]
                if not matches:
                    continue
                if len(matches) != 1:
                    break
                values.append(matches[0])
                if len(values) == depth:
                    break
            if len(values) < depth or len(set(values)) < 2:
                continue
            if depth == 2:
                primary, secondary = values
                paired_subvalue = not primary.startswith("(") and (
                    (secondary.startswith("(") and secondary.endswith(")"))
                    or (secondary.endswith("%") and not primary.endswith("%"))
                )
                if paired_subvalue:
                    continue
            split_number = depth == 2 and (
                values[0].endswith((".", ","))
                or values[1].startswith((".", ","))
                or ("." in values[0] and values[1].isdigit())
            )
            if measurement_pair and not all(_MEASUREMENT.fullmatch(value) for value in values):
                continue
            # 只允许各值内部自带空格；两条基线交界处必须确实粘在一起。
            pattern = "".join(r"\s*".join(map(re.escape, value)) for value in values)
            for j, cell in cells:
                if re.fullmatch(pattern, cell) if depth == 2 else re.match(pattern, cell):
                    ambiguous = split_number or j in singles
                    for prior_col, prior_box, prior_ambiguous in hits.get(y, ()):
                        if prior_col != j and prior_box[2] < box[0]:
                            if not (ambiguous or prior_ambiguous):
                                return True
                            ambiguous_pair = True
                    hits.setdefault(y, []).append((j, box, ambiguous))
    if ambiguous_pair and not measurement_pair:
        # 二行证据不足时，仅当同一 HTML 行另有两列粘连至少三个原值，才确认合行。
        return _joined_columns(rows, [cell for j, cell in cells if j not in singles], 3)
    return False


def _collapsed_rows(block, bounds, lines):
    """将物理多列基线与单元格中的原值逐字配对，排除长段落换行。"""
    markup = block.get("content")
    if not isinstance(markup, str) or not markup.lstrip().startswith("<table") or _bbox_area(block["bbox"]) < 0.04:
        return None
    try:
        table = html.fromstring(markup)
    except (ValueError, etree.ParserError):
        return None
    html_rows = table.xpath("./tr|./thead/tr|./tbody/tr|./tfoot/tr")
    data_rows = [row for row in html_rows if row.getparent().tag != "thead" and row.find("td") is not None]
    candidates = [
        [cell.text_content().strip() for cell in row.iterchildren("td") if not cell.xpath(".//br|.//p|.//div|.//table")]
        for row in data_rows
    ]
    candidates = [
        cells
        for cells in candidates
        if sum(len(_NUMBER.findall(cell)) >= 2 or bool(re.search(r"\d{2,}", cell)) for cell in cells) >= 2
    ]
    if not candidates:
        return None
    segments = {}
    rows = [
        (y, segments[y], em)
        for y, boxes, em in _source_rows(lines, bounds, baseline=True, segment_text=segments)
        if len(boxes) >= 2
    ]
    count = len(rows)
    depths = []
    if count >= 4 and (len(html_rows) <= 2 or len(data_rows) == 1):
        depths.append(3)
    if count >= max(3, len(html_rows) + 2):
        depths.append(2)
    if count == len(html_rows) + 1 and count >= 3 and any(
        _joined_columns(rows, cells, 2, measurement_pair=True) for cells in candidates
    ):
        return f"表格 {count} 条物理多列行仅输出 {len(html_rows)} 条 HTML 行，同一行两列精确粘连相邻测量值"
    if any(_joined_columns(rows, cells, depth) for cells in candidates for depth in depths):
        return f"表格 {count} 条物理多列行仅输出 {len(html_rows)} 条 HTML 行，同一行至少两列粘连了跨基线的数值"
    return None


def table_row_integrity_risk(blocks, size, lines, geometry):
    """从同页各表取最强证据，漏行须处在表宽内且没有任何输出块承接。"""
    owners = [tuple(v * s for v, s in zip(b["bbox"], size * 2)) for b in blocks if b.get("bbox")]
    best = None
    for block in blocks:
        if block.get("type") != "table" or block.get("angle"):
            continue
        box = block["bbox"]
        if box[3] - box[1] < 0.08:
            continue
        bounds = tuple(v * s for v, s in zip(box, size * 2))
        if reason := _collapsed_rows(block, bounds, lines):
            return 50, reason
        x, _, end, bottom = bounds
        band = (x - 0.02 * size[0], bottom - 0.005 * size[1], end + 0.02 * size[0], bottom + 0.045 * size[1])
        texts = {}
        for y, parts, _ in _source_rows(lines, band, segment_text=texts, baseline=True):
            value = " ".join(text for _, text in texts[y])
            if _NOTE.match(value) or not _NUMBER.search(value):
                continue
            if any(_bbox_overlap_in_first(part, owner) >= 0.5 for part in parts for owner in owners):
                continue
            ruled = len(parts) >= 2 and any(
                line.orientation == "horizontal"
                and max(p[3] for p in parts) <= line.bbox[1] <= band[3]
                and min(end, line.bbox[2]) - max(x, line.bbox[0]) >= 0.70 * (end - x)
                for line in getattr(geometry, "drawing_lines", ())
            )
            if ruled or _TOTAL.search(value):
                best = 30, f"表底 y={box[3]:.3f} 下方的汇总或带边线数据行没有输出块承接"
    return best
