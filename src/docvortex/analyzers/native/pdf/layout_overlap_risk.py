"""按角色冲突严重度与频次度量独立顶层框之间的空间争用。"""

from collections import Counter, defaultdict
from itertools import combinations
import math
import re

from .geometry import (
    _bbox_area,
    _bbox_union_many,
    _bbox_axis_overlap_ratio,
    _bbox_overlap_in_first,
    _bbox_overlap_in_smaller,
    _coerce_bbox,
)
from .layout_risk import _block_text, _line_boxes, body_collision_kind

# 各类重叠在空间碰撞域内分别按严重度与频次分级，域内上限保持 60 分。
MAX_OVERLAP_POINTS = 60
MAX_MINOR_OVERLAP_POINTS = 9
_ROLES = {
    "text": "text",
    "paragraph_title": "title",
    "doc_title": "title",
    "image": "image",
    "chart": "image",
    "table": "table",
    "equation": "equation",
}
_WORD = re.compile(r"[^\W\d_]{2,}")
_OVERLAP_WEIGHTS = {
    "equation_text": (18, 8),
    "image_text": (10, 6),
    "title_text": (10, 6),
    "title_title": (6, 2),
    "text_in_text": (8, 5),
}


def _declared_child(child, parent, parent_box):
    """原生注释或结构树已明确挂到同一主体的成员可以与该主体重叠。"""
    if (
        child.get("_native_annotation_parent_bbox") is not None
        and _coerce_bbox(child["_native_annotation_parent_bbox"]) == parent_box
    ):
        return True
    marker = child.get("_pdf_structure") or {}
    parent_id = (parent.get("_pdf_structure") or {}).get("node_id")
    return parent_id is not None and parent_id in (marker.get("visual_parent"), marker.get("inferred_visual_parent"))


def _overlap_strength(first, second):
    """按角色判断两框是否争用版面，返回类型及有效侵入比例。"""
    role, box, block = first
    other_role, other_box, other = second
    coverage = _bbox_overlap_in_smaller(box, other_box)
    if coverage < 0.20:
        return None
    if _declared_child(block, other, other_box) or _declared_child(other, block, box):
        return None
    if role == other_role == "text":
        # 两个有实际段落内容的正文框近乎包含；Tagged PDF 的整段可能只有一个逻辑行框。
        a, b = sorted((_bbox_area(box), _bbox_area(other_box)))
        if coverage >= 0.85 and a >= 0.15 * b and min(len(_block_text(block).strip()), len(_block_text(other).strip())) >= 12:
            if block.get("_tagged_line_boxes") or other.get("_tagged_line_boxes"):
                lines = block.get("_tagged_line_boxes") or _line_boxes(block) or [box]
                others = other.get("_tagged_line_boxes") or _line_boxes(other) or [other_box]
                coverage = min(coverage, max(_bbox_overlap_in_smaller(a, b) for a in lines for b in others))
                if coverage < 0.85:
                    return None
            return "text_in_text", coverage
    elif role == other_role == "title" and coverage >= 0.50:
        if _block_text(block).strip() and _block_text(other).strip():
            lines = block.get("_tagged_line_boxes") or _line_boxes(block) or [box]
            peers = other.get("_tagged_line_boxes") or _line_boxes(other) or [other_box]
            strength = min(coverage, max(_bbox_overlap_in_smaller(a, b) for a in lines for b in peers))
            if strength >= 0.50:
                return "title_title", strength
    elif {role, other_role} == {"image", "table"}:
        # 图表都应有明显部分被侵占且各自延伸到交集外；完整位于表格单元内的图可正常交付。
        if coverage < 0.90 and min(_bbox_overlap_in_first(box, other_box), _bbox_overlap_in_first(other_box, box)) >= 0.10:
            return "image_table", coverage
    elif role == "text" or other_role == "text":
        if other_role == "text":
            box, block, other_box, other = other_box, other, box, block
            other_role = role
        if other_role not in {"title", "image", "equation"}:
            return None
        text = _block_text(block).strip()
        if not text or (other_role == "equation" and not _WORD.search(text)):
            return None
        # 独立正文可以完整排在纯图片底板上，仅凭包含关系不能认定同一文字已进入裁图。
        if other_role == "image" and _bbox_overlap_in_first(box, other_box) >= 0.95 and not _block_text(other).strip():
            return None
        # 段落外框可能包着绕排留白。缺少正文行时不把整段外框当成一行。
        axis = "x" if block.get("angle") in (90, 270) else "y"
        line_share = max(
            (
                _bbox_overlap_in_first(line, target)
                for line in block.get("_tagged_line_boxes") or _line_boxes(block)
                for target in other.get("_tagged_line_boxes") or [other_box]
                if _bbox_axis_overlap_ratio(line, target, axis=axis) >= 0.5
            ),
            default=0.0,
        )
        strength = min(coverage, line_share)
        if strength >= 0.20:
            return f"{other_role}_text", strength
    return None


