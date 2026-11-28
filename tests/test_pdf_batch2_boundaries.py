"""用可控字形、栏位和表格几何验证 Batch 2 的成员边界。"""

from types import SimpleNamespace

import pytest

from docvortex.analyzers.native.pdf import formulas
from docvortex.analyzers.native.pdf.inline.common import _ordered_line_chars
from docvortex.analyzers.native.pdf.line_layout import _should_connect_text_rows
from docvortex.analyzers.native.pdf.line_merging import script_seam_rows
from docvortex.analyzers.native.pdf.models import _LaneBodyProfile, _LineItem, _PreparedPage, _TextLane
from docvortex.analyzers.native.pdf.native_text import attach_interior_scripts
from docvortex.analyzers.native.pdf.pipeline import _compact_prepared_lines, _restore_closed_seam_paragraphs
from docvortex.analyzers.native.pdf.tagged import _closed_table_frame
from docvortex.analyzers.native.pdf.text_assembly.continuity import _standalone_author_year_regions, group_reference_lines
from docvortex.analyzers.native.pdf.title_analysis.lane_titles import _is_full_width_inline_heading


def row(text, index, y, left=10, right=170, height=10, **kwargs):
    """生成具有稳定源编号和可调字体墨迹的物理行。"""
    return _LineItem(text, (left, y, right, y + height), 0, index, effective_height=height, **kwargs)


def glyph(value, index, x, y, height, *, width=5, italic=False):
    """以独立字形编号、正常字框与真实原点构造一个 PDF 字符。"""
    bbox = (x, y - height * 0.7, x + width, y + height * 0.3)
    return dict(
        char=value,
        char_idx=index,
        bbox=bbox,
        tight_bbox=bbox,
        origin=(x, y),
        font={"name": "Serif", "size": height, "flags": 64 if italic else 0},
    )


@pytest.mark.parametrize("lead", ["Example", "Lemma", "Theorem", "Definition", "Remark"])
def test_numbered_lead_requires_body_scale_and_repeated_pitch(lead):
    """数学符号撑高前两行仍为正文，独立标题或不等行距不能借此豁免。"""
    lines = [
        row(text, i, 20 + i * 15, height=h, native_typographic_scale=9)
        for i, (text, h) in enumerate(
            [(f"{lead} 2.3. Let x be a real number", 12.1), ("with a fixed upper bound and", 12.1), ("positive variance.", 10)]
        )
    ]
    _compact_prepared_lines(lines, (200, 250))
    rows = [(line, line.bbox) for line in lines]
    profile = _LaneBodyProfile(10, None, None, 2, {})
    assert _is_full_width_inline_heading(rows, 1, 160, profile)
    assert lines[0].numbered_run_in_start
    rows[-1] = (lines[-1], (10, 68, 170, 78))
    assert not _is_full_width_inline_heading(rows, 1, 160, profile)


def test_inline_quantities_require_two_sentence_neighbors():
    """量值行须同时满足边距、双侧句子和等行距，显示等式及断栏为反例。"""
    lines = [
        row(text, i, 20 + i * 12)
        for i, text in enumerate(
            [
                "we measured each of the samples in the range",
                "from 2 × 10 units in the range",
                "and compared the results for each group",
            ]
        )
    ]
    geom = [(line, line.bbox) for line in lines]
    assert formulas._wrapped_quantity_row(lines[1], lines[1].bbox, geom, 10)
    assert not formulas._wrapped_quantity_row(lines[1], lines[1].bbox, geom[:2], 10)
    lines[1].text += " = 12"
    assert not formulas._wrapped_quantity_row(lines[1], lines[1].bbox, geom, 10)


def test_formula_selection_keeps_confirmed_bibliography_row():
    """书目题名末词可形成假锚点，分组确证后所有片段应与下一条目独立保留。"""
    items = [
        ("11. Author, A., and Writer, B.,", 5, 10, 245),
        ("et al.,", 22, 20, 44),
        ("High-Purity", 56, 20, 104),
        ("Composites", 116, 20, 171),
        ("Glass", 184, 20, 206),
        ("Fibers,", 218, 20, 245),
        ("Journal of Science, 2001, pp. 1–12.", 22, 30, 214),
        ("12. Other Author, and an Independent Title", 5, 43, 245),
    ]
    lines = [
        row(
            text,
            i,
            y,
            x,
            r,
            9,
            paragraph_group=11 if i < 7 else 12,
            reference_start=i in {0, 7},
            font_signature=("Serif", 0),
            font_coverage=1,
        )
        for i, (text, x, y, r) in enumerate(items)
    ]
    blocks, remaining = formulas._build_formula_like_blocks(lines, [], (260, 80))
    assert not blocks and remaining == lines
    assert [line.paragraph_group for line in remaining] == [11] * 7 + [12]


