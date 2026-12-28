from __future__ import annotations

import math
from typing import Any

import pytest

from docvortex.analyzers.native.pdf import models, native_text


def _char(value: str, bbox: tuple[float, float, float, float]) -> dict[str, Any]:
    """使用原生取字的矩形和字体字段构造单个字形。"""
    from docvortex.document.pdf.text._contracts import Bbox

    return {"char": value, "bbox": Bbox(list(map(float, bbox))), "font": {"name": "Test", "size": 10.0}}


def _row(text: str, box: tuple[float, float, float, float], angle: float = 0.0):
    """按字符均分横向行框，为每个字形保留独立的方向与坐标。"""
    left, top, right, bottom = box
    advance = (right - left) / len(text)
    return [
        {**_char(char, (left + advance * i, top, left + advance * (i + 1), bottom)), "rotation": math.radians(angle)}
        for i, char in enumerate(text)
    ]


def _visual_lines(chars, angle=0.0, **kwargs):
    """补上页内编号和默认方向，直接验证正式连续组行路径。"""
    for index, char in enumerate(chars):
        char["char_idx"] = index
        char.setdefault("rotation", math.radians(angle))
    return native_text._build_native_line_items_from_chars(chars, (100.0, 100.0), **kwargs)


def test_inline_script_scale_cache_is_linear_and_local_to_each_pass(monkeypatch: pytest.MonkeyPatch) -> None:
    """每轮字号计算随行数线性增长，后续轮次重新读取已变化的字符字号。"""

    lines = [
        models._LineItem(
            text="body",
            bbox=(10.0, index * 30.0, 30.0, index * 30.0 + 10.0),
            angle=0,
            source_index=index,
            visual_row_id=index,
            effective_height=10.0,
            chars=[{"char": "a", "font": {"size": 10.0}}],
        )
        for index in range(20)
    ]
    observed: list[float] = []
    original = native_text._native_typographic_scale

    def record_scale(line: models._LineItem) -> float:
        """记录真实字号计算，验证缓存不跨越行变更边界。"""

        value = original(line)
        observed.append(value)
        return value

    monkeypatch.setattr(native_text, "_native_typographic_scale", record_scale)
    native_text._merge_native_inline_scripts(lines, (100.0, 700.0))
    assert observed == [10.0] * 20
    lines[0].chars[0]["font"]["size"] = 12.0
    observed.clear()
    native_text._merge_native_inline_scripts(lines, (100.0, 700.0))
    assert observed == [12.0, *([10.0] * 19)]


def test_native_typographic_cache_skips_python_character_scan() -> None:
    """Rust 预计算的字号中位数优先复用，缺失时沿用行高。"""

    cached = models._LineItem("body", (0, 0, 10, 10), 0, 0, effective_height=10.0)
    cached.native_typographic_scale = 7.0
    assert native_text._native_typographic_scale(cached) == 7.0
    invalid = models._LineItem("body", (0, 0, 10, 10), 0, 1, effective_height=6.0)
    invalid.native_typographic_scale = float("nan")
    assert native_text._native_typographic_scale(invalid) == 6.0


def test_private_use_decorative_rule_becomes_axis_line() -> None:
    """验证页首宽幅私用区重复字形不再进入文本输出。"""

    decorative = models._LineItem(
        text="\ue123" * 24,
        bbox=(10.0, 12.0, 190.0, 16.0),
        angle=0,
        source_index=0,
    )
    body = models._LineItem(
        text="body",
        bbox=(10.0, 40.0, 80.0, 50.0),
        angle=0,
        source_index=1,
    )

    retained, rules = native_text._extract_decorative_text_rules(
        [decorative, body],
        (200.0, 200.0),
    )

    assert retained == [body]
    assert [(rule.orientation, rule.bbox) for rule in rules] == [("horizontal", decorative.bbox)]


