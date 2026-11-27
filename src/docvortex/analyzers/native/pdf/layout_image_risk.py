"""验证原生图框是否同时吞入局部表格和相邻的独立文字段落。"""

from bisect import bisect_left
from collections import defaultdict
import re

from .layout_overlap_risk import _declared_child
from .layout_risk import _block_text
from .geometry import _bbox_area, _bbox_overlap_in_first, _bbox_union_many, _coerce_bbox


def _projection_members(text):
    """按原生图内投影辨认真实交付给图像的字段行及连续文字，以便和源行精确配对。"""
    records, prose = set(), set()
    for line in text.splitlines():
        fields = re.split(r"[ \t]{2,}|\t", line.strip())
        key = "".join(line.split())
        if len(fields) >= 2:
            if any(c.isalpha() for c in fields[0]) and any(c.isdigit() for c in fields[-1]):
                records.add(key)
        elif sum(c.isalpha() for c in key) >= 16:
            prose.add(key)
    return records, prose


def _local_rule_bands(image, horizontal):
    """从大图内部取出只覆盖一侧、端点重复的横线，保留至少四个不同行带。"""
    left, top, right, bottom = image
    width = right - left
    tolerance = 0.005 * width
    groups = defaultdict(list)
    for x, y, end, base in horizontal:
        if (
            left - tolerance <= x < end <= right + tolerance
            and top <= y <= base <= bottom
            and 0.15 * width <= end - x <= 0.60 * width
            and max(x - left, right - end) >= 0.25 * width
        ):
            groups[round(x / tolerance), round(end / tolerance)].append((x, end, (y + base) / 2))
    for band in groups.values():
        levels = sorted({row[2] for row in band})
        if len(levels) >= 4:
            yield min(row[0] for row in band), max(row[1] for row in band), levels


def _prose_regions(boxes, horizontal):
    """按栏首、行高、行距连接连续说明行，横穿说明区的格线终止该段。"""
    columns = []
    for box in sorted(set(boxes)):
        if not columns or box[0] - columns[-1][0][0] > box[3] - box[1]:
            columns.append([])
        columns[-1].append(box)
    for column in columns:
        run = []
        for box in sorted(column, key=lambda b: b[1]):
            if run:
                prev = run[-1]
                h = prev[3] - prev[1]
                width = prev[2] - prev[0]
                lined = any(
                    prev[1] <= y <= box[1] and min(end, prev[2]) - max(x, prev[0]) >= 0.55 * width
                    for x, y, end, _ in horizontal
                )
                if lined or not (0.60 * h <= box[3] - box[1] <= 1.55 * h and 0.65 * h <= box[1] - prev[1] <= 1.9 * h):
                    if len(run) >= 3:
                        yield run
                    run = []
            run.append(box)
        if len(run) >= 3:
            yield run


def _table_regions(rows, bands):
    """把字段行与下边横线逐一配对，并按行距隔开同列但相距很远的两张表。"""
    for left, right, levels in bands:
        mapped = {}
        for box, key in rows:
            mid = (box[1] + box[3]) / 2
            i = bisect_left(levels, mid)
            if (
                left - 2 <= box[0]
                and box[2] <= right + 2
                and box[2] - box[0] >= 0.45 * (right - left)
                and i < len(levels)
                and levels[i] - mid <= 1.8 * (box[3] - box[1])
            ):
                mapped[i] = (box, key)
        run = []
        for i in sorted(mapped):
            box, key = mapped[i]
            if run and box[1] - run[-1][0][3] > 2.5 * (box[3] - box[1]):
                if len({k for _, k in run}) >= 4:
                    yield (left, run[0][0][1], right, run[-1][0][3]), len(run)
                run = []
            run.append((box, key))
        if len({k for _, k in run}) >= 4:
            yield (left, run[0][0][1], right, run[-1][0][3]), len(run)


def _independent_prose(runs, table, gutter):
    """表旁三行说明可独立成区；表上下须有同时并排的两个正文段，排除普通表注。"""
    left, top, right, bottom = table
    separate = []
    for run in runs:
        region = _bbox_union_many(run)
        if region[2] <= left - gutter or region[0] >= right + gutter:
            same_band = [b for b in run if top <= (b[1] + b[3]) / 2 <= bottom]
            if len(same_band) >= 3:
                return "旁侧连续正文", _bbox_union_many(same_band)
        if len(run) >= 4 and (region[3] < top or region[1] > bottom):
            line_height = run[0][3] - run[0][1]
            for old, other_height in separate:
                # 栏沟按段落自己的字号衡量；小字号的真实双栏可能只隔一个字高。
                column_gap = max(line_height, other_height)
                overlap = min(old[3], region[3]) - max(old[1], region[1])
                if (region[2] <= old[0] - column_gap or region[0] >= old[2] + column_gap) and overlap >= 0.55 * min(
                    old[3] - old[1], region[3] - region[1]
                ):
                    return "另外两栏连续正文", _bbox_union_many((old, region))
            separate.append((region, line_height))
    return None


