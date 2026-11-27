"""用有交点的纵横轨道和格内文字验证未交付的有框表格。"""

from bisect import bisect_right
from collections import defaultdict

from .geometry import _bbox_overlap_in_first


def _continuous_rules(parts):
    """合并同轨相接的边，分离留有空白的面板和相距较远的格线。"""
    tracks = defaultdict(list)
    for pos, start, end in parts:
        tracks[round(pos)].append((start, end))
    for pos, intervals in tracks.items():
        start, end = min(intervals)
        for a, b in sorted(intervals):
            if a > end + 1.5:
                yield pos, start, end
                start, end = a, b
            else:
                end = max(end, b)
        yield pos, start, end


def _populated_grid(blocks, size, xs, ys):
    """排除已有容器，再验证正文实际位于至少两个单元格列中。"""
    w, h = size
    region = (xs[0] / w, ys[0] / h, xs[-1] / w, ys[-1] / h)
    cells = set()
    count = 0
    for block in blocks:
        kind, box = block.get("type"), block.get("bbox")
        if not box:
            continue
        if kind in {"table", "image", "chart"} and _bbox_overlap_in_first(region, box) >= (0.50 if kind == "table" else 0.60):
            return False
        if kind not in {"text", "paragraph_title"} or not block.get("content") or _bbox_overlap_in_first(box, region) < 0.75:
            continue
        count += 1
        x, y, right, bottom = (a * b for a, b in zip(box, size * 2))
        col = bisect_right(xs, (x + right) / 2) - 1
        row = bisect_right(ys, (y + bottom) / 2) - 1
        if 0 <= col < len(xs) - 1 and 0 <= row < len(ys) - 1 and x >= xs[col] - 2 and right <= xs[col + 1] + 2:
            cells.add((row, col))
    return count >= 5 or (len({col for _, col in cells}) >= 2 and len({row for row, _ in cells}) >= 2)


def _grid_band(blocks, size, horizontal, vertical, *, rectangles):
    """同一组纵轨必须贯穿至少四条横线，避免把不同图区或表区的边线拼在一起。"""
    horizontal = sorted(_continuous_rules(horizontal))
    vertical = list(_continuous_rules(vertical))
    min_height = 4 if rectangles else size[1] * 0.10
    min_width = 4 if rectangles else size[0] * 0.30
    bands = {(top, bottom) for _, top, bottom in vertical if bottom - top >= min_height}
    for top, bottom in sorted(bands):
        tracks = sorted({x for x, y, end in vertical if y <= top + 2 and end >= bottom - 2})
        if len(tracks) < 3:
            continue
        levels = defaultdict(list)
        for y, left, right in horizontal:
            if top - 2 <= y <= bottom + 2 and right - left >= min_width - 2:
                cols = tuple(x for x in tracks if left - 2 <= x <= right + 2)
                if len(cols) >= 3:
                    levels[cols].append(y)
        for xs in levels:
            ys = sorted({y for cols, heights in levels.items() if cols[0] <= xs[0] and cols[-1] >= xs[-1] for y in heights})
            if len(ys) >= 4 and ys[-1] - ys[0] >= min_height and _populated_grid(blocks, size, xs, ys):
                return f"源页 {len(ys) - 1} 行 × {len(xs) - 1} 列网格有独立文字却没有表格容器，区域 {(xs[0], ys[0], xs[-1], ys[-1])} pt"
    return None


def unowned_grid_risk(blocks, size, geometry):
    """分别检查实线网格和描边单元矩形，两者均需格内文字及归属证据。"""
    if geometry is None:
        return None
    horizontal, vertical = [], []
    for line in geometry.drawing_lines:
        x, y, r, b = line.bbox
        if line.orientation == "horizontal":
            horizontal.append(((y + b) / 2, x, r))
        elif line.orientation == "vertical":
            vertical.append(((x + r) / 2, y, b))
    if len(horizontal) >= 4 and len(vertical) >= 3:
        if reason := _grid_band(blocks, size, horizontal, vertical, rectangles=False):
            return reason
    rects = {
        tuple(box)
        for p in geometry.path_infos
        if p.stroke_visible
        for box in p.rectangle_bboxes
        if box[2] - box[0] > 2 and box[3] - box[1] > 2
    }
    if len(rects) >= 6:
        return _grid_band(
            blocks,
            size,
            [(t, x, r) for x, y, r, b in rects for t in (y, b)],
            [(t, y, b) for x, y, r, b in rects for t in (x, r)],
            rectangles=True,
        )
    return None
