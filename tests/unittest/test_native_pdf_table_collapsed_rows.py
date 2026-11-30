"""用可控的物理横线和原生字形验证合行拒绝及近似反例。"""

import pytest

from docvortex.analyzers.native.pdf._table_recovery.body_tracks import build_body_track_candidate
from docvortex.analyzers.native.pdf._table_recovery.collapsed_rows import _synchronous_measures
from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableInput, NativeTableRule
from docvortex.analyzers.native.pdf._table_recovery.engine import diagnose_native_pdf_table, recover_native_pdf_table
from docvortex.analyzers.native.pdf._table_recovery.text import build_native_table_text
from test_native_pdf_table import _char_items


def _table(header, body, *, vertical=True, extra_rails=()):
    """逐基线放置字符，在表头下画通栏横线，可选实体竖轨及表体横隔。"""
    width, bottom = 80 * len(header), 16 + 12 * len(body)
    entries = []
    for i, row in enumerate([header, *body]):
        for j, value in enumerate(row):
            if value:
                x, y = 80 * j + 8, 4 + 12 * i
                entries.append((value, (x, y, x + 3 * len(value), y + 7)))
    rules = [NativeTableRule((0, y, width, y + 0.25), 0.25, "horizontal") for y in (0, 14, *extra_rails, bottom)]
    if vertical:
        rules.extend(NativeTableRule((x, 0, x + 0.25, bottom), 0.25, "vertical") for x in range(0, width + 1, 80))
    return NativeTableInput((0, 0, width, bottom + 0.25), (width, bottom + 1), 0, _char_items(entries), tuple(rules))


@pytest.mark.parametrize("defect", [None, "unparenthesized", "duplicate"])
def test_sparse_paired_continuations_keep_unique_glyph_ownership(defect):
    """四栏完整主行与双内栏括号附值一一对应，重复键或无括号续行不能作为行界。"""
    keys = ["482", "503", "633", "650"]
    body = []
    for i, key in enumerate(keys):
        body.append((keys[0] if defect == "duplicate" and i == 2 else key, "570 ± 210", "6750", "Mineral"))
        body.append(("", "540" if defect == "unparenthesized" and i == 1 else "(540 ± 220)", "(6390)", ""))
    table = _table(("Key", "First", "Second", "Name"), body)
    text = build_native_table_text(table)
    candidate = build_body_track_candidate(table, text)
    if defect:
        assert candidate is None
        return
    result = recover_native_pdf_table(table)
    assert candidate and result and (result.rows, result.cols) == (5, 4)
    for i, key in enumerate(keys, 1):
        assert [cell.content for cell in result.cells if cell.row == i] == [
            key,
            "570 ± 210 (540 ± 220)",
            "6750 (6390)",
            "Mineral",
        ]
    members = [index for cell in result.cells for index in cell.source_char_indices]
    assert sorted(members) == sorted({g.source_index for g in text.glyphs})


@pytest.mark.parametrize("kind", ["ids", "habitats", "methods"])
def test_reject_collapsed_body_only_after_selecting_a_candidate(kind):
    """完整候选仍可诊断，生产入口在连续编号或两列同步重启时交还模型处理。"""
    if kind == "ids":
        body = [(f"{i:02}", "Chapter", str(30 + i)) for i in range(1, 5)]
        body.insert(1, ("", "continued", ""))
        table = _table(("ID", "Chapter", "Page"), body)
    elif kind == "habitats":
        table = _table(
            ("Habitat", "Present", "Future"), [("Marsh", "1.25", "5.75"), ("Totals", "2.50", "6.25"), ("Note", "", "")]
        )
    else:
        table = _table(
            ("Method", "Encoder", "BLEU", "ARD"),
            [
                ("First", "Default", "0.70", "8.46"),
                ("", "BERT", "0.8510", "12.08"),
                ("Extended encoder model", "UniLM", "0.8765", "10.65"),
                ("Beta", "Base", "0.9000", "9.04"),
                ("Gamma", "Base", "0.9100", "8.15"),
            ],
            vertical=False,
            extra_rails=(26, 50, 62),
        )
    reason = "consecutive_ids_and_terminal_values" if kind == "ids" else "distinct_labels_and_synchronous_measures"
    diag = diagnose_native_pdf_table(table)
    assert diag["first_rejection_gate"] == "collapsed_body_rows"
    assert diag["collapse_reason"] == reason
    assert diag["adopted"] is None and recover_native_pdf_table(table) is None
    assert diag["counterfactual_best"]["source"] == ("sparse_multiline" if kind == "methods" else "vector_grid")
    if kind == "ids":
        assert (diag["counterfactual_best"]["rows"], diag["counterfactual_best"]["cols"]) == (2, 3)


@pytest.mark.parametrize(
    "first,second",
    [
        (("29,256.", "7,059.9"), ("66", "4")),
        (("84.67", "72.10"), ("(+0.57)", "(+0.31)")),
        (("9,666", "8,012"), ("2.42%", "3.29%")),
    ],
)
def test_keep_wrapped_or_paired_numeric_cells(first, second):
    """相邻标签不足以证明独立记录；同格续写的金额、分差和百分比都须保留。"""
    table = _table(("Label", "A", "B"), [("North", *first), ("West", *second), ("Note", "", "")])
    result = recover_native_pdf_table(table)
    assert result and (result.rows, result.cols) == (2, 3)
    for j in range(2):
        content = next(c.content for c in result.cells if c.row == 1 and c.col == j + 1)
        assert content.replace(" ", "") == first[j] + second[j]


@pytest.mark.parametrize("hit", [True, False])
def test_large_label_column_checks_last_baseline_and_same_pair(hit):
    """两列必须在同一对不同标签上均有变化，最后一个标签也应参与查找。"""
    labels = [(i, "Same" if i < 100 else "Last") for i in range(101)]
    first = {i: "1.20" for i in range(100)}
    second = {i: "3.40" for i in range(100)}
    first[99] = "2.50"
    second[99 if hit else 98] = "4.75"
    first[100], second[100] = "1.20", "3.40"
    assert _synchronous_measures(labels, {1: first, 2: second}, 0) is hit


@pytest.mark.parametrize("terminal", ["３３", "", "3a"])
def test_id_sequence_requires_ascii_terminal_on_every_key(terminal):
    """编号连续时，缺失、非 ASCII 或混合的末列值都不足以证明吞行。"""
    body = [("01", "Intro", "10"), ("", "continued", ""), ("02", "Part", terminal), ("03", "Part", "30"), ("04", "End", "40")]
    result = recover_native_pdf_table(_table(("ID", "Chapter", "Page"), body))
    assert result and (result.source, result.rows, result.cols) == ("vector_grid", 2, 3)


@pytest.mark.parametrize("third_baseline", [False, True])
def test_numeric_wrap_needs_a_third_numeric_baseline(third_baseline):
    """两段各自合法且可拼成单数时，只在该列另有数值基线时才计入同步重启。"""
    measures = {0: "12.34", 1: "56", 2: "70" if third_baseline else "Note"}
    assert _synchronous_measures([(0, "North"), (1, "West")], {1: measures, 2: {0: "1.00", 1: "2.00"}}, 0) is third_baseline
