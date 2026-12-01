"""第三轮真实原件验收：断言成员、段界和类型，不依赖修改后块编号。"""

from functools import lru_cache
import hashlib
import json
from pathlib import Path
import re

import pytest

from docvortex.analyzers.native import PdfModel
from docvortex.document.pdf import PDFDocument
from docvortex.postprocess.pages import model_json_to_pages
from docvortex.schema import ModelJson
from tools.review_flash_annotations import visible

ROOT = Path(__file__).parents[2]
MANIFEST = json.loads((ROOT / "tests/fixtures/flash_round3_annotations.json").read_text(encoding="utf-8"))


@lru_cache(maxsize=2)
def _model(name):
    """完整读取带指纹的原件，保留跨页字体和参考文献上下文。"""
    document = next(d for d in MANIFEST["documents"] if d["name"] == name)
    data = (ROOT / document["path"]).read_bytes()
    assert hashlib.sha256(data).hexdigest() == document["sha256"]
    with PDFDocument(data) as pdf:
        return PdfModel().predict(pdf)


def _starting(name, page, prefix):
    """按可见文字前缀定位唯一块。"""
    blocks = [b for b in _model(name)[page - 1] if visible(b["content"]).startswith(prefix)]
    assert len(blocks) == 1, (name, page, prefix, [(b["type"], visible(b["content"])) for b in blocks])
    return blocks[0]


@pytest.mark.parametrize(
    "name,page,prefix,kind",
    [
        ("dual_caption", 1, "Anorexia, involuntary", "text"),
        ("dual_caption", 10, "intake,", "text"),
        ("dual_caption", 15, "TNF-α", "text"),
        ("dual_caption", 15, "Hydrazine sulfate", "text"),
        ("dual_caption", 15, "Anabolic steroids", "text"),
        ("dual_caption", 16, "antidepressant drugs", "text"),
        ("dual_caption", 16, "Assessment of the patient", "text"),
        ("dual_caption", 5, "Hypermetabolism", "paragraph_title"),
        ("dual_caption", 8, "Altered Protein Metabolism", "paragraph_title"),
        ("dual_caption", 11, "Cyproheptadine and Other Antiserotonergic Drugs", "paragraph_title"),
        ("dual_caption", 10, "Glucocorticoids", "paragraph_title"),
        ("dual_caption", 12, "Branched-chain Amino Acids", "paragraph_title"),
        ("dual_caption", 12, "Prokinetic Agents", "paragraph_title"),
        ("dual_caption", 12, "Eicosapentanoic Acid", "paragraph_title"),
        ("dual_caption", 15, "Others", "paragraph_title"),
        ("dual_caption", 15, "Nutritional, Psychological,", "paragraph_title"),
        ("fix", 1, "Demonstrating a Long-Coherence", "doc_title"),
        ("fix", 1, "1 AWS Center", "text"),
        ("fix", 10, "APPENDIX E:", "paragraph_title"),
        ("fix", 11, "APPENDIX F:", "paragraph_title"),
        ("fix", 11, "We show in Fig. 9", "text"),
        ("fix", 12, "APPENDIX G:", "paragraph_title"),
        ("fix", 12, "APPENDIX H:", "paragraph_title"),
        ("fix", 12, "APPENDIX I:", "paragraph_title"),
        ("fix", 16, "b. Thermal Johnson", "paragraph_title"),
        ("fix", 16, "Our flux lines", "text"),
    ],
)
def test_titles_and_explicit_paragraph_boundaries(name, page, prefix, kind):
    """真标题与机构、正文分别归类，缩进新段保留独立起点。"""
    exact = [block for block in _model(name)[page - 1] if visible(block["content"]) == prefix]
    block = exact[0] if len(exact) == 1 else _starting(name, page, prefix)
    assert block["type"] == kind


@pytest.mark.parametrize("name", ["dual_caption"])
def test_indented_paragraph_first_word_has_one_owner_and_matching_bounds(name):
    """段首宽空格拆开的单词完整回到本段，文字及行框不再残留在上一段。"""
    previous = _starting(name, 10, "Prednisolone,")
    current = _starting(name, 10, "Prescribing an intermediate-acting")
    assert visible(previous["content"]).endswith("day.")
    assert sum(visible(block["content"]).count("Prescribing") for block in _model(name)[9]) == 1
    assert previous["bbox"][3] < current["bbox"][1]
    assert max(line["bbox"][3] for line in previous["lines"]) < min(line["bbox"][1] for line in current["lines"])
    pages = model_json_to_pages(
        ModelJson(
            pages=_model(name),
            page_index_map=[],
            metadata={"file_suffix": "pdf", "producer": {"name": "docvortex", "version": "test"}},
        )
    )
    public = [block for block in pages[9].blocks if getattr(block, "type", None) == "text"]
    result = next(block for block in public if visible(block.model_dump(mode="json")["content"]).startswith("Prescribing"))
    assert not result.continues_prev


