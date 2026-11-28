"""用源字形的纵向空带识别被合并到同一正文框的多栏。"""

from bisect import bisect_left
from itertools import groupby, pairwise
from math import ceil
from statistics import median

import numpy as np


def _collapsed_columns(chars, bounds, width):
    """要求各栏在同一批基线上都有连续正文，且每条栏沟的两侧反复有墨迹。"""
    left, top, right, bottom = bounds
    local = [
        (text, box, baseline, em)
        for text, box, baseline, em in chars
        if left <= (box[0] + box[2]) / 2 <= right and top <= (box[1] + box[3]) / 2 <= bottom
    ]
    if len(local) < 8 * 24:
        return False
    em = median(char[3] for char in local)
    if not 0.25 <= em <= 100:
        return False
    rows = []
    for char in sorted(local, key=lambda item: item[2]):
        if not rows or char[2] - rows[-1][0][2] > 0.22 * em:
            rows.append([])
        rows[-1].append(char)
    if len(rows) < 8:
        return False
    step = em / 16
    bins = ceil((right - left) / step) + 1
    ink = np.zeros((len(rows), bins), dtype=bool)
    for i, row in enumerate(rows):
        for _, box, _, _ in row:
            start = max(0, int((box[0] - left) / step))
            ink[i, start : min(bins, ceil((box[2] - left) / step))] = True

    cuts = []
    for free, group in groupby(enumerate(ink.mean(axis=0) <= 0.10), key=lambda item: item[1]):
        if not free:
            continue
        indices = [i for i, _ in group]
        start, end = indices[0], indices[-1] + 1
        if not 0.18 * em <= (end - start) * step <= 2.5 * em or min(start, bins - end) * step < 0.10 * width:
            continue
        bilateral = ink[:, max(0, start - 9) : start].any(axis=1) & ink[:, end : end + 9].any(axis=1)
        if bilateral.mean() >= 0.70:
            cuts.append(left + (start + end) * step / 2)
    if len(cuts) < 2:
        return False
    widths = [b - a for a, b in pairwise([left, *cuts, right])]
    if min(widths) < 0.10 * width:
        return False
    populated = 0
    for row in rows:
        lanes = [[] for _ in widths]
        for text, box, _, _ in row:
            lanes[bisect_left(cuts, (box[0] + box[2]) / 2)].append((text, box))
        if all(
            sum(text.isalpha() for text, _ in lane) >= 8
            and max(box[2] for _, box in lane) - min(box[0] for _, box in lane) >= 0.65 * lane_width
            for lane, lane_width in zip(lanes, widths)
        ):
            populated += 1
    return populated >= 0.80 * len(rows)


def collapsed_column_risk(blocks, read_size, read_lines):
    """先筛宽幅多行正文，首次命中候选时才读取页面尺寸和可见字形。"""
    chars = None
    for block in blocks:
        if block.get("type") != "text" or block.get("angle") or len(block.get("lines") or ()) < 8:
            continue
        left, top, right, bottom = block["bbox"]
        if right - left < 0.60 or bottom - top < 0.045:
            continue
        if chars is None:
            width, height = read_size()
            chars = [
                (char["char"], char.get("tight_bbox") or char["bbox"], char["origin"][1], char["font"]["size"])
                for line in read_lines()
                for span in line.get("spans", ())
                for char in span.get("chars", ())
                if char.get("origin") and char["char"].strip() and (char.get("font") or {}).get("size", 0) > 0
            ]
        if _collapsed_columns(chars, (left * width, top * height, right * width, bottom * height), width):
            return 30, f"同一正文框跨越多条贯通栏沟，区域 {tuple(block['bbox'])}"
    return None