def test_hanging_author_year_entries_need_repeated_dates_and_indents():
    """括号年份和连续悬挂条目共同划定书目栏，缺失缩进时沿用正文规则。"""
    lines = []
    for i in range(5):
        for j, text in enumerate([f"Adams, A., and Bell, B. ({1990 + i}).", "Collected papers in science", "Volume 8, 21–30."]):
            n = 3 * i + j
            lines.append(row(text, n, 20 + 12 * n, left=10 if j == 0 else 20))
    page = _PreparedPage((200, 250), lines, [], [], [])
    page.reference_regions = _standalone_author_year_regions(page)
    assert len(page.reference_regions) == 1
    group_reference_lines(lines, page)
    assert [line.paragraph_group for line in lines] == [i for i in range(1, 6) for _ in range(3)]
    for line in lines:
        line.bbox = (10, *line.bbox[1:])
    assert not _standalone_author_year_regions(page)


def test_script_seam_requires_opposite_layers_and_complete_paragraphs():
    """交叠上下限必须成对，任一正文块有多余成员则保留原分栏。"""
    left = []
    right = []
    for i, y in enumerate([50, 67]):
        a = row("From the basic bound", 2 * i, y - 7, right=100, baseline=y, chars=[glyph("u", 4 * i, 94, y - 4, 6)])
        b = row("we obtain another", 2 * i + 1, y - 7, left=93, baseline=y, chars=[glyph("v", 4 * i + 1, 95, y + 4, 6)])
        left.append(a)
        right.append(b)
    evidence = script_seam_rows(left + right, (200, 300))
    assert len(evidence) == 2
    blocks = [dict(type="text", _text_lines=left), dict(type="text", _text_lines=right)]
    rebuilt = dict(type="text", content="joined")
    right.append(row("unrelated", 5, 100))
    _restore_closed_seam_paragraphs(blocks, evidence, lambda rows: [rebuilt])
    assert len(blocks) == 2
    right.pop()
    _restore_closed_seam_paragraphs(blocks, evidence, lambda rows: [rebuilt])
    assert blocks == [rebuilt]
    right[0].chars[0]["origin"] = (95, 46)
    assert len(script_seam_rows(left + right, (200, 300))) == 1


def test_tagged_grid_requires_ink_on_all_sides_and_exclusive_ownership():
    """外框须闭合且有黑色分隔网格，表外文字拒绝扩框，首行题名始终保留。"""
    bounds = (12, 5, 90, 89)
    body = (12, 14, 90, 89)
    horiz = [(11, y, 99, y + 1) for y in (10, 50, 90)]
    vert = [(x, 11, x + 1, 90) for x in (10, 55, 99)]
    rules = [SimpleNamespace(orientation=t, bbox=b) for t, boxes in (("horizontal", horiz), ("vertical", vert)) for b in boxes]
    paths = [SimpleNamespace(fill_visible=True, fill_rgba=(0, 0, 0, 255), rectangle_bboxes=[b]) for b in horiz + vert]
    assert _closed_table_frame(bounds, body, [], rules, paths) == (10, 5, 100, 91)
    assert _closed_table_frame(bounds, body, [(98, 80, 101, 84)], rules, paths) == bounds
    assert _closed_table_frame(bounds, body, [], rules, paths[:-1]) == bounds


def test_interior_script_keeps_source_ids_and_normal_factor():
    """小标记进入基字符与空格之间；正常大小的因子保留为独立源成员。"""
    chars = [glyph(v, i, 10 + 5 * i, 30, 10, italic=i == 0) for i, v in enumerate("Q term")]
    base = row("Q term", 1, 23, left=10, right=40, chars=chars)
    script = row("f", 3, 28, left=15.5, right=17.5, height=6, chars=[glyph("f", 44, 15.5, 32.4, 6, width=2)])
    factor = row("f", 2, 23, left=50, right=55, chars=[glyph("f", 12, 50, 30, 10)])
    result = attach_interior_scripts([base, factor, script], (100, 100))
    assert result == [base, factor] and base.text == "Qf term"
    assert [c["char_idx"] for c in _ordered_line_chars(base)] == [0, 44, 1, 2, 3, 4, 5]
    assert base.interior_scripts == ((44, "sub"),)
    assert factor.chars[0]["char_idx"] == 12