@pytest.mark.parametrize("name", ["dual_caption"])
def test_small_multiline_heading_is_one_complete_title_band(name):
    """已确认的双行小标题保持一个块，不能在语义行连接时再次拆分。"""
    block = _starting(name, 15, "Nutritional, Psychological,")
    assert block["type"] == "paragraph_title"
    assert visible(block["content"]).endswith("Behavioral Therapies")
    assert not any(visible(item["content"]) == "Therapies" for item in _model(name)[14])


@pytest.mark.parametrize(
    "name,page,prefix,tail",
    [
        ("dual_caption", 1, "Anorexia, involuntary", "development of cachexia."),
        ("dual_caption", 2, "were approximately", "potassium concentration."),
        ("dual_caption", 17, "If there is associated", "support."),
        ("fix", 10, "The dual-rail qubit calibration", "Spectroscopically"),
        ("fix", 12, "The ancilla qubit’s frequency", "kHz."),
        ("fix", 13, "The second leakage mechanism", "by j11i"),
        ("fix", 18, "Rewriting in terms", " d "),
    ],
)
def test_continuous_body_members_are_not_split(name, page, prefix, tail):
    """同行碎片、数学起始续行和短尾仍属于原来的正文段落。"""
    block = _starting(name, page, prefix)
    assert block["type"] == "text"
    assert tail in visible(block["content"])


@pytest.mark.parametrize("name", ["dual_caption"])
def test_mixed_columns_do_not_turn_body_into_reference_rows(name):
    """同页双栏正文与三栏参考区各用自己的范围和行序。"""
    prefixes = ["trials,", "We need to define", "The outcomes of drug studies", "Effective communication"]
    blocks = [_starting(name, 17, prefix) for prefix in prefixes]
    assert all(block["type"] == "text" for block in blocks)
    assert len({id(block) for block in blocks}) == 4
    page = _model(name)[16]
    assert page.index(_starting(name, 17, "Furthermore,")) < page.index(blocks[0])
    assert not any(block["type"] == "page_footnote" for block in _model(name)[16])


@pytest.mark.parametrize(
    "name,first,last,pattern,count",
    [
        ("dual_caption", 17, 20, r"(?<![\w])([0-9]{1,3})[.]\s*(?=[A-Z])", 154),
        ("fix", 19, 21, r"\[([0-9]{1,3})\]", 58),
    ],
)
def test_each_numbered_reference_has_one_entry(name, first, last, pattern, count):
    """新编号不能被前条吞入，条目中的字体改变不能生出假标题。"""
    numbers = []
    for page in _model(name)[first - 1 : last]:
        for block in page:
            text = visible(block["content"])
            found = [int(value) for value in re.findall(pattern, text)]
            if not found or not re.match(pattern, text):
                continue
            assert block["type"] == "text", text
            numbers.append(found[0])
    assert sorted(numbers) == list(range(1, count + 1))
    for page in _model(name)[first - 1 : last]:
        for block in page:
            if block["type"] == "paragraph_title":
                assert visible(block["content"]).strip().casefold() == "references"
    if name == "fix":
        assert [sum(block["type"] == "text" for block in page) for page in _model(name)[19:21]] == [30, 8]


