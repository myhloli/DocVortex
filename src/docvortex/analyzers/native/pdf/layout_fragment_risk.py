"""用局部行框和独立块的成员关系识别连续段落、程序或整式的碎裂。"""

from __future__ import annotations

from bisect import bisect_left, bisect_right
import re
from statistics import median
from typing import NamedTuple
from unicodedata import category, normalize

from ....content.spans import inline_span_plain_text
from .geometry import _bbox_axis_overlap_ratio, _bbox_overlap_in_first, _bbox_union, _coerce_bbox
from .layout_risk import _block_text, body_collision_kind
from .layout_program_risk import _STATEMENT

_LIST_START = re.compile(r"^(?:[•▪◦◆—]|\(?[0-9一二三四五六七八九十]+[.)）、]|\[\d+\]|第.{1,5}条)")
_WORD = re.compile(r"[^\W\d_]+")
_DISPLAY = re.compile(r"[∑∫∂√=±×÷∇]|\b(?:cos|sin|tan|log)\b")


def _continued_runs(rows, *, program):
    """在同一栏内连接物理行距与栏缘相符的独立块，终止于句尾、项目符或明显留白。"""
    rows.sort(key=lambda item: item[0][1])
    tops = [box[1] for box, _ in rows]
    lengths = [1] * len(rows)
    origins = [box for box, _ in rows]
    for i, (box, text) in enumerate(rows):
        height = box[3] - box[1]
        if not program and text.endswith((".", "。", "！", "？", "?", "!", ":", "：", "；", ";")):
            continue
        stop = bisect_right(tops, box[3] + 0.85 * height, lo=i + 1)
        for j in range(i + 1, stop):
            following, content = rows[j]
            if following[1] < box[3] - 0.30 * height or abs(following[0] - box[0]) > (0.026 if program else 0.012):
                continue
            if not 0.65 * height <= following[3] - following[1] <= 1.55 * height:
                continue
            if not program and (abs(following[2] - box[2]) > 0.028 or content[:1].isupper()):
                continue
            if lengths[i] + 1 > lengths[j]:
                lengths[j] = lengths[i] + 1
                origins[j] = origins[i]
            if lengths[j] >= (4 if program else 5):
                return lengths[j], _bbox_union(origins[j], following)
    return None


def _interlocking_equations(boxes):
    """同一基线的至少三个相连裁片存在重叠成员时，确认整式被重复裁切与横向拆断。"""
    items = sorted(boxes, key=lambda r: r[1])
    tops = [r[1] for r in items]
    for i, anchor in enumerate(items):
        stop = bisect_left(tops, anchor[3], lo=i + 1)
        for other in items[i + 1 : stop]:
            small, large = sorted((anchor, other), key=lambda r: (r[2] - r[0]) * (r[3] - r[1]))
            if _bbox_overlap_in_first(small, large) < 0.55:
                continue
            union = _bbox_union(anchor, other)
            # 独立的竖排公式与上下对齐公式没有这条横向相连的第三片。
            for piece in items:
                if piece == anchor or piece == other or _bbox_axis_overlap_ratio(piece, union, axis="y") < 0.55:
                    continue
                if max(union[0] - piece[2], piece[0] - union[2]) > min(0.018, 0.65 * (union[3] - union[1])):
                    continue
                if min(piece[0], union[0]) < union[0] - 0.012 or max(piece[2], union[2]) > union[2] + 0.012:
                    return _bbox_union(union, piece)
    return None


def _detached_entries(blocks):
    """当一片长正文吞并多个独立条目、左侧标签仍逐行悬空时，要求两侧印刷基线对齐。"""
    labels = []
    bodies = []
    for b in blocks:
        if b.get("angle") or not (box := _coerce_bbox(b.get("bbox"))):
            continue
        if b.get("type") == "text" and box[3] - box[1] > 0.22 and len(b.get("lines", ())) >= 10:
            bodies.append((box, [r["bbox"] for r in b["lines"] if r.get("bbox")]))
        if b.get("type") not in {"text", "header", "paragraph_title"} or box[2] - box[0] > 0.18:
            continue
        value = b.get("content")
        text = inline_span_plain_text(value) if isinstance(value, list) else value
        if isinstance(text, str) and re.fullmatch(r"\[[\w.:/-]{1,20}\]", text.strip()):
            labels.append(box)
    for box, lines in bodies:
        aligned = [
            label
            for label in labels
            if 0 <= box[0] - label[2] < 0.05
            and box[1] - 0.005 <= label[1] <= box[3]
            and any(abs(label[1] - line[1]) < 0.006 for line in lines)
        ]
        if len(aligned) >= 5 and max(b[1] for b in aligned) - min(b[1] for b in aligned) > 0.15:
            return box
    return None