def test_negative_nominal_gap_needs_consecutive_source_and_clear_ink():
    """字框大于真实行距才接受负净空，跳过源行或墨迹重叠均保留边界。"""
    lines = [
        row(
            "continuation of this sentence",
            i,
            10 + i * 12,
            height=17,
            baseline=22 + i * 12,
            visual_row_id=i,
            ink_bbox=(10, 14 + 12 * i, 170, 22 + 12 * i),
        )
        for i in range(6)
    ]
    rows = [(line, line.bbox) for line in lines]
    lane = _TextLane(10, 170, rows)

    def connects():
        """按真实正文入口检查中间一对行。"""
        return _should_connect_text_rows(rows[2], rows[3], lane, 3, 0, [], [])

    assert connects()
    lines[3].edge_fonts = (("SerifItalic", 64), ("Serif", 0))
    assert connects()
    lines[3].source_index += 1
    assert not connects()
    lines[3].source_index -= 1
    lines[3].ink_bbox = (10, 44, 170, 58)
    assert not connects()


def test_attested_spelling_disambiguates_identical_source_hyphens():
    """同一文档可用同一码点表示硬连字符和断词，只有再次出现的完整拼写构成证据。"""
    from docvortex.analyzers.native.pdf.pipeline import _mark_attested_hyphen_tails
    from docvortex.analyzers.native.pdf.text_assembly.assembly import _merge_component_text

    first = row("a phase‑", 0, 10)
    second = row("shift measurement", 1, 24)
    source = row("Two Phase‑Shift filters", 2, 40)
    _mark_attested_hyphen_tails([_PreparedPage((200, 100), [first, second, source], [], [], [])])
    assert _merge_component_text([first, second]) == "a phase‑shift measurement"
    assert _merge_component_text([first, row("less filter", 3, 60)]) == "a phaseless filter"
    assert _merge_component_text([first, row("shifting value", 4, 70)]) == "a phaseshifting value"


def test_inflated_ink_gap_separates_small_print_from_larger_body():
    """相同字体的短尾和正文之间有整行留白与字号跃迁时，后续补合并也应保留段界。"""
    from docvortex.analyzers.native.pdf.text_assembly.assembly import _build_text_blocks

    lines = []
    for index, y in enumerate((20, 32, 44, 80, 92, 104, 116, 128, 140)):
        right = 110 if index == 2 else 170
        lines.append(row(
            "small print ends." if index == 2 else "the measured samples from the study",
            index, y, right=right, height=17, em_height=5 if index < 3 else 7,
            baseline=y + 11, ink_bbox=(10, y + 4, right, y + 12), visual_row_id=index,
        ))
    blocks = _build_text_blocks(lines, [], (200, 180))
    body = next(block for block in blocks if lines[3] in block["_text_lines"])
    assert body["_text_lines"][0] is lines[3]
    assert all(not (lines[2] in block["_text_lines"] and lines[3] in block["_text_lines"]) for block in blocks)


def test_numbered_lead_merge_preserves_width_evidence_for_equation_neighbors():
    """局部引导语并段后，横向相邻的公式不能仅因样本数改变而成为跨栏块。"""
    from docvortex.analyzers.native.pdf.pipeline import _run_in_layout_median_width

    lead = row("Lemma 5.1.", 0, 140, right=170, numbered_run_in_start=True)
    tail = row("continued premise", 1, 152, right=170)
    blocks = [
        dict(type="equation", bbox=(10, 20, 50, 28)),
        dict(type="equation", bbox=(54, 14, 133, 34)),
        dict(type="text", bbox=(10, 50, 60, 60)),
        dict(type="text", bbox=(10, 70, 70, 80)),
        dict(type="text", bbox=(10, 100, 110, 110)),
        dict(type="text", bbox=(10, 140, 170, 162), _text_lines=[lead, tail]),
    ]
    # 加入另一个窄块，使并段前后的中位宽分别为 69.5 和 60。
    blocks.insert(0, dict(type="text", bbox=(10, 5, 40, 12)))
    assert _run_in_layout_median_width(blocks) == 69.5
    blocks[1]["bbox"] = (10, 40, 50, 48)
    assert _run_in_layout_median_width(blocks) is None