def _kind_overlap_points(kind: str, strengths: list[float]) -> int:
    """按冲突类型、最强侵入比例与受控频次递增计算单类重叠扣分。"""
    peak = max(strengths)
    count = len(strengths)
    if kind == "image_table":
        raw = 25 if peak >= 0.35 else round(45 * peak)
    else:
        base, step = _OVERLAP_WEIGHTS[kind]
        raw = round(base * peak) + step * min(count - 1, 4)
    return min(MAX_OVERLAP_POINTS, raw)


def overlap_risk(blocks) -> tuple[int, str] | None:
    """汇总整页独立顶层块的角色重叠，跨类型采用 Noisy-OR 合成并返回归因。"""
    regions = []
    for block in blocks:
        role = _ROLES.get(body_collision_kind(block))
        box = _coerce_bbox(block.get("bbox")) if role else None
        if box is None or (role == "image" and min(box[2] - box[0], box[3] - box[1]) >= 0.94):
            continue
        regions.append((role, box, block))
    regions.sort(key=lambda r: r[1][1])
    by_kind: dict[str, list[float]] = defaultdict(list)
    small_equation_text = False
    for i, first in enumerate(regions):
        left, _, right, bottom = first[1]
        for j in range(i + 1, len(regions)):
            second = regions[j]
            x, y, end, _ = second[1]
            if y >= bottom:
                break
            if x >= right or end <= left:
                continue
            if evidence := _overlap_strength(first, second):
                kind, strength = evidence
                by_kind[kind].append(strength)
                if kind == "equation_text" and strength >= 0.90 and len(by_kind[kind]) == 1:
                    child, parent = (first, second) if first[0] == "text" else (second, first)
                    small_equation_text = (
                        len(child[2].get("lines") or ()) == 1
                        and len(_block_text(child[2]).strip()) <= 12
                        and _bbox_area(child[1]) <= 0.10 * _bbox_area(parent[1])
                    )
    if not by_kind:
        return None
    scored: list[tuple[int, str, int, float]] = []
    survived = 1.0
    for kind, strengths in by_kind.items():
        if small_equation_text and len(by_kind) == 1 and len(strengths) == 1:
            pts = round(8 * strengths[0])
        else:
            pts = _kind_overlap_points(kind, strengths)
        if pts <= 0:
            continue
        scored.append((pts, kind, len(strengths), max(strengths)))
        survived *= 1.0 - pts / 100.0
    if not scored:
        return None
    points = max(1, min(MAX_OVERLAP_POINTS, round(100.0 * (1.0 - survived))))
    scored.sort(key=lambda item: (-item[0], item[1]))
    summary = "、".join(f"{kind}×{count}({peak:.0%})" for _, kind, count, peak in scored)
    return points, f"顶层块跨角色重叠：{summary}"


def minor_overlap_points(blocks) -> int:
    """兼容旧调用方，返回整页顶层块角色重叠扣分。"""
    risk = overlap_risk(blocks)
    return risk[0] if risk is not None else 0


def _has_disjoint_edges(edges, local):
    """一条边两端的关联边未覆盖全部局部边时，必有另一条边与它互不相交。"""
    edges = [(a, b) for a, b in edges if a in local and b in local]
    degrees = Counter(vertex for edge in edges for vertex in edge)
    return any(degrees[a] + degrees[b] - 1 < len(edges) for a, b in edges)


def dense_equation_cluster(blocks):
    """同一局部栏带须同时存在两对互不共享成员的公式碰撞和两对公式正文碰撞。"""
    equations = [i for i, block in enumerate(blocks) if block.get("type") == "equation" and not block.get("angle")]
    if len(equations) < 6:
        return None
    upright = {
        i: block["bbox"]
        for i, block in enumerate(blocks)
        if block.get("type") in {"text", "equation"} and not block.get("angle")
    }
    eq = set(equations)
    ee, et = [], []
    for a in equations:
        for b, box in upright.items():
            if b in eq and b <= a:
                continue
            if _bbox_overlap_in_smaller(upright[a], box) >= 0.05:
                (ee if b in eq else et).append((a, b))
    if min(len(ee), len(et)) < 2:
        return None
    for anchor in equations:
        top = upright[anchor][1]
        window = {i for i, box in upright.items() if top <= box[1] and box[3] <= top + 0.26}
        for seed in eq & window:
            left, _, right, _ = upright[seed]
            local = {i for i in window if max(left - upright[i][2], upright[i][0] - right) <= 0.03}
            if len(local & eq) < 6:
                continue
            if _has_disjoint_edges(ee, local) and _has_disjoint_edges(et, local):
                return 30, f"局部公式密集区存在多对独立公式及正文碰撞，区域起点 {top:.3f}"
    return None


