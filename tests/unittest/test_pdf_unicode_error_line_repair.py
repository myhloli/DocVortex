"""验证映射错误行回调从原生证据到最终代码块和段落的完整链路。"""

from itertools import count
from pathlib import Path
from unittest.mock import Mock

import pytest

from _span_test_utils import visible_content
from _tagged_pdf_fixtures import TaggedPdfBuilder
from docvortex.analyzers.native import PdfModel, UnicodeErrorLineCandidate
from docvortex.analyzers.native.pdf.form_roles import form_owns_line
from docvortex.analyzers.native.pdf.inline.detection import detect_pdf_text_style_lines
from docvortex.analyzers.native.pdf.spatial_text import project_pdf_table_text
from docvortex.analyzers.native.pdf.models import _LineItem
from docvortex.analyzers.native.pdf.pipeline import _build_native_line_items_from_records
from docvortex.analyzers.native.pdf.unicode_error_repair import repair_unicode_error_lines
from docvortex.document.pdf import Bbox, Char, PDFDocument, PDFPage, PDFPageTextGeometry
from docvortex.postprocess.page_blocks import process_page_blocks


SAMPLE = Path(__file__).resolve().parents[2] / "demo/pdfs/mixed_elements_pages_07_10.pdf"


def _sample_transcript(text: str) -> str:
    """用这四张样本页的人工转录模拟识别器输出。"""
    numerals = {"ĉ": "I", "Ċ": "II", "ċ": "III", "Č": "IV", "č": "V", "Ď": "VI"}
    return text.replace(" ĸ Ø", "←∅").replace("䴔", "∪").translate(str.maketrans(numerals))


def test_predict_repairs_every_dirty_line_and_preserves_code_indentation() -> None:
    """四页各调用一次，所有转录能在最终块中找到，三段代码逐行保留原缩进。"""
    batches = []

    def repair(candidates):
        """记录实际候选批次，按行身份返回样本转录。"""
        batches.append(candidates)
        return {c.candidate_id: _sample_transcript(c.text) for c in candidates}

    with PDFDocument(str(SAMPLE)) as document:
        baseline = PdfModel().predict(document)
        model = PdfModel()
        pages = model.predict(document, unicode_error_line_repairer=repair, collect_layout_diagnostics=True)
    assert len(model.layout_page_confidences) == 4
    assert [len(batch) for batch in batches] == [4, 9, 3, 5]
    assert len({c.candidate_id for batch in batches for c in batch}) == 21
    for index, batch in enumerate(batches):
        content = "\n".join(visible_content(b["content"]) for b in pages[index] if "content" in b)
        for candidate in batch:
            assert isinstance(candidate, UnicodeErrorLineCandidate)
            assert candidate.page_index == index
            assert candidate.text not in content
            assert _sample_transcript(candidate.text) in content

    # 三个章节后缀与正文同基线，罗马数字替换后也应保留整段的原始样式。
    before, after = (
        next(b["content"] for b in page if visible_content(b.get("content", "")).startswith("Program slicing plays"))
        for page in (baseline[1], pages[1])
    )
    assert after == [dict(span, content=_sample_transcript(span["content"])) for span in before]
    candidate = next(c for c in batches[1] if c.text == "S ĸ Ø, D ĸ Ø")
    assert candidate.bbox == pytest.approx((329.43, 255.74, 395.27, 266.55), abs=0.01)
    codes = [b["content"] for b in pages[1] if b["type"] == "code"]
    assert codes == [_sample_transcript(b["content"]) for b in baseline[1] if b["type"] == "code"]
    assert [[len(s) - len(s.lstrip()) for s in code.splitlines()] for code in codes] == [
        [1] * 9 + [0] * 3,
        [0, 0, 3, 3, 7, 3, 3, 7, 11, 7, 3, 3],
        [0, 0, 3, 3, 6, 3, 3, 6, 10, 6, 3, 3, 3],
    ]
    groups = process_page_blocks(pages[1])
    assert [
        child["content"] for b in groups if b["type"] == "code" for child in b["content"] if child["type"] == "code_body"
    ] == codes