def fragmented_region(blocks):
    """限定在同一可定位区域，验出整段分行、程序语句分散以及公式的横向或二维碎片。"""
    prose, program, math = [], [], []
    gaps, comments, denominators = [], [], []
    equations = [box for b in blocks if b.get("type") == "equation" and (box := _coerce_bbox(b.get("bbox")))]
    if len(equations) >= 3 and (region := _interlocking_equations(equations)):
        return "formula_ownership", f"同一展示式的重叠裁片还与第三片横向相接，区域 {region}"
    if len(blocks) >= 6 and (entries := _detached_entries(blocks)):
        return "fragmented_text", f"多个条目标识独立而对应各项正文被合成一个跨行长框，区域 {entries}"
    if len(equations) >= 4:
        wide = [b for b in equations if b[2] - b[0] > 0.74 and min(b[0], 1 - b[2]) < 0.035]
        for ref in wide:
            strips = [b for b in wide if abs(ref[0] - b[0]) < 0.012 and abs(ref[2] - b[2]) < 0.012]
            if len(strips) < 4:
                continue
            damaged = set()
            for block in blocks:
                if block.get("type") != "text":
                    continue
                for line in block.get("lines") or ():
                    if not (rect := _coerce_bbox(line.get("bbox"))) or rect[2] - rect[0] < 0.35:
                        continue
                    damaged.update(eq for eq in strips if _bbox_overlap_in_first(rect, eq) > 0.55)
            if len(damaged) >= 2:
                return (
                    "formula_ownership",
                    f"同一页边重复的宽公式裁片横穿多条正文，区域 {_bbox_union(min(damaged), max(damaged))}",
                )
    for b in blocks:
        if b.get("type") not in {"text", "paragraph_title", "doc_title"} or b.get("angle"):
            continue
        box = _coerce_bbox(b.get("bbox"))
        if not box:
            continue
        content = b.get("content")
        text = (inline_span_plain_text(content) if isinstance(content, list) else content or "").strip()
        lines = b.get("lines") or ()
        if len(equations) >= 3 and len(lines) >= 3 and _DISPLAY.search(text):
            inside = [eq for eq in equations if _bbox_overlap_in_first(eq, box) >= 0.80]
            for eq in inside:
                peers = [other for other in inside if _bbox_axis_overlap_ratio(eq, other, axis="y") >= 0.65]
                peers.sort()
                if len(peers) >= 3 and all(left[2] <= right[0] for left, right in zip(peers, peers[1:])):
                    return (
                        "formula_ownership",
                        f"同条展示式横向分成 {len(peers)} 个裁片，另有带运算符的多行文本穿过，区域 {box}",
                    )
        if b["type"] == "text" and len(lines) == 2 and len(text) >= 30:
            first, last = (_coerce_bbox(line.get("bbox")) for line in lines)
            if first and last and _bbox_axis_overlap_ratio(first, last, axis="x") > 0.80:
                height = first[3] - first[1]
                if 0.65 * height < last[1] - first[3] < 1.6 * height:
                    gaps.append((box, first[3], last[1]))
        if len(lines) != 1 or not 0.003 < box[3] - box[1] < 0.065:
            continue
        if text.startswith("//"):
            comments.append(box)
        if len(text) <= 180 and text.endswith((";", "{", "}")) and _STATEMENT.search(text):
            program.append((box, text))
        if b["type"] == "text" and len(text) >= 15 and not _LIST_START.match(text) and box[2] - box[0] >= 0.095:
            if len(_WORD.findall(text)) >= 4 or sum("\u3400" <= c <= "\u9fff" for c in text) >= 10:
                prose.append((box, text))
        term = re.fullmatch(r"\d*([A-Za-zα-ωΑ-Ω])\d+", text)
        if term and isinstance(content, list):
            styled = any(style in {"subscript", "superscript"} for span in content for style in span.get("styles", ()))
            math.append((box, term[1], styled))
        elif text.isdecimal() and len(text) <= 4:
            denominators.append(box)
    # 两段同栏正文均发生跨行认领，要求缺口内确有另一个从属的单行块。
    split = []
    for box, top, bottom in gaps:
        if any(
            abs(line[0] - box[0]) < 0.012
            and _bbox_axis_overlap_ratio(box, line, axis="x") > 0.8
            and top <= (line[1] + line[3]) / 2 <= bottom
            for line, _ in prose
        ):
            if any(abs(old[0] - box[0]) < 0.012 and abs(old[1] - box[1]) < 0.18 for old in split):
                return "fragmented_text", f"同栏多段的中间行被独立框切出，段框反复跨过缺失行，区域 {box}"
            split.append(box)
    if len(comments) >= 3:
        pairs = [
            box
            for box, _ in program
            if any(box[2] <= c[0] <= box[2] + 0.28 and _bbox_axis_overlap_ratio(box, c, axis="y") >= 0.7 for c in comments)
        ]
        for i, box in enumerate(pairs):
            if sum(abs(box[0] - other[0]) <= 0.02 and abs(box[1] - other[1]) < 0.12 for other in pairs[i:]) >= 3:
                return "fragmented_text", f"相邻程序行的语句和同行注释反复落入独立块，区域 {box}"
    for rows, is_program in ((program, True), (prose, False)):
        if len(rows) >= 4 and (result := _continued_runs(rows, program=is_program)):
            count, box = result
            unit = "程序语句" if is_program else "连续正文"
            return "fragmented_text", f"同栏{unit}逐行落入 {count} 个独立块，区域 {box}"
    # 同一分子至少三个同变量项、实测上下标，加上其下独立居中的分母，排除普通多列数值行。
    if len(math) >= 3 and denominators:
        for base, variable, styled in math:
            if not styled:
                continue
            peers = sorted(
                box for box, symbol, _ in math if symbol == variable and _bbox_axis_overlap_ratio(box, base, axis="y") > 0.65
            )
            if len(peers) < 3 or any(not 0 <= b[0] - a[2] <= 0.06 for a, b in zip(peers, peers[1:])):
                continue
            row = _bbox_union(peers[0], peers[-1])
            mid = (row[0] + row[2]) / 2
            if any(
                0 <= box[1] - row[3] <= 0.8 * (row[3] - row[1]) and abs((box[0] + box[2]) / 2 - mid) < 0.13 * (row[2] - row[0])
                for box in denominators
            ):
                return "formula_ownership", f"分子的 {len(peers)} 个同变量项和居中分母各自散成文本，区域 {row}"
    return None