def absorbed_table_and_prose(objects, size, horizontal, source_lines):
    """只对具有多列投影及单侧横线的候选读取源行，确认两个区域都未交付给独立原生块。"""
    if source_lines is None or len(horizontal) < 4:
        return None
    visible = None
    for kind, box, text, block in objects:
        if kind != "image" or block.get("angle") or box[2] - box[0] < 0.5 or box[3] - box[1] < 0.22 or "\n" not in text:
            continue
        records, prose = _projection_members(text)
        if len(records) < 4 or len(prose) < 3:
            continue
        image = tuple(v * s for v, s in zip(box, size * 2))
        bands = list(_local_rule_bands(image, horizontal))
        if not bands:
            continue
        if visible is None:
            visible = []
            owners = [
                tuple(v * s for v, s in zip(b, size * 2))
                for k, b, _, _ in objects
                if k in {"text", "paragraph_title", "doc_title", "table", "code", "algorithm", "caption", "header", "footer"}
            ]
            for line in source_lines():
                rect = _coerce_bbox(line["bbox"])
                if line["rotation"] or not rect or any(_bbox_overlap_in_first(rect, o) >= 0.8 for o in owners):
                    continue
                key = "".join("".join(s["text"] for s in line["spans"]).split())
                visible.append((rect, key))
        rows = [(b, key) for b, key in visible if _bbox_overlap_in_first(b, image) >= 0.95 and key in records]
        paragraphs = [b for b, key in visible if _bbox_overlap_in_first(b, image) >= 0.95 and key in prose]
        runs = list(_prose_regions(paragraphs, horizontal))
        for table, count in _table_regions(rows, bands):
            found = _independent_prose(runs, table, 0.04 * (image[2] - image[0]))
            if found:
                kind, region = found
                return (
                    f"大图独占 {count} 行带横线的字段表及{kind}；表区 {tuple(round(v) for v in table)} pt，"
                    f"正文区 {tuple(round(v) for v in region)} pt"
                )
    return None


_PROSE_OWNERS = {
    "text",
    "paragraph_title",
    "doc_title",
    "table",
    "caption",
    "code",
    "algorithm",
    "header",
    "footer",
    "footnote",
    "page_footnote",
    "list",
}
_CJK = re.compile(r"[\u3400-\u9fff]")


def prose_image_candidate(block):
    """剔除背景、旋转图和过小图件，保留可能跨越正文的大图。"""
    if block.get("type") != "image" or block.get("angle") or not (box := _coerce_bbox(block.get("bbox"))):
        return False
    w, h = box[2] - box[0], box[3] - box[1]
    return w * h >= 0.10 and min(w, h) < 0.90 and not (block.get("_pdf_structure") or {}).get("backdrop")


def _prose_runs(rows):
    """按左缘分栏并验证连续基线与相近行高，输出可独立阅读的印刷行序列。"""
    columns = []
    for box, text in sorted(rows):
        if not columns or box[0] - columns[-1][0][0][0] > 1.2 * (box[3] - box[1]):
            columns.append([])
        columns[-1].append((box, text))
    for column in columns:
        run = []
        for box, text in sorted(column, key=lambda item: item[0][1]):
            if run:
                prev = run[-1][0]
                em = prev[3] - prev[1]
                if not (0.55 * em <= box[1] - prev[1] <= 2.2 * em and 0.65 * em <= box[3] - box[1] <= 1.6 * em):
                    yield run
                    run = []
            run.append((box, text))
        if run:
            yield run


def _clipped_sentence(image, box, region, owners, size, source_lines, projection):
    """用交付末行和图内投影逐字复核紧邻的无归属续行，距离均以末行字高衡量。"""
    if not projection.strip():
        return False
    endings = []
    for block, _ in owners:
        if block["type"] != "text" or not block.get("lines") or _declared_child(block, image, box):
            continue
        last = _coerce_bbox(block["lines"][-1].get("bbox"))
        if not last or not 0.12 <= _bbox_overlap_in_first(last, box) < 0.95:
            continue
        text = _block_text(block).strip()
        if len(text) >= 16 and text[-1].isalpha():
            endings.append(tuple(v * scale for v, scale in zip(last, size * 2)))
    if not endings:
        return False
    projected = {"".join(value.split()) for value in projection.splitlines()}
    for line in source_lines():
        rect = _coerce_bbox(line.get("bbox"))
        if not rect or line.get("rotation") or _bbox_overlap_in_first(rect, region) < 0.93:
            continue
        for x, top, _, bottom in endings:
            em = bottom - top
            if (
                -0.20 * em <= rect[1] - bottom <= 0.70 * em
                and abs(x - rect[0]) <= 1.6 * em
                and 0.65 * em <= rect[3] - rect[1] <= 1.55 * em
            ):
                break
        else:
            continue
        value = "".join(span.get("text", "") for span in line.get("spans", ())).strip()
        if (
            len(value) >= 10
            and value[0].islower()
            and len(value.split()) >= 2
            and "".join(value.split()) in projected
            and not any(_bbox_overlap_in_first(rect, owner) >= 0.70 for _, owner in owners)
        ):
            return True
    return False