def test_predict_only_applies_valid_returned_strings() -> None:
    """未返回、空白和非文本结果保留原行，无有效替换的整页与基线相同。"""

    def repair(batch):
        """仅修复第二页右栏初始化行，同时返回数种无效结果。"""
        match batch[0].page_index:
            case 0:
                return None
            case 1:
                target = next(c for c in batch if c.text == "S ĸ Ø, D ĸ Ø")
                return {target.candidate_id: "  S←∅, D←∅  ", batch[0].candidate_id: " \t", batch[1].candidate_id: 0}
            case 2:
                return []
            case _:
                return {}

    with PDFDocument(str(SAMPLE)) as document:
        expected = PdfModel().predict(document)
        actual = PdfModel().predict(document, unicode_error_line_repairer=repair)
    for block in expected[1]:
        if block["type"] == "code":
            block["content"] = block["content"].replace("S ĸ Ø, D ĸ Ø", "S←∅, D←∅")
    assert actual == expected


@pytest.mark.parametrize("structure", ["auto", "off"])
def test_clean_native_and_tagged_paths_skip_repairer(structure) -> None:
    """同一份干净 PDF 的原生路径与标签路径均保留结果，不调用修复器。"""
    builder = TaggedPdfBuilder()
    pdf = builder.finish([builder.node("P", [builder.text("Clean text")])])
    repair = Mock(side_effect=AssertionError("unexpected repair"))
    with PDFDocument(pdf) as document:
        baseline = PdfModel().predict(document, pdf_structure=structure)
        model = PdfModel()
        assert model.predict(document, pdf_structure=structure, unicode_error_line_repairer=repair) == baseline
    assert bool(model.extensions) == (structure == "auto")
    repair.assert_not_called()


def test_geometry_only_snapshot_reads_confirmed_indices_only_with_callback(monkeypatch) -> None:
    """旧快照缺少自有错误索引时，只有启用回调才按原页字符查询 PDFium。"""
    with PDFDocument(str(SAMPLE)) as document:
        extract = document._extract_owned_text_snapshot

        def geometry_only(*args, **kwargs):
            """通过原页的兼容几何表示模拟无自有文本的快照。"""
            return extract(*args, **kwargs).materialize_geometry()

        monkeypatch.setattr(document, "_extract_owned_text_snapshot", geometry_only)
        read_errors = Mock(side_effect=PDFPage._get_unicode_map_error_indices)
        monkeypatch.setattr(PDFPage, "_get_unicode_map_error_indices", lambda page, chars: read_errors(page, chars))
        expected = PdfModel().predict(document, pdf_structure="off")
        read_errors.assert_not_called()
        repair = Mock(return_value={})
        assert PdfModel().predict(document, pdf_structure="off", unicode_error_line_repairer=repair) == expected
    assert read_errors.call_count == 4
    assert [len(call.args[0]) for call in repair.call_args_list] == [4, 9, 3, 5]


@pytest.mark.parametrize("angle", [0, 90, 180, 270])
def test_replacement_preserves_glyph_and_geometry(angle) -> None:
    """四种阅读方向都用原字框承载多个字符，行首行尾空白和旁行原位保留。"""
    char = Char(
        char="ċ",
        char_idx=3,
        source_indices=(3,),
        bbox=Bbox([1, 2, 9, 8]),
        font={"name": "Test"},
        rotation=0.0,
        writing_angle=0.25,
        color=42,
        origin=(1, 8),
        tight_bbox=(2, 3, 8, 7),
        loose_bbox=(1, 2, 9, 8),
    )
    leading = dict(char, char=" ", char_idx=2)
    trailing = dict(char, char=" ", char_idx=4)
    other = dict(char, char="x", char_idx=7)
    line = _LineItem("ċ", (0, 0, 10, 10), angle, 0, chars=[leading, char, trailing], layout_glyph_ranges=b"old")
    geometry = PDFPageTextGeometry(
        [leading, char, trailing, other], {3: char["tight_bbox"]}, {3: char["origin"]}, {3: char["loose_bbox"]}
    )
    result = repair_unicode_error_lines([line], geometry.chars, geometry, 0, (10, 10), {3}, count(), lambda _: {0: "III"})
    assert line.layout_glyph_ranges == b"old"
    assert line.text == "III"
    assert result.chars[0] is line.chars[0] is leading
    assert result.chars[1] is line.chars[1]
    assert result.chars[1] == dict(char, char="III") and char["char"] == "ċ"
    assert result.chars[2] is line.chars[2] is trailing
    assert result.chars[3] is other
    assert result.tight_bboxes is geometry.tight_bboxes
    assert result.loose_bboxes is geometry.loose_bboxes
    assert result.origins is geometry.origins