def test_mixed_footer_and_315_degree_watermark_are_split_before_filtering() -> None:
    """验证接近 315 度的 span 不会继续借用父行 0 度方向与巨型 bbox。"""

    chars = _row("文档问题反馈: aw-document@example.com", (30.0, 90.0, 80.0, 98.0))
    chars.extend(_row("通用测试文档", (5.0, 10.0, 25.0, 95.0), 315.000019))
    items = _visual_lines(chars)
    assert [(item.text, item.bbox, item.angle) for item in items] == [
        ("文档问题反馈: aw-document@example.com", (30.0, 90.0, 80.0, 98.0), 0)
    ]


def test_small_oblique_span_stays_inside_standard_direction_line() -> None:
    """验证约 19 度的仿斜体 span 不触发方向拆分且沿用父行 0 度。"""

    chars = _row("normal ", (10.0, 20.0, 40.0, 30.0))
    chars.extend(_row("oblique", (40.0, 18.0, 75.0, 30.0), 19.0))
    items = _visual_lines(chars)
    assert [(item.text, item.angle) for item in items] == [("normal oblique", 0)]


def test_sheared_horizontal_line_uses_char_baseline_and_splits_far_sidecar() -> None:
    """验证仿斜体粗行可由水平字符基线恢复，并继续拆开远端页码。"""

    chars = [_char(value, (10.0 + index * 5.0, 80.0, 14.0 + index * 5.0, 88.0)) for index, value in enumerate("NOTICE")]
    chars.append(_char("2", (90.0, 80.2, 94.0, 88.2)))
    items = _visual_lines(chars, 18.433)
    assert [(item.text, item.angle) for item in items] == [
        ("NOTICE", 0),
        ("2", 0),
    ]
    assert all(item.split_from_row for item in items)


def test_true_diagonal_char_baseline_is_not_recovered_as_horizontal() -> None:
    """验证真实斜向字符中心不会因字符数量和长宽比被恢复为水平正文。"""

    chars = [
        _char(value, (10.0 + index * 8.0, 70.0 - index * 6.0, 14.0 + index * 8.0, 78.0 - index * 6.0))
        for index, value in enumerate("WATERMARK")
    ]
    assert _visual_lines(chars, 315.0) == []


def test_small_shear_formula_line_is_retained_as_formula_only() -> None:
    """验证带数学运算符的小角度多基线粗行只进入 formula-only 流。"""
    chars = [
        _char("x", (10.0, 20.0, 15.0, 28.0)),
        _char("=", (18.0, 24.0, 24.0, 30.0)),
    ]
    items = _visual_lines(chars, 10.0)
    assert [(item.text, item.angle, item.formula_candidate_only) for item in items] == [("x=", 0, True)]


def test_formula_only_rows_do_not_shift_existing_source_indices() -> None:
    """验证新增公式候选使用尾部 source index，不改变既有自然文本身份。"""
    first = _row("first", (10.0, 10.0, 35.0, 18.0))
    formula = _row("x=", (10.0, 20.0, 24.0, 30.0), 10.0)
    second = _row("second", (10.0, 32.0, 40.0, 40.0))
    items = _visual_lines([*first, *formula, *second])
    assert {item.text: item.source_index for item in items} == {"first": 0, "second": 1, "x=": 2}


def test_small_true_diagonal_without_formula_evidence_stays_rejected() -> None:
    """验证缺少公式证据的短斜向文字不会借 formula-only 流回到正文。"""
    chars = [
        _char(value, (10.0 + index * 5.0, 30.0 - index * 2.0, 14.0 + index * 5.0, 38.0 - index * 2.0))
        for index, value in enumerate("mark")
    ]
    assert _visual_lines(chars, 10.0) == []


