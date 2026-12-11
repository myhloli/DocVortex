"""在 PDFium 原始字符位置上修复映射错误行的文字。"""

from collections.abc import Collection, Iterator, Mapping
from difflib import SequenceMatcher

from ....document.pdf import Char, PDFPageTextGeometry
from ....schema import BBox
from ..contracts import UnicodeErrorLineCandidate, UnicodeErrorLineRepairer
from .geometry import _bbox_union_many, _clip_bbox, _coerce_bbox
from .models import _LineItem
from .native_text import _native_sentence_terminal


def _is_visible_char(char: Char, errors: set[int], tight_bboxes: Mapping[int, BBox]) -> bool:
    """将有墨迹的映射错误字形视为可见，即使解码结果为空白。"""
    idx = char["char_idx"]
    return bool(char["char"].strip()) or (idx in errors and _coerce_bbox(tight_bboxes.get(idx)) is not None)


def _visible_line_bbox(line: _LineItem, visible: list[Char], page_size: tuple[float, float]) -> BBox | None:
    """沿阅读方向排除首尾空白，在垂直方向保留行高，以免裁掉细小符号。"""
    boxes = [box for char in visible if (box := _coerce_bbox(char.get("bbox"))) is not None]
    if not boxes:
        return _clip_bbox(_coerce_bbox(line.ink_bbox) or _coerce_bbox(line.bbox), page_size)
    x0, y0, x1, y1 = _bbox_union_many(boxes)
    if line.angle % 180 == 0:
        y0, y1 = min(y0, line.bbox[1]), max(y1, line.bbox[3])
    else:
        x0, x1 = min(x0, line.bbox[0]), max(x1, line.bbox[2])
    return _clip_bbox((x0, y0, x1, y1), page_size)


def _patched_chars(old: list[Char], text: str, errors: set[int], tight_bboxes: Mapping[int, BBox]) -> Iterator[Char]:
    """把转录差异分配到原字形，仅复制文字发生变化的字符。"""
    patched = [c["char"] for c in old]
    prefix, suffix = 0, len(old)
    t_start, t_end = 0, len(text)
    while prefix < suffix and patched[prefix] and text.startswith(patched[prefix], t_start):
        t_start += len(patched[prefix])
        prefix += 1
    while suffix > prefix and patched[suffix - 1] and text.endswith(patched[suffix - 1], t_start, t_end):
        suffix -= 1
        t_end -= len(patched[suffix])
    middle, text = patched[prefix:suffix], text[t_start:t_end]
    if all(len(value) == 1 for value in middle):
        opcodes = SequenceMatcher(None, "".join(middle), text, autojunk=False).get_opcodes()
    else:
        opcodes = [("replace", 0, len(middle), 0, len(text))]
    for tag, start, end, new_start, new_end in opcodes:
        if tag == "equal":
            continue
        start, end = prefix + start, prefix + end
        new_sub = text[new_start:new_end]
        if tag == "insert":
            if start:
                patched[start - 1] += new_sub
            else:
                patched[0] = new_sub + patched[0]
        else:
            slots = range(start, end)
            patched[start:end] = [""] * len(slots)
            if tag == "replace":
                targets = [i for i in slots if _is_visible_char(old[i], errors, tight_bboxes)] or slots
                for offset, slot in enumerate(targets):
                    # 末字形接收剩余转录，较短转录的多余字形保留空串。
                    patched[slot] = new_sub[offset:] if offset == len(targets) - 1 else new_sub[offset : offset + 1]
    for char, value in zip(old, patched, strict=True):
        if char["char"] != value:
            yield {**char, "char": value}


def repair_unicode_error_lines(
    lines: list[_LineItem],
    chars: list[Char],
    geometry: PDFPageTextGeometry,
    page_index: int,
    page_size: tuple[float, float],
    errors: Collection[int],
    candidate_ids: Iterator[int],
    repairer: UnicodeErrorLineRepairer,
) -> PDFPageTextGeometry | None:
    """按页提交有可见错字的行，保留原字流顺序和所有几何索引。"""
    errors = set(errors)
    targets = []
    for line in lines:
        if not any(c["char_idx"] in errors and _is_visible_char(c, errors, geometry.tight_bboxes) for c in line.chars):
            continue
        visible = [i for i, c in enumerate(line.chars) if _is_visible_char(c, errors, geometry.tight_bboxes)]
        box = _visible_line_bbox(line, [line.chars[i] for i in visible], page_size)
        if box is not None:
            candidate = UnicodeErrorLineCandidate(next(candidate_ids), page_index, box, line.angle, line.text)
            targets.append((candidate, line, line.chars[visible[0] : visible[-1] + 1]))
    if not targets:
        return None
    repaired = repairer([candidate for candidate, _, _ in targets])
    if not isinstance(repaired, Mapping) or not repaired:
        return None

    patched_by_idx = {}
    for candidate, line, old in targets:
        value = repaired.get(candidate.candidate_id)
        if not isinstance(value, str):
            continue
        text = " ".join(value.splitlines()).strip()
        if not text or text == line.text.strip():
            continue
        patched_by_idx.update((c["char_idx"], c) for c in _patched_chars(old, text, errors, geometry.tight_bboxes))
        line.chars = [patched_by_idx.get(c["char_idx"], c) for c in line.chars]
        line.text = text
        line._marker_features = None
        line.__post_init__()
        line.paragraph_terminal = _native_sentence_terminal(line)
    if not patched_by_idx:
        return None
    updated_chars = [patched_by_idx.get(c["char_idx"], c) for c in chars]
    return PDFPageTextGeometry(updated_chars, geometry.tight_bboxes, geometry.origins, geometry.loose_bboxes)