def test_partial_repair_keeps_real_subscripts() -> None:
    """只校正估计量的帽符，同行四个下标及其后上标仍有独立样式。"""

    def repair(batch):
        """只替换第二页目标行中的错误字形。"""
        return {c.candidate_id: c.text.replace("Mc(i)", "M̂(i)") for c in batch if c.text.startswith("subsequence (")}

    with PDFDocument(str(SAMPLE.with_name("mixed_elements_pages_39_40.pdf"))) as document:
        pages = PdfModel().predict(document, unicode_error_line_repairer=repair)
    spans = next(b["content"] for b in pages[1] if "subsequence (" in visible_content(b.get("content", "")))
    start = next(i for i, s in enumerate(spans) if "subsequence (X" in s["content"])
    assert [s["content"] for s in spans[start + 1 : start + 9] if s.get("styles") == ["subscript"]] == ["1", "i−1", "i+1", "n"]
    assert spans[start + 8]["content"].endswith("M̂(")
    assert spans[start + 9] == {"type": "text", "content": "i", "styles": ["superscript"]}


def test_tagged_partial_page_repairs_only_unclaimed_text(monkeypatch) -> None:
    """只查询和修复未认领文字；第二页已被结构完整认领，无须查询 PDFium。"""
    builder = TaggedPdfBuilder(pages=2)
    owned = builder.node("P", [builder.text("Owned ?")])
    complete = builder.node("P", [builder.text("Fully claimed ?", page=1)], page=1)
    builder.commands[0].extend(b"BT /F1 12 Tf 20 210 Td (Residual ?) Tj ET\n")

    def errors(page, chars):
        """验证查询使用残余字流，标记其中的问号。"""
        assert "".join(c["char"] for c in chars) == "Residual ?"
        return {c["char_idx"] for c in chars if c["char"] == "?"}

    repair = Mock(return_value={0: "Residual fixed"})
    monkeypatch.setattr(PDFPage, "_get_unicode_map_error_indices", errors)
    with PDFDocument(builder.finish([owned, complete])) as document:
        model = PdfModel()
        blocks, claimed = model.predict(document, unicode_error_line_repairer=repair, collect_layout_diagnostics=True)
    assert [visible_content(b["content"]) for b in claimed] == ["Fully claimed ?"]
    assert model.layout_page_confidences == (1.0, 1.0)
    assert not any(d.code == "pdf_layout_text_ownership" for d in model.diagnostics)
    repair.assert_called_once()
    assert [c.text for c in repair.call_args.args[0]] == ["Residual ?"]
    assert [visible_content(b["content"]) for b in blocks] == ["Owned ?", "Residual fixed"]
    assert "_pdf_structure" in blocks[0] and "_pdf_structure" not in blocks[1]


def test_repaired_hanging_letter_groups_continuation_lines(monkeypatch) -> None:
    """问号修复成字母编号后，三行悬挂正文应与编号归入同一段。"""
    builder = TaggedPdfBuilder()
    owned = builder.node("P", [builder.text("Tagged title", y=380)])
    body = ["First body words have stable geometry.", "Another line of the same item.", "Last line of the same item."]
    builder.commands[0].extend(b"BT /F1 12 Tf 20 350 Td (?.) Tj ET\n")
    for i, row in enumerate(body):
        builder.commands[0].extend(f"BT /F1 12 Tf 48 {350 - 14 * i} Td ({row}) Tj ET\n".encode())
    monkeypatch.setattr(PDFPage, "_get_unicode_map_error_indices", lambda page, chars: {chars[0]["char_idx"]})
    with PDFDocument(builder.finish([owned])) as document:
        blocks = PdfModel().predict(document, unicode_error_line_repairer=lambda batch: {batch[0].candidate_id: "c."})[0]
    assert [visible_content(b["content"]) for b in blocks] == ["Tagged title", " ".join(["c.", *body])]