_MATH_SIGN = re.compile(r"[=±×÷∑∫∂√∞∝≈≤≥∈⊂∪∩→←α-ωΑ-Ω∇∆\uf8eb-\uf8fe]|(?<=[A-Za-z0-9])\s*[/^]\s*(?=[A-Za-z0-9.])")
_DELIMITER = re.compile(r"[\[\]{}()]+")
_MATH_ATOM = re.compile(r"(?:(?:[A-Za-zΑ-Ωα-ω]\d+){1,3}|[A-Za-zΑ-Ωα-ω]{1,3}|\d+(?:\.\d+)?)(?:[/^=][A-Za-zΑ-Ωα-ω0-9.]+)?")


class _MathShard(NamedTuple):
    """保留候选在交付顺序及物理页上的位置和数学证据。"""

    index: int
    box: tuple
    kind: str
    text: str
    sign: bool
    atom: bool


def _short_math_symbol(text):
    """识别由单个数学符号、修饰符或其短字形组合组成的独立片段。"""
    glyphs = "".join(text.split())
    return 0 < len(glyphs) <= 2 and any(category(c) in {"Sm", "Sk"} for c in glyphs)


def _shard_cluster_reason(shards):
    """在互相邻接的短块内寻找数学证据和错序、分式基线或标题误标。"""
    if len(shards) < 5 or sum(s.kind != "equation" for s in shards) < 4:
        return None
    strong = sum(s.sign for s in shards)
    if strong < 2:
        return None
    # 重复、分离的左右栏缘和解释性文字是词汇表的证据；数字或算式列不作释义。
    prose = [s for s in shards if sum(c.isalpha() for c in s.text) >= 7 and not s.sign]
    if len(prose) >= 3 and sum(abs(s.box[0] - prose[0].box[0]) < 0.008 for s in prose) >= 0.8 * len(prose):
        aligned = [s for s in shards if s.box[2] < prose[0].box[0] and any(abs(s.box[1] - p.box[1]) <= 0.025 for p in prose)]
        if len(aligned) >= 3 and max(s.box[0] for s in aligned) - min(s.box[0] for s in aligned) < 0.012:
            return None
    pairs = 0
    atoms = set()
    for i, (index, box, _, _, sign, atom) in enumerate(shards):
        for j in range(i + 1, len(shards)):
            other_index, other, _, _, other_sign, other_atom = shards[j]
            if other[1] > box[3] + 0.025:
                break
            if not (sign or atom) or not (other_sign or other_atom):
                continue
            xgap = max(other[0] - box[2], box[0] - other[2])
            if xgap > 0.15:
                continue
            stacked = _bbox_axis_overlap_ratio(box, other, axis="x") >= 0.4 and other[1] >= box[3] - 0.003
            if stacked:
                if atom:
                    atoms.add(i)
                if other_atom:
                    atoms.add(j)
            if _bbox_axis_overlap_ratio(box, other, axis="y") >= 0.35 or (stacked and index > other_index):
                pairs += 1
    if strong < 3 and len(atoms) < 3:
        return None
    title = any(
        kind == "paragraph_title"
        and (i in atoms or _DELIMITER.fullmatch(t) or (len(t) <= 3 and sign and not any(c.isalpha() for c in t)))
        for i, (_, _, kind, t, sign, _) in enumerate(shards)
    )
    local = [s for s in shards if s.kind != "equation"]
    dense = (
        len(local) >= 8
        and strong >= 4
        and max(s.box[3] for s in local) - local[0].box[1] <= 0.25
        and median(len(s.text) for s in local) <= 14
    )
    if pairs >= 2 or title or dense:
        return f"相邻 {len(shards)} 个短块含 {strong} 个数学符号或上下标块，公式基线碎裂，起始区域 {shards[0].box}"
    return None


