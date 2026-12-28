"""为原生样式内核准备快照索引或当前字符值，统一物化样式行。"""

from functools import lru_cache

from ....._compute_backend import get_native
from . import detection
from . import types


@lru_cache(maxsize=4096)
def _snapshot_text_properties(text):
    """每个 Unicode 文本值只计算一次宿主解释器的匹配、可见和项目符号属性。"""
    fragment = detection._normalize_match_fragment(text)
    return (
        fragment,
        text.isprintable() and not text.isspace(),
        text.isspace(),
        bool(fragment) and all(char in types._PDF_LIST_MARKER_CHARS for char in fragment),
    )


def _snapshot_font_bold(name, flags, weight):
    """复用原正则和字体判断，字体大小不同但名称/flags/字重相同的字符共享结果。"""
    name = detection._PDF_FONT_SUBSET_PREFIX_RE.sub("", name)
    return "bold" in detection._font_styles_from_metadata(name, flags, weight if weight > 0 else None)


def _drawing_records(drawings):
    """仅将有效水平线的框与线宽传入样式内核。"""
    records = []
    for drawing in drawings:
        if getattr(drawing, "orientation", None) != "horizontal":
            continue
        box = detection._coerce_bbox(drawing.bbox)
        if box is not None:
            records.append((box, drawing.width))
    return records


def _style_thresholds():
    """快照和当前行使用相同的装饰线阈值。"""
    return (
        types.TEXT_DECORATION_MIN_LENGTH_HEIGHT_RATIO,
        types.UNDERLINE_BOTTOM_TOLERANCE_HEIGHT_RATIO,
        types.STRIKETHROUGH_CENTER_TOLERANCE_HEIGHT_RATIO,
        types.TEXT_DECORATION_MAX_WIDTH_HEIGHT_RATIO,
        types.TEXT_DECORATION_MIN_TEXT_COVERAGE_RATIO,
        types.TEXT_DECORATION_ENDPOINT_TOLERANCE_HEIGHT_RATIO,
        types.UNDERLINE_FRACTION_MAX_GAP_HEIGHT_RATIO,
        types.UNDERLINE_FRACTION_MIN_LOWER_LINE_COVERAGE,
    )


def detect_owned_style_lines(owner, lines, drawings, identities):
    """仅在全部成员仍可按快照定位时借用原生坐标，修复过的行改用当前字符。"""
    if owner is None or identities is None:
        return None
    rows = []
    for line in lines:
        if line.angle % 360:
            continue
        members = [identities.get(id(char)) for char in line.chars]
        if getattr(line, "interior_scripts", ()) or any(index is None for index in members):
            return None
        rows.append((line.bbox, line.source_index, members))
    result = owner.detect_style_lines(
        rows,
        _drawing_records(drawings),
        _snapshot_text_properties,
        _snapshot_font_bold,
        _style_thresholds(),
        types.PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT,
    )
    return _style_payload(result)


def detect_current_style_lines(lines, drawings):
    """已物化的行沿用当前字体与字符顺序，样式判断仍全部在 Rust 完成。"""
    rows = []
    for line in lines:
        if getattr(line, "angle", 0) % 360:
            continue
        box = detection._coerce_bbox(line.bbox)
        if box is None:
            continue
        row = [
            (
                detection._coerce_bbox(char.get("bbox")),
                detection._coerce_bbox(char.get("tight_bbox")),
                _snapshot_text_properties(str(char.get("char") or "")),
                "bold" in detection._char_font_styles(char),
            )
            for char in detection._ordered_line_chars(line)
        ]
        rows.append((box, getattr(line, "source_index", 0), row))
    result = get_native().inline_style_lines(
        rows, _drawing_records(drawings), _style_thresholds(), types.PDF_BOLD_MIN_COMPARABLE_CHAR_COUNT
    )
    return _style_payload(result)


def _style_payload(result):
    """将原生样式位和区间还原为公开行对象。"""
    if result is None:
        raise ValueError("native inline style geometry exceeds supported range")
    styles = {
        mask: tuple(style for bit, style in ((1, "bold"), (2, "underline"), (4, "strikethrough")) if mask & bit)
        for mask in range(8)
    }
    return [
        types.PDFTextStyleLine(
            tuple(box),
            text,
            tuple(types.PDFTextStyleRange(start, end, styles[mask]) for start, end, mask in ranges),
            source,
        )
        for box, text, ranges, source in result
    ]