@pytest.mark.parametrize(
    ("response", "marker", "heading"), [(" ? ", None, False), ("1", "1", False), ("1\r\nTitle", None, True)]
)
def test_identity_or_refreshed_markers(response, marker, heading) -> None:
    """相同转录保留原对象和缓存；有效转录去除换行并重新识别脚注与标题编号。"""
    char = Char(char="?", char_idx=9, bbox=Bbox([0, 0, 2, 2]), font={}, rotation=0)
    line = _LineItem("?", (0, 0, 2, 2), 0, 0, chars=[char], layout_glyph_ranges=b"before")
    geometry = PDFPageTextGeometry(line.chars, {}, {})
    updated = repair_unicode_error_lines([line], line.chars, geometry, 0, (10, 10), {9}, count(), lambda batch: {0: response})
    if response.strip() == "?":
        assert updated is None and line.chars is geometry.chars and line.chars[0] is char
        assert line.layout_glyph_ranges == b"before"
    assert line.text == " ".join(response.splitlines()).strip()
    assert (line.note_marker_value, line.numbered_heading_start) == (marker, heading)


def _glyphs(values: list[str] | str) -> list[Char]:
    """构造固定字宽的原始字形，每个字形均保留独立的来源索引。"""
    return [
        Char(char=c, char_idx=i, source_indices=(i,), bbox=Bbox([5 * i, 0, 5 * (i + 1), 10]), font={}, rotation=0)
        for i, c in enumerate(values)
    ]


def test_demo2_visible_error_at_start_of_formula() -> None:
    """第三页公式行首的换页符有真实墨迹；候选裁框和替换字形都应覆盖它。"""
    with PDFDocument(str(SAMPLE.with_name("demo2.pdf"))) as document:
        snapshot = document._extract_native_page(2)
        size = snapshot.page_size
        geometry, records = snapshot.native_text.prepare_visual_evidence(size, snapshot.rotation, (0.0, 90.0, 270.0))
        errors = snapshot.native_text.unicode_map_error_indices
        lines = _build_native_line_items_from_records(records, size)
    line = next(line for line in lines if line.text == "Di-1" and line.chars[0]["char"] == "\x0c")
    glyph = line.chars[0]
    assert glyph["char_idx"] in errors
    ink = geometry.tight_bboxes[glyph["char_idx"]]
    repair = Mock(return_value={0: "VWXYZ"})
    repair_unicode_error_lines([line], geometry.chars, geometry, 2, size, errors, count(), repair)
    repair.assert_called_once()
    (candidate,) = repair.call_args.args[0]
    assert candidate.bbox[0] <= ink[0] < ink[2] <= candidate.bbox[2]
    assert candidate.bbox[1] <= ink[1] < ink[3] <= candidate.bbox[3]
    assert line.chars[0] == dict(glyph, char="V")


@pytest.mark.parametrize(
    ("old", "text", "expected"),
    [
        ("AB?CD!", "AxBYYCD", ["Ax", "B", "YY", "C", "D", ""]),
        ("?B", "x?By", ["x?", "By"]),
        ("? ?!", "ab!", ["a", "", "b", "!"]),
        ("? ?", "x", ["x", "", ""]),
        ("? ?!", "12345!", ["1", "", "2345", "!"]),
        ("a b", "a-b", ["a", "-", "b"]),
        ("a?b", "a?xb", ["a", "?x", "b"]),
    ],
)
def test_edit_spans_keep_source_slots(old, text, expected) -> None:
    """检查插入、删除、长短替换和空白分配；未改文字的字符对象可直接复用。"""
    chars = _glyphs(old)
    line = _LineItem(old, (0, 0, 40, 10), 0, 0, chars=chars)
    result = repair_unicode_error_lines(
        [line], chars, PDFPageTextGeometry(chars, {}, {}), 0, (40, 10), {0}, count(), lambda _: {0: text}
    )
    assert [c["char"] for c in result.chars] == expected
    for original, updated, value in zip(chars, result.chars, expected, strict=True):
        assert updated == dict(original, char=value)
        assert (updated is original) == (original["char"] == value)