@pytest.mark.parametrize(
    "page,region",
    [
        (9, (0.515, 0.258, 0.913, 0.318)),
        (9, (0.630, 0.788, 0.913, 0.816)),
        (13, (0.161, 0.612, 0.484, 0.647)),
        (13, (0.215, 0.692, 0.484, 0.721)),
        (14, (0.515, 0.873, 0.913, 0.904)),
        (15, (0.143, 0.872, 0.484, 0.904)),
        (16, (0.634, 0.146, 0.913, 0.172)),
        (17, (0.195, 0.456, 0.484, 0.487)),
        (18, (0.085, 0.336, 0.484, 0.388)),
    ],
)
@pytest.mark.parametrize("name", ["fix"])
def test_complete_display_equation_owns_number_and_fragments(name, page, region):
    """从源页字形确定的数学区域只被一个完整公式认领，正文不能覆盖公式。"""
    blocks = _model(name)[page - 1]
    matches = [
        b
        for b in blocks
        if b["type"] == "equation"
        and all(b["bbox"][i] <= region[i] + 0.004 if i < 2 else b["bbox"][i] >= region[i] - 0.004 for i in range(4))
    ]
    assert len(matches) == 1, (page, region, [(b["type"], b["bbox"]) for b in blocks])
    for block in blocks:
        if block["type"] not in {"text", "paragraph_title"}:
            continue
        b = block["bbox"]
        overlap = max(0, min(b[2], region[2]) - max(b[0], region[0])) * max(0, min(b[3], region[3]) - max(b[1], region[1]))
        assert overlap < 0.0001, (page, visible(block["content"]), b)


@pytest.mark.parametrize("name", ["dual_caption"])
def test_table_note_is_external_and_unique(name):
    """外围横线以内的说明文字仍为表注，不进入 HTML 单元格或投影表体。"""
    page = _model(name)[4]
    table = next(b for b in page if b["type"] == "table")
    note = _starting(name, 5, "*There are several reports")
    assert note["type"] == "footnote"
    assert "There are several reports" not in visible(table["content"])
    assert table["bbox"][3] < note["bbox"][1]
    assert "Increased size" in visible(note["content"])


@pytest.mark.parametrize(
    "name,page,prefix,tail",
    [
        ("dual_caption", 4, "A simplified model", "CNTF"),
        ("dual_caption", 6, "The potential modalities", "site"),
        ("fix", 17, "FIG. 16.", "fit uncertainty"),
    ],
)
def test_full_caption_band_keeps_first_line_and_followers(name, page, prefix, tail):
    """图上编号和图下说明各自完整，首行粗体和公式角标不会切断图注。"""
    block = _starting(name, page, prefix)
    assert block["type"] == "caption"
    assert tail in visible(block["content"])


@pytest.mark.parametrize(
    "prefix,markers",
    [
        ("Glucocorticoids", "F A"),
        ("Thalidomide", "A"),
        ("Branched-chain amino acids", "E F"),
        ("Eicosapentanoic acid", "D E A"),
        ("Hydrazine sulfate", "C"),
    ],
)
@pytest.mark.parametrize("name", ["dual_caption"])
def test_legend_names_and_symbols_keep_same_row(name, prefix, markers):
    """药名及其同行圈字母作为一个图注释行输出。"""
    block = _starting(name, 6, prefix)
    assert block["type"] == "footnote"
    assert visible(block["content"]).endswith(markers)


@pytest.mark.parametrize("name", ["dual_caption"])
def test_public_pages_keep_reference_boundaries_and_legend_ownership(name):
    """公共转换消费临时证据后保留段界、跨栏续项及完整图注释归属。"""
    pages = model_json_to_pages(
        ModelJson(
            pages=_model(name),
            page_index_map=[],
            metadata={"file_suffix": "pdf", "producer": {"name": "docvortex", "version": "test"}},
        )
    )
    values = [page.model_dump(mode="json") for page in pages]
    encoded = json.dumps(values, ensure_ascii=False)
    assert "_reference_start" not in encoded and "_paragraph_boundary" not in encoded
    image = next(block for block in values[5]["blocks"] if block["type"] == "image")
    notes = [block for block in image["content"] if block["type"] == "image_footnote"]
    assert any(visible(block["content"]).startswith("Glucocorticoids") for block in notes)
    assert any(visible(block["content"]).endswith("D E A") for block in notes)
    labels = [visible(block["content"]) for block in notes]
    assert labels.index("Second-line treatments") < labels.index("Cannabinoids F")
    assert labels.index("Melatonin A") < labels.index("Thalidomide A")
    assert labels.index("Others") < labels.index("Anabolic steroids E")
    for page in values[16:]:
        for block in page["blocks"]:
            if re.match(r"^\d{1,3}[.]", visible(block.get("content"))):
                assert not block.get("continues_prev"), visible(block["content"])
    continuations = [block for page in values[17:] for block in page["blocks"] if block.get("continues_prev")]
    assert continuations
