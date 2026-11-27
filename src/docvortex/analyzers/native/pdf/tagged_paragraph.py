"""用单个结构文本片段的字形证据核对物理栏、行和段界。"""

from dataclasses import dataclass
from itertools import pairwise
import re
from statistics import median

from .geometry import _bbox_union_many
from .inline.detection import _font_styles_from_metadata

_ITEM = re.compile(r"^\s*(?:([•▪◦●‣])|\((\d{1,4})\)|(\d{1,4})([.)])(?![.\d]))")
_HEADING = re.compile(r"^(?:Chapter\s+\d+\b|\d+(?:\.\d+)+\s+\S)", re.I)
_LEADER = re.compile(r"(?:\.{4,}|…{2,}|·{4,})\s*\d+\s*$")


def item_start(text):
    """返回有实词的行首项目类型和编号，以便核对同栏连续编号。"""
    match = _ITEM.match(text)
    if not match or sum(c.isalpha() for c in text) < 4:
        return None
    if match[1]:
        return "bullet", 0
    return ("()" if match[2] else match[4]), int(match[2] or match[3])


def stacked_items(rows):
    """在同一左缘核对上下项目，编号还须采用同一格式且递增一项。"""
    previous = []
    for x, y, em, text in rows:
        if not (item := item_start(text)):
            continue
        kind, number = item
        if any(
            k == kind and (kind == "bullet" or number == n + 1) and abs(x - left) <= 0.6 * em and y - top >= 0.75 * em
            for left, top, k, n in previous
        ):
            return True
        previous.append((x, y, kind, number))
    return False


@dataclass(frozen=True, slots=True)
class PhysicalLine:
    """保存真实墨迹框、基线及整行样式，不把字间样式切换当成换行。"""

    box: tuple
    baseline: float
    em: float
    text: str
    bold: bool


def _physical_line(chars):
    """合并同一基线上的字符，用变换后的字形高度和实际字重估计整行样式。"""
    boxes, sizes, baselines, letters = [], [], [], []
    bold = 0
    regular_letters = 0
    last_right = None
    for char in chars:
        if not char["char"].strip():
            if letters and letters[-1] != " ":
                letters.append(" ")
            continue
        box = char.get("tight_bbox") or char["bbox"]
        loose = char.get("loose_bbox") or char["bbox"]
        em = loose[3] - loose[1]
        if last_right is not None and loose[0] - last_right > 0.18 * em and letters[-1] != " ":
            letters.append(" ")
        letters.append(char["char"])
        last_right = loose[2]
        boxes.append(box)
        sizes.append(em)
        baselines.append((char.get("origin") or loose[2:])[1])
        font = char.get("font") or {}
        is_bold = "bold" in _font_styles_from_metadata(font.get("name") or "", font.get("flags") or 0, font.get("weight"))
        bold += is_bold
        regular_letters += not is_bold and char["char"].isalpha()
    return PhysicalLine(
        _bbox_union_many(boxes),
        median(baselines),
        median(sizes),
        "".join(letters).strip(),
        bold >= 0.85 * len(boxes) and regular_letters < 4,
    )


def physical_lines(members):
    """按所属字流的基线、回行与横向间隙拆出物理行；跳到下一栏时不连接两个栏端。"""
    lines, chars = [], []
    last_left = last_right = baseline = line_em = 0
    for obj in members:
        for char in obj.chars:
            if not char.get("char", "").strip():
                if chars and char.get("char") == " ":
                    chars.append(char)
                continue
            box = char.get("loose_bbox") or char.get("bbox")
            if not box or box[3] <= box[1]:
                continue
            em = box[3] - box[1]
            y = (char.get("origin") or box[2:])[1]
            # 邻接的小号上下标仍属宿主行，不能用其字重或偏移制造独立标题。
            script = em < 0.85 * line_em and abs(y - baseline) <= 0.65 * line_em
            if chars and (
                (not script and abs(y - baseline) > 0.45 * em)
                or box[0] < last_left - 0.5 * em
                or box[0] - last_right > 1.5 * em
            ):
                lines.append(_physical_line(chars))
                chars = []
            if not chars:
                baseline, line_em = y, em
            chars.append(char)
            last_left, last_right = box[0], box[2]
    if chars:
        lines.append(_physical_line(chars))
    return lines


def _column_lanes(lines):
    """用横向墨迹投影中的连续空白分栏；各栏独立按基线排列。"""
    lanes = []
    right = float("-inf")
    for line in sorted(lines, key=lambda row: row.box[0]):
        if line.box[0] >= right:
            lanes.append([])
            right = line.box[2]
        lanes[-1].append(line)
        right = max(right, line.box[2])
    return [sorted(lane, key=lambda row: row.baseline) for lane in lanes]


def _lane_collapse(lines, page_height):
    """要求同栏有独立项目、目录、标题或至少两处可定位的正文段界。"""
    if stacked_items((r.box[0], r.baseline, r.em, r.text) for r in lines):
        return "stacked_list_items"
    if sum(bool(_LEADER.search(r.text)) for r in lines) >= 3:
        return "toc_dot_leaders"
    if len(lines) < 4:
        return None
    em = median(r.em for r in lines)
    steps = [b.baseline - a.baseline for a, b in pairwise(lines) if b.baseline - a.baseline > 0.5 * em]
    if not steps:
        return None
    step = median(steps)
    body = [not r.bold and r.em < 1.15 * em and sum(c.isalpha() for c in r.text) >= 4 for r in lines]
    if sum(body) >= 3:
        for i, (row, following) in enumerate(pairwise(lines)):
            if not body[i + 1] or not any(c.isalpha() for c in row.text) or following.baseline - row.baseline < 0.75 * em:
                continue
            styled = row.bold or row.em >= 1.15 * em
            if styled or (_HEADING.match(row.text) and following.baseline - row.baseline >= 1.25 * step):
                return "standalone_heading"
    if len(lines) < 6 or lines[-1].box[3] - lines[0].box[1] < 0.25 * page_height:
        return None
    left = min(r.box[0] for r in lines)
    width = max(r.box[2] for r in lines) - left
    breaks = 0
    for i, (a, b) in enumerate(pairwise(lines)):
        if not (body[i] and body[i + 1]):
            continue
        gap = b.baseline - a.baseline
        start = b.text[:1]
        new_start = start.isupper() or start.isdigit() or "\u3400" <= start <= "\u9fff" or b.box[0] - left >= 0.6 * em
        if gap >= 1.65 * step or (
            a.box[2] - a.box[0] <= 0.78 * width
            and a.text.endswith((".", "。", "!", "！", "?", "？"))
            and (new_start or gap >= 1.25 * step)
        ):
            breaks += 1
    return "repeated_paragraph_gaps" if breaks >= 2 else None


def collapse_reason(lines, page_height):
    """逐栏返回第一项已证实的结构丢失原因。"""
    for lane in _column_lanes(lines):
        if reason := _lane_collapse(lane, page_height):
            return reason
    return None