def test_multichar_glyph_preserves_form_membership() -> None:
    """连字属于 Form、问号属于页面时，整行替换后仍各自保留原始来源。"""
    old = _glyphs(["fi", "?"])
    line = _LineItem("fi?", (0, 0, 10, 10), 0, 0, chars=old)
    members = frozenset({0})
    assert not form_owns_line(line, members)
    result = repair_unicode_error_lines(
        [line], old, PDFPageTextGeometry(old, {}, {}), 0, (10, 10), {1}, count(), lambda _: {0: "fix"}
    )
    assert result.chars[0] is old[0]
    assert result.chars[1] == dict(old[1], char="x")
    assert not form_owns_line(line, members)


def test_projected_table_keeps_source_row_order() -> None:
    """紧邻的下一行在修复后仍按 PDF 原始索引投影，并保留其四格缩进。"""
    chars = _glyphs("Test ?B")
    chars[-1]["bbox"] = Bbox([20, 11, 25, 21])
    line = _LineItem("Test ?", (0, 0, 30, 10), 0, 0, chars=chars[:-1])
    box = (0, 0, 30, 21)
    assert project_pdf_table_text(chars, box) == "Test ?\n    B"
    result = repair_unicode_error_lines(
        [line], chars, PDFPageTextGeometry(chars, {}, {}), 0, (30, 21), {5}, count(), lambda _: {0: "Test A"}
    )
    assert project_pdf_table_text(result.chars, box) == "Test A\n    B"


def test_repeated_suffix_keeps_bold_on_replaced_glyph() -> None:
    """问号变成与后缀相同的字母时，保留其原字框和粗体。"""
    chars = _glyphs("abc?d")
    chars[3]["font"] = {"name": "Helvetica-Bold", "weight": 700}
    line = _LineItem("abc?d", (0, 0, 25, 10), 0, 0, chars=chars)
    result = repair_unicode_error_lines(
        [line], chars, PDFPageTextGeometry(chars, {}, {}), 0, (25, 10), {3}, count(), lambda _: {0: "abcdd"}
    )
    assert result.chars[3] == dict(chars[3], char="d")
    assert all(result.chars[i] is chars[i] for i in (0, 1, 2, 4))


def test_repaired_word_keeps_bold_styles() -> None:
    """三个粗体错字相邻普通正文时，修复后的样式区间仍只覆盖该词。"""
    chars = _glyphs("one ??? three")
    for char in chars[4:7]:
        char["font"] = {"name": "Helvetica-Bold", "weight": 700}
    line = _LineItem("one ??? three", (0, 0, 65, 10), 0, 0, chars=chars)
    repair_unicode_error_lines(
        [line], chars, PDFPageTextGeometry(chars, {}, {}), 0, (65, 10), {4, 5, 6}, count(), lambda _: {0: "one two three"}
    )
    (styled,) = detect_pdf_text_style_lines([line], [])
    assert [styled.text[r.start : r.end] for r in styled.style_ranges if "bold" in r.styles] == ["two"]


def test_repaired_question_mark_refreshes_paragraph_terminal() -> None:
    """原问号构成的句末证据随校正为字母而失效。"""
    chars = _glyphs("item?")
    line = _LineItem("item?", (0, 0, 25, 10), 0, 0, chars=chars, paragraph_terminal=True)
    repair_unicode_error_lines(
        [line], chars, PDFPageTextGeometry(chars, {}, {}), 0, (25, 10), {4}, count(), lambda _: {0: "items"}
    )
    assert line.text == "items" and line.paragraph_terminal is False