def image_prose_absorption_risk(blocks, size, source_lines):
    """复核被图框截断、独占或重复交付的正文，正常照片、图例及已声明子块不计分。"""
    owners = [
        (b, tuple(v * s for v, s in zip(b["bbox"], size * 2)))
        for b in blocks
        if b.get("type") in _PROSE_OWNERS and b.get("bbox")
    ]
    best = None
    for image in blocks:
        if not prose_image_candidate(image):
            continue
        box = tuple(image["bbox"])
        region = tuple(v * s for v, s in zip(box, size * 2))
        overlaps = [
            (b, rect, _bbox_overlap_in_first(rect, region))
            for b, rect in owners
            if b["type"] in {"paragraph_title", "text"} and not _declared_child(b, image, box)
        ]
        intersected = [b for b, _, share in overlaps if share >= 0.45]
        if _bbox_area(box) >= 0.12 and len(intersected) >= 3:
            prose = "".join(_block_text(b) for b in intersected)
            if len(prose.strip()) >= 200 or len(_CJK.findall(prose)) >= 80:
                best = 30, f"图框覆盖 {len(intersected)} 个独立正文块各至少 45%，区域 {box}"
        projection = _block_text(image)
        if _clipped_sentence(image, box, region, owners, size, source_lines, projection):
            return 35, f"图框截断正文末句，紧邻的无归属续行与图内投影一致，区域 {box}"
        # 正常图示可以完整承载可提取正文；图外紧邻的独立图题和无正文截断是明确的归属证据。
        if (
            projection.strip()
            and not any(0.05 < share < 0.95 for _, _, share in overlaps)
            and any(
                b.get("type") == "caption"
                and (
                    _declared_child(b, image, box)
                    or (
                        0 <= caption[1] - region[3] <= 1.6 * (caption[3] - caption[1])
                        and region[0] - 1 <= caption[0] < caption[2] <= region[2] + 1
                    )
                )
                for b, caption in owners
            )
        ):
            continue
        if len(_projection_members(projection)[0]) >= 4:
            # 带反复字段列的图由带格线的局部表格检测器区分正文、表注和格内说明。
            continue
        if (
            not projection.strip()
            and any(share >= 0.95 for _, _, share in overlaps)
            and not any(0.05 <= share < 0.95 for _, _, share in overlaps)
        ):
            continue
        projected_lines = {"".join(t.split()) for t in projection.splitlines()}
        rows = []
        for line in source_lines():
            rect = _coerce_bbox(line.get("bbox"))
            if not rect or line.get("rotation"):
                continue
            if rect[2] - rect[0] < 0.30 * size[0] or any(_bbox_overlap_in_first(rect, owner) >= 0.70 for _, owner in owners):
                continue
            text = "".join(span.get("text", "") for span in line.get("spans", ())).strip()
            share = _bbox_overlap_in_first(rect, region)
            if share < 0.50 or (share < 0.90 and "".join(text.split()) not in projected_lines):
                continue
            cjk = len(_CJK.findall(text))
            if cjk < 14 and (sum(c.isalpha() for c in text) < 20 or len(re.findall(r"[^\W\d_]+", text)) < 4):
                continue
            rows.append((rect, text))
        for run in _prose_runs(rows):
            if len(run) < 2:
                continue
            ink = "".join(t for _, t in run)
            if len(run) >= 3 and (len("".join(ink.split())) >= 110 or len(_CJK.findall(ink)) >= 50):
                return 35, f"图框吞入同栏连续 {len(run)} 行无正文块承接的文字，区域 {box}"
            first, last = run[0][0], run[-1][0]
            if any(
                0.05 < share < 0.95
                and min(abs(rect[3] - first[1]), abs(last[3] - rect[1])) <= 2 * (first[3] - first[1])
                and abs(rect[0] - first[0]) <= 0.04 * size[0]
                for _, rect, share in overlaps
            ):
                return 35, f"正文在图边中断，紧邻的 {len(run)} 行留在图框内，区域 {box}"
    return best