@pytest.mark.parametrize(
    ("line_angle", "page_rotation", "expected_angle"),
    [
        (0.0, 0, 0),
        (90.0, 0, 90),
        (270.0, 0, 270),
        (180.0, 0, None),
        (315.000019, 0, None),
        (180.0, 90, 270),
        (90.0, 90, None),
    ],
)
def test_only_supported_visual_line_directions_are_retained(
    line_angle: float,
    page_rotation: int,
    expected_angle: int | None,
) -> None:
    """验证方向白名单在页面旋转后生效，且不会先把斜向行归一为 0 度。"""

    chars = _row("value", (10.0, 20.0, 40.0, 30.0), line_angle)
    items = _visual_lines(chars, page_rotation=page_rotation)
    assert [item.angle for item in items] == ([] if expected_angle is None else [expected_angle])


def test_native_line_builder_can_opt_in_to_180_degree_visual_runs() -> None:
    """验证 Low/TXT 可显式扩展方向白名单且不改变 Flash 默认行为。"""

    chars = _row("upside down", (10.0, 20.0, 60.0, 30.0), 180.0)
    default_items = _visual_lines(chars)
    low_txt_items = _visual_lines(chars, supported_angles=(0.0, 90.0, 180.0, 270.0))
    assert default_items == []
    assert [(item.text, item.angle) for item in low_txt_items] == [("upside down", 180)]


@pytest.mark.parametrize("page_rotation", [0, 90, 180, 270])
@pytest.mark.parametrize("text", ["AB", "正向正文", "ab12CD"])
def test_negative_font_scale_recovers_source_advance_before_direction_filter(page_rotation: int, text: str) -> None:
    """负字号配合正向字符基线先纠正伪半周角度，再应用页面方向白名单。"""
    axis = {0: (1, 0), 90: (0, 1), 180: (-1, 0), 270: (0, -1)}[page_rotation]
    chars = []
    for index, value in enumerate(text):
        x, y = 50 + index * 8 * axis[0], 50 + index * 8 * axis[1]
        char = _char(value, (x, y, x + 6, y + 6))
        char["font"] = {"name": "arbitrary", "size": -10}
        chars.append(char)
    items = _visual_lines(chars, 180, page_rotation=page_rotation)
    assert [line.angle for line in items] == ([] if page_rotation == 180 else [page_rotation])
    (line,) = _visual_lines(chars, 180, page_rotation=page_rotation, supported_angles=(0, 90, 180, 270))
    assert line.angle == page_rotation and line.text == text


@pytest.mark.parametrize("size", [10, -10, float("nan")])
@pytest.mark.parametrize("reverse", [False, True])
def test_negative_scale_does_not_reinterpret_true_inverted_or_unsupported_baselines(size: float, reverse: bool) -> None:
    """正字号、无效字号及实际向左前进的倒置行均保持既有方向拒绝行为。"""
    chars = []
    for index, value in enumerate("ABCD"):
        x = 70 - index * 8 if reverse else 20 + index * 8
        char = _char(value, (x, 30, x + 6, 38))
        char["font"] = {"size": size}
        chars.append(char)
    items = _visual_lines(chars, 180)
    assert [line.angle for line in items] == ([0] if size == -10 and not reverse else [])


@pytest.mark.parametrize("boxes", [[(20, 30, 26, 38)], [(20, 30, 26, 38), (28, 38, 34, 46)]])
def test_negative_scale_requires_multiple_chars_on_a_stable_baseline(boxes: list) -> None:
    """单字和真正斜向的字符序列缺乏可靠证据，不能恢复为正向正文。"""
    chars = [{**_char("A", box), "font": {"size": -10}} for box in boxes]
    assert _visual_lines(chars, 180) == []


@pytest.mark.parametrize("overlap", [True, False])
def test_negative_scale_ignores_only_same_position_overpaint_evidence(overlap: bool) -> None:
    """同位描粗不造成方向误拒绝，异位同字回退仍拒绝且原字符成员不变。"""
    chars = [
        {**_char(value, (20 + index * 8, 30, 26 + index * 8, 38)), "font": {"size": -10}}
        for index, value in enumerate("ABCD")
    ]
    chars.append({**_char("A", (20, 30.2, 26, 38.2) if overlap else (10, 30, 16, 38)), "font": {"size": -10}})
    chars.append({**_char("E", (52, 30, 58, 38)), "font": {"size": -10}})
    items = _visual_lines(chars, 180)
    assert {line.angle for line in items} == ({0} if overlap else set())
    if overlap:
        assert [char for line in items for char in line.chars] == chars and len(chars) == 6


