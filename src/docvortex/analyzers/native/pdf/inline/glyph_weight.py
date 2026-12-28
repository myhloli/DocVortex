"""仅在字重缺失时，以同页同字符的原生字形像素补充粗体证据。"""

from collections import defaultdict
from dataclasses import replace
import math
import statistics

from ....._compute_backend import get_native

from .detection import (
    _font_styles_from_metadata,
    _pdf_font_metadata,
    detect_pdf_text_style_lines,
)


def _batch_glyph_masks(image, groups, fonts, scale):
    """单页一次传输灰度缓冲，保留字体、字符和样本的原有插入顺序。"""
    native = get_native()
    queries = [(font, text, box) for font in fonts for text, boxes in groups[font].items() for box in boxes]
    bounds = [
        tuple(math.floor(v * scale) if i < 2 else math.ceil(v * scale) for i, v in enumerate(box)) for _, _, box in queries
    ]
    if any(abs(v) > 1_000_000_000 for box in bounds for v in box) or any(box[0] > box[2] or box[1] > box[3] for box in bounds):
        raise ValueError("glyph coordinates exceed native bitmap bounds")
    values = native.glyph_masks(image.tobytes(), image.width, image.height, bounds)
    samples = defaultdict(list)
    for (font, text, _), value in zip(queries, values):
        if value is not None:
            bits, aspect = value
            samples[font, text].append((int.from_bytes(bits, "little"), aspect))
    return samples


def _glyph_font_groups(lines, geometry):
    """还原 Rust 按首次出现顺序返回的字体、计数和字母样本。"""
    groups, counts = {}, {}
    for font, count, letters in get_native().glyph_font_groups(
        lines, geometry.tight_bboxes, _pdf_font_metadata, _font_styles_from_metadata
    ):
        counts[font] = count
        groups[font] = dict(letters)
    return groups, counts


def glyph_weight_style_lines(lines, geometry, render):
    """仅对有足量同字对照的缺失字重字体渲染采样，证据不足保留原样。"""
    groups, counts = _glyph_font_groups(lines, geometry)
    eligible = [font for font in groups if counts[font] >= 20 and len(groups[font]) >= 8]
    if render is None or len(eligible) < 2:
        return []
    reference = max(eligible, key=lambda font: counts[font])
    candidates = [
        font
        for font in eligible
        if font != reference and font[2] is None and len(groups[font].keys() & groups[reference].keys()) >= 8
    ]
    if not candidates:
        return []
    rendered = render()
    image = rendered.pil_image.convert("L")
    try:
        batch = _batch_glyph_masks(image, groups, [reference, *candidates], rendered.scale)
        masks = {}
        for font in [reference, *candidates]:
            masks[font] = {}
            for text, boxes in groups[font].items():
                samples = batch[font, text]
                if samples:
                    masks[font][text] = sorted(samples, key=lambda value: value[0].bit_count())[len(samples) // 2]
        bold_fonts = set()
        for font in candidates:
            ratios = []
            for text in masks[font].keys() & masks[reference].keys():
                target, target_aspect = masks[font][text]
                normal, normal_aspect = masks[reference][text]
                if (
                    not 0.75 <= target_aspect / normal_aspect <= 1.33
                    or (target & normal).bit_count() / (target | normal).bit_count() < 0.4
                ):
                    continue
                ratios.append(target.bit_count() / normal.bit_count())
            if (
                len(ratios) >= 8
                and statistics.median(ratios) >= 1.4
                and sum(ratio >= 1.3 for ratio in ratios) / len(ratios) >= 0.75
            ):
                bold_fonts.add(font)
    finally:
        image.close()
        rendered.pil_image.close()
    if not bold_fonts:
        return []
    patched = []
    for line_index, positions in get_native().glyph_bold_indices_owned(lines, bold_fonts, _pdf_font_metadata):
        line = lines[line_index]
        selected = set(positions)
        chars = [
            dict(char, font=dict(char["font"], weight=700)) if i in selected else char for i, char in enumerate(line.chars)
        ]
        patched.append(replace(line, chars=chars))
    return detect_pdf_text_style_lines(patched, [])