def _short_math_peer(block, box):
    """筛出有数学运算或数值证据的短标题和短文本，排除独立编号。"""
    if block.get("type") not in {"paragraph_title", "doc_title", "text"} or box[2] - box[0] > 0.18 or box[3] - box[1] > 0.055:
        return False
    value = _block_text(block).strip()
    if not 0 < len(value) <= 32 or re.fullmatch(r"[\[(]\s*[\dA-Za-z.]+\s*[\])]", value):
        return False
    return (
        not re.search(r"[\u3400-\u9fff]", value)
        and bool(re.search(r"[\d=±<>≤≥≈≠+−×·√∑∫∞∈∩⊆/→∝]", value))
        and all(
            re.fullmatch(r"[A-Z][a-z]", word) or word in {"sin", "cos", "log", "exp", "lim", "max", "min", "ln", "tan", "Pr"}
            for word in re.findall(r"[A-Za-z]{2,}", value)
        )
    )


def fragmented_marginal_equation(blocks):
    """多段数值页眉侵入同一个公式且公式内部另有数学正文，表明页眉识别切碎了推导。"""
    headers = [
        box
        for block in blocks
        if block.get("type") == "header"
        and not block.get("angle")
        and (box := _coerce_bbox(block.get("bbox")))
        and _short_math_peer({**block, "type": "text"}, box)
    ]
    if len(headers) < 2:
        return False
    fragments = [
        box
        for block in blocks
        if block.get("type") == "text"
        and not block.get("angle")
        and (box := _coerce_bbox(block.get("bbox")))
        and _short_math_peer(block, box)
    ]
    return any(
        sum(_bbox_overlap_in_first(header, box) >= 0.2 for header in headers) >= 2
        and any(_bbox_overlap_in_first(fragment, box) >= 0.9 for fragment in fragments)
        for block in blocks
        if block.get("type") == "equation" and not block.get("angle") and (box := _coerce_bbox(block.get("bbox")))
    )


def _display_gap_crosses_gutter(left, right, center_y, body):
    """只在间隙有局部左右两列正文同时支持时，判为跨栏。"""
    for n in range(max(16, math.ceil(100 * (left - 0.003))), min(84, math.floor(100 * (right + 0.003))) + 1):
        x = n / 100
        for a in body:
            if not x - 0.09 <= a[2] <= x + 0.002:
                continue
            for b in body:
                top, end = max(a[1], b[1]), min(a[3], b[3])
                if x - 0.002 <= b[0] <= x + 0.09 and end - top >= 0.026 and top - 0.13 <= center_y <= end + 0.13:
                    return True
    return False


def shattered_display_bands(blocks):
    """查找同栏上下两组横向碎裂的显示公式，其中至少一组含游离数学标题。"""
    titles = {"doc_title", "paragraph_title"}
    if sum(b.get("type") == "equation" for b in blocks) < 4 or not any(b.get("type") in titles for b in blocks):
        return False
    body, peers, components = [], [], []
    for index, block in enumerate(blocks):
        box = _coerce_bbox(block.get("bbox"))
        if not box:
            continue
        if block.get("type") in {"text", "ref_text"} and box[2] - box[0] > 0.16:
            body.append(box)
        if block.get("type") == "equation" or _short_math_peer(block, box):
            peers.append((index, box))
    for (i, a), (j, b) in combinations(peers, 2):
        if blocks[i]["type"] != "equation" and blocks[j]["type"] != "equation":
            continue
        left, right = sorted((a, b), key=lambda box: box[0])
        gap = right[0] - left[2]
        height = min(a[3] - a[1], b[3] - b[1])
        top, end = max(a[1], b[1]), min(a[3], b[3])
        if height <= 0 or end - top < 0.60 * height or not -0.0021 <= gap <= min(0.023, 1.3 * height + 0.005):
            continue
        if _display_gap_crosses_gutter(left[2], right[0], (top + end) / 2, body):
            continue
        joined = {i, j}
        for component in components.copy():
            if component & joined:
                joined.update(component)
                components.remove(component)
        components.append(joined)
    bands = [
        (_bbox_union_many([blocks[i]["bbox"] for i in group]), any(blocks[i]["type"] in titles for i in group))
        for group in components
        if sum(blocks[i]["type"] == "equation" for i in group) >= 2
    ]
    for (a, title_a), (b, title_b) in combinations(sorted(bands, key=lambda item: item[0][1]), 2):
        overlap = min(a[2], b[2]) - max(a[0], b[0])
        if (title_a or title_b) and 0 <= b[1] - a[3] <= 0.28 and overlap >= 0.45 * min(a[2] - a[0], b[2] - b[0]):
            return True
    return False