@pytest.mark.parametrize("changed_font", [{"size": -12}, {"size": -10, "name": "other"}])
def test_negative_scale_does_not_merge_evidence_from_different_fonts(changed_font: dict) -> None:
    """不同字号或字体的同位同字不能充当可删除的描粗副层方向证据。"""
    chars = [
        {**_char(value, (20 + index * 8, 30, 26 + index * 8, 38)), "font": {"size": -10}}
        for index, value in enumerate("ABCD")
    ]
    chars.append({**_char("A", (20, 30.2, 26, 38.2)), "font": changed_font})
    chars.append({**_char("E", (52, 30, 58, 38)), "font": {"size": -10}})
    assert _visual_lines(chars, 180) == []


@pytest.mark.parametrize(
    "separator",
    [
        "\u00a0",
        "\u1680",
        "\u2000",
        "\u2001",
        "\u2002",
        "\u2003",
        "\u2004",
        "\u2005",
        "\u2006",
        "\u2007",
        "\u2008",
        "\u2009",
        "\u200a",
        "\u202f",
        "\u205f",
        "\u3000",
    ],
)
def test_pdf_unicode_separator_spaces_are_normalized_to_ascii(separator: str) -> None:
    """验证所有 Unicode Zs 排版空格均转换为普通 ASCII 空格。"""

    assert (
        native_text._sanitize_pdf_control_text(
            f"left{separator}right",
            preserve_newlines=True,
        )
        == "left right"
    )


def test_pdf_unicode_line_separators_follow_newline_policy() -> None:
    """验证 NEXT LINE、行分隔符和段分隔符统一遵循物理换行保留策略。"""

    content = "first\u0085second\u2028third\u2029fourth"

    assert (
        native_text._sanitize_pdf_control_text(
            content,
            preserve_newlines=True,
        )
        == "first\nsecond\nthird\nfourth"
    )
    assert (
        native_text._sanitize_pdf_control_text(
            content,
            preserve_newlines=False,
        )
        == "firstsecondthirdfourth"
    )


def test_pdf_safe_invisible_and_control_characters_are_removed_idempotently() -> None:
    """验证无正文语义的零宽字符和 C0/C1 控制字符被稳定删除。"""

    content = "A\u200bB\u2060C\ufeffD\x00E\x07F\x7fG\x80H\x9fI"
    normalized = native_text._sanitize_pdf_control_text(
        content,
        preserve_newlines=True,
    )

    assert normalized == "ABCDEFGHI"
    assert (
        native_text._sanitize_pdf_control_text(
            normalized,
            preserve_newlines=True,
        )
        == normalized
    )


def test_pdf_soft_hyphens_keep_only_latin_line_end_breaks() -> None:
    """验证两类 PDF 软断词仅在拉丁字母行末转成 ASCII hyphen。"""

    assert native_text._normalize_native_run_text("inter\u00ad") == "inter-"
    assert native_text._normalize_native_run_text("co\u00adoperate") == "cooperate"
    assert native_text._normalize_native_run_text("word\x02") == "word-"
    assert native_text._normalize_native_run_text("A\x02B") == "AB"


def test_pdf_semantic_joiners_and_decode_markers_are_preserved() -> None:
    """验证语言连接符、私用区字形和解码占位符不会被通用清理静默删除。"""

    content = "a\u200cb\u200dc\uf8f1d\ufffde"

    assert (
        native_text._sanitize_pdf_control_text(
            content,
            preserve_newlines=True,
        )
        == content
    )
