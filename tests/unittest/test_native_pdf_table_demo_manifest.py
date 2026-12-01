"""验证 demo/pdfs 少线表高置信门的可移植真实文档真值。"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

import pytest
from bs4 import BeautifulSoup

from docvortex.analyzers.native import PdfModel
from docvortex.analyzers.native.pdf._table_recovery import (
    NativeTableInput,
    coerce_native_table_rectangles,
    coerce_native_table_rules,
    recover_native_pdf_table,
)
from docvortex.analyzers.native.pdf._table_recovery.engine import diagnose_native_pdf_table
from docvortex.document.pdf._document import PDFDocument

_PROJECT_ROOT = Path(__file__).parents[2]
_MANIFEST_PATH = _PROJECT_ROOT / "tests" / "fixtures" / "native_pdf_table_demo_manifest.json"

# 每份原件实测的表格总数、HTML 数和投影数。
EXPECTED_DOCUMENT_COUNTS = {
    "2407.00079v4_origi-10.pdf": (0, 0, 0),
    "IEBM_A_2667169_O-5.pdf": (0, 0, 0),
    "caibao1.pdf": (20, 19, 1),
    "demo1.pdf": (5, 5, 0),
    "demo2.pdf": (2, 2, 0),
    "demo3.pdf": (9, 9, 0),
    "demo4.pdf": (1, 1, 0),
    "demo6.pdf": (0, 0, 0),
    "mixed_elements_pages_03_06.pdf": (1, 1, 0),
    "mixed_elements_pages_07_10.pdf": (2, 2, 0),
    "mixed_elements_pages_11_15.pdf": (1, 1, 0),
    "mixed_elements_pages_39_40.pdf": (0, 0, 0),
    "small_ocr.pdf": (0, 0, 0),
    "中文论文.pdf": (3, 1, 2),
    "中文论文2.pdf": (2, 2, 0),
    "中文论文3.pdf": (0, 0, 0),
    "中文论文4.pdf": (5, 5, 0),
}


def _is_html_table(content: object) -> bool:
    """判断表体是否采用 Native HTML 输出。"""

    return isinstance(content, str) and content.lstrip().lower().startswith("<table")


def _html_shape(content: str) -> tuple[int, int]:
    """计算 HTML 表格的物理行数和最大展开列数。"""

    soup = BeautifulSoup(content, "html.parser")
    rows = soup.find_all("tr")
    cols = max(
        (sum(max(1, int(cell.get("colspan", 1))) for cell in row.find_all(["td", "th"], recursive=False)) for row in rows),
        default=0,
    )
    return len(rows), cols


def _html_cell_truth(content: str) -> list[dict[str, Any]]:
    """把 HTML 单元格展开为带网格位置和 span 的稳定记录。"""

    soup = BeautifulSoup(content, "html.parser")
    occupied: set[tuple[int, int]] = set()
    records: list[dict[str, Any]] = []
    for row_index, row in enumerate(soup.find_all("tr")):
        col_index = 0
        for cell in row.find_all(["td", "th"], recursive=False):
            while (row_index, col_index) in occupied:
                col_index += 1
            rowspan = max(1, int(cell.get("rowspan", 1)))
            colspan = max(1, int(cell.get("colspan", 1)))
            records.append(
                {
                    "row": row_index,
                    "col": col_index,
                    "rowspan": rowspan,
                    "colspan": colspan,
                    "text": cell.get_text(),
                }
            )
            for covered_row in range(row_index, row_index + rowspan):
                for covered_col in range(col_index, col_index + colspan):
                    occupied.add((covered_row, covered_col))
            col_index += colspan
    return records


def _native_table_input(
    document: PDFDocument,
    target: dict[str, Any],
) -> NativeTableInput:
    """按归一化真值 bbox 构造共享 Native Table 输入。"""

    page = document[target["page_index"]]
    width, height = page.size
    left, top, right, bottom = target["bbox"]
    return NativeTableInput(
        table_bbox=(
            left * width,
            top * height,
            right * width,
            bottom * height,
        ),
        page_size=page.size,
        angle=int(target.get("angle", 0) or 0),
        chars=tuple(page.get_chars()),
        drawing_lines=coerce_native_table_rules(page.get_drawing_lines()),
        rectangles=coerce_native_table_rectangles(page.get_path_infos()),
    )


def _load_manifest() -> dict[str, Any]:
    """读取仓库相对路径的 demo 少线表真值。"""

    return json.loads(_MANIFEST_PATH.read_text(encoding="utf-8"))


@pytest.mark.parametrize("pdf_name", sorted(EXPECTED_DOCUMENT_COUNTS))
def test_demo_sparse_table_confidence_manifest(pdf_name: str) -> None:
    """逐份核对实测表格数量、逐格真值和保守回退。"""
    manifest = _load_manifest()
    pdf_path = _PROJECT_ROOT / manifest["source_root"] / pdf_name
    targets = [target for target in manifest["tables"] if target["file"] == pdf_name]
    observed_tables = observed_html = observed_projection = 0
    assert pdf_path.is_file()
    with PDFDocument(pdf_path.read_bytes()) as pdf_document:
        model_list = PdfModel().predict(pdf_document)
        for page in model_list:
            for block in page:
                if block.get("type") != "table":
                    continue
                observed_tables += 1
                if _is_html_table(block.get("content")):
                    observed_html += 1
                else:
                    observed_projection += 1
        for target in targets:
            page_index = target["page_index"]
            page_tables = [block for block in model_list[page_index] if block.get("type") == "table"]
            block = page_tables[target["table_index"]]
            assert block["bbox"] == target["bbox"]
            content = block["content"]
            assert hashlib.sha256(content.encode("utf-8")).hexdigest() == target["content_sha256"]
            table_input = _native_table_input(
                pdf_document,
                target,
            )
            if target["expected_output"] == "html":
                assert _is_html_table(content)
                assert _html_shape(content) == (
                    target["rows"],
                    target["cols"],
                )
                assert _html_cell_truth(content) == target["cell_truth"]
                result = recover_native_pdf_table(table_input)
                assert result is not None
                assert result.source == target["expected_source"]
            else:
                assert not _is_html_table(content)
                assert recover_native_pdf_table(table_input) is None
                diagnostics = diagnose_native_pdf_table(table_input)
                multiline_attempt = diagnostics["sparse_multiline_attempts"][0]
                assert multiline_attempt["first_rejection_gate"] == target["rejection_reason"]

    assert (observed_tables, observed_html, observed_projection) == EXPECTED_DOCUMENT_COUNTS[pdf_name]


def test_demo_sparse_table_confidence_manifest_inventory_and_totals() -> None:
    """核对原件清单、逐项真值归属以及分类数量之和。"""
    manifest = _load_manifest()
    source_root = _PROJECT_ROOT / manifest["source_root"]
    totals = manifest["totals"]
    assert sorted(p.name for p in source_root.glob("*.pdf")) == sorted(EXPECTED_DOCUMENT_COUNTS)
    assert len(EXPECTED_DOCUMENT_COUNTS) == totals["documents"]
    tables, html, projection = zip(*EXPECTED_DOCUMENT_COUNTS.values(), strict=True)
    assert sum(tables) == totals["tables"]
    assert sum(html) == totals["expected_html"]
    assert sum(projection) == totals["expected_projection"]
    assert all(target["file"] in EXPECTED_DOCUMENT_COUNTS for target in manifest["tables"])