def shattered_math_risk(blocks):
    """在容器外按横向邻接和垂直距离连接数学碎片，干净的独立展示式不计分。"""
    if len(blocks) < 5:
        return None
    owners = [b["bbox"] for b in blocks if b.get("type") in {"table", "image", "chart", "code"} and b.get("bbox")]
    shards = []
    for index, block in enumerate(blocks):
        kind = body_collision_kind(block)
        if kind not in {"text", "paragraph_title", "equation"} or block.get("angle") or len(block.get("lines") or ()) > 2:
            continue
        box = _coerce_bbox(block.get("bbox"))
        if not box or box[2] - box[0] > 0.50 or box[3] - box[1] > 0.08:
            continue
        text = _block_text(block).strip()
        if not 0 < len(text) <= 45 or any(_bbox_overlap_in_first(box, owner) >= 0.85 for owner in owners):
            continue
        spans = block.get("content")
        styled = isinstance(spans, list) and any(
            set(s.get("styles") or ()) & {"subscript", "superscript"} for s in spans if isinstance(s, dict)
        )
        normalized = normalize("NFKC", text)
        sign = bool(_MATH_SIGN.search(normalized) or _DELIMITER.fullmatch(text) or styled or _short_math_symbol(text))
        atom = len(text) <= 12 and bool(_MATH_ATOM.fullmatch("".join(normalized.split())))
        shards.append(_MathShard(index, box, kind, text, sign, atom))
    if sum(s.sign for s in shards) < 2:
        return None
    shards.sort(key=lambda s: s.box[1])
    # 按高度扫描，仅与当前仍可能连接的分组建立邻接关系。
    groups = []
    for shard in shards:
        box = shard.box
        connected = [
            group
            for group in groups
            if any(
                box[1] - prev.box[3] <= 0.035 and max(box[0] - prev.box[2], prev.box[0] - box[2]) <= 0.15
                for prev in reversed(group)
                if prev.box[1] >= box[1] - 0.115
            )
        ]
        if not connected:
            groups.append([shard])
        else:
            group = connected[0]
            for other in connected[1:]:
                groups.remove(other)
                group.extend(other)
            group.append(shard)
    for group in groups:
        group.sort(key=lambda s: s.box[1])
        if reason := _shard_cluster_reason(group):
            return reason
    return None
