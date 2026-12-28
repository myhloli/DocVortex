"""以冻结 Python 算法验证电子表格 Rust 区域、评分、筛选和真实入口。"""

from __future__ import annotations

from dataclasses import dataclass
from io import BytesIO
import random
from zipfile import ZipFile

import pytest

from _native_nonpdf_golden import nonpdf_golden, public_evidence
from docvortex._compute_backend import get_native


@dataclass(frozen=True)
class _Case:
    """独立描述起点、连接位置、语义原点和合并跨度，不预先合并四类信息。"""

    name: str
    starts: tuple[tuple[int, int], ...] = ()
    points: tuple[tuple[int, int], ...] = ()
    rectangles: tuple[tuple[int, int, int, int], ...] = ()
    semantic: tuple[tuple[int, int], ...] = ()
    spans: tuple[tuple[int, int, int, int], ...] = ()
    max_row: int = 5
    max_col: int = 5


def _native_regions(regions) -> list[tuple[list[tuple[int, int]], tuple[int, int, int, int]]]:
    """保留 Rust 区域顺序并拒绝重复 cells，仅消除集合内部无意义的次序差异。"""
    result = []
    for cells, bounds in regions:
        normalized = [tuple(point) for point in cells]
        assert len(normalized) == len(set(normalized))
        assert len(bounds) == 4
        result.append((sorted(normalized), tuple(bounds)))
    return result


def _assert_float_exact(actual: float, expected: float) -> None:
    """比较 Python 浮点的精确十六进制表示，禁止容差掩盖 0.15 选择边界差异。"""
    assert type(actual) is float
    assert actual.hex() == expected.hex()


def _assert_trace_exact(actual: tuple, expected: tuple) -> None:
    """逐项检查最终选择及三档候选，避免只比较最终 bbox 漏掉中间语义变化。"""
    gap, penalty, regions, kept, candidates = actual
    expected_gap, expected_penalty, expected_regions, expected_kept, expected_candidates = expected
    assert gap == expected_gap
    _assert_float_exact(penalty, expected_penalty)
    assert _native_regions(regions) == _native_regions(expected_regions)
    assert list(kept) == expected_kept
    assert len(candidates) == len(expected_candidates) == 3
    for candidate, expected_candidate in zip(candidates, expected_candidates, strict=True):
        current_gap, current_penalty, current_regions, summary = candidate
        reference_gap, reference_penalty, reference_regions, reference_summary = expected_candidate
        assert current_gap == reference_gap
        _assert_float_exact(current_penalty, reference_penalty)
        assert _native_regions(current_regions) == _native_regions(reference_regions)
        assert summary.keys() == reference_summary.keys()
        for field, value in reference_summary.items():
            if isinstance(value, float):
                _assert_float_exact(summary[field], value)
            else:
                assert type(summary[field]) is int
                assert summary[field] == value


def _named_cases() -> list[_Case]:
    """构造针对既有契约的反例，刻意分离起点、连接、语义及跨度。"""
    dense = tuple((row, col) for row in range(4) for col in range(5))
    return [
        _Case("empty-domain", max_row=-1, max_col=-1),
        _Case("empty-starts-have-unvisited-content", points=((1, 1),), semantic=((1, 1),)),
        _Case("unconditional-noncontent-seed", starts=((2, 2),)),
        _Case(
            "duplicate-input-facts-do-not-double-count",
            starts=((0, 0), (0, 0)),
            points=((0, 0), (0, 0), (0, 1)),
            rectangles=((0, 0, 0, 1), (0, 0, 0, 1)),
            semantic=((0, 0), (0, 0)),
            max_row=0,
            max_col=1,
        ),
        _Case("empty-semantic-merged-singleton", starts=((2, 2),), points=((2, 2),), spans=((2, 2, 3, 2),)),
        _Case(
            "two-ghost-seeds-share-global-visited-content",
            starts=((0, 0), (0, 2)),
            points=((0, 1),),
            semantic=((0, 1),),
            max_row=0,
            max_col=2,
        ),
        _Case(
            "bbox-semantic-point-is-not-a-connected-cell",
            starts=((0, 0),),
            points=((0, 0), (0, 1), (1, 1)),
            semantic=((0, 0), (1, 0)),
            max_row=1,
            max_col=1,
        ),
        _Case(
            "merge-only-island-does-not-seed",
            starts=((0, 0),),
            points=((0, 0),),
            rectangles=((4, 5, 4, 5),),
            semantic=((0, 0),),
            spans=((4, 4, 2, 2),),
        ),
        _Case(
            "preserve-unsorted-and-duplicate-seeds",
            starts=((4, 4), (0, 0), (4, 4), (4, 5)),
            points=((0, 0), (4, 4), (4, 5)),
            semantic=((0, 0), (4, 4)),
        ),
        _Case(
            "overlapping-and-clipped-semantic-spans",
            starts=((0, 0),),
            rectangles=((0, 2, 0, 3), (1, 2, 1, 3)),
            semantic=((0, 0), (1, 1), (2, 3)),
            spans=((0, 0, 3, 3), (1, 1, 4, 4), (2, 3, 2, 3)),
            max_row=2,
            max_col=3,
        ),
        _Case(
            "side-by-side-row-overlap",
            starts=((0, 0), (0, 5)),
            rectangles=((0, 3, 0, 0), (0, 3, 5, 5)),
            semantic=((0, 0), (0, 5), (3, 0), (3, 5)),
            max_row=3,
            max_col=5,
        ),
        _Case(
            "two-interior-separators",
            starts=((0, 0), (3, 0)),
            points=((0, 0), (3, 0)),
            semantic=((0, 0), (3, 0)),
            max_row=3,
            max_col=0,
        ),
        _Case("sparse-ratio-exact-035", starts=((0, 0),), points=dense, semantic=dense[:13], max_row=3, max_col=4),
        _Case("sparse-ratio-over-035", starts=((0, 0),), points=dense, semantic=dense[:12], max_row=3, max_col=4),
        _Case(
            "span-does-not-expand-region-bounds", starts=((1, 1),), points=((1, 1),), semantic=((1, 1),), spans=((1, 1, 5, 5),)
        ),
        _Case(
            "negative-seed-can-reach-bounded-content",
            starts=((-1, 0),),
            points=((0, 0), (1, 0)),
            semantic=((-1, 0), (1, 0)),
            max_row=1,
            max_col=0,
        ),
        _Case("positive-outside-seed-stays-present", starts=((8, 9),), semantic=((8, 9),), max_row=2, max_col=2),
        _Case("nonempty-start-with-empty-bounds", starts=((0, 0),), semantic=((0, 0),), max_row=-1, max_col=-1),
        _Case(
            "large-coordinate-small-bbox",
            starts=((2**52, 2**52),),
            rectangles=((2**52, 2**52 + 2, 2**52, 2**52 + 3),),
            semantic=((2**52, 2**52), (2**52 + 2, 2**52 + 3)),
            spans=((2**52, 2**52, 2, 2),),
            max_row=2**52 + 2,
            max_col=2**52 + 3,
        ),
    ]


def _random_cases() -> list[_Case]:
    """用固定种子独立生成稀疏、密集、合并和无语义形态，规模限制在小网格内。"""
    rng = random.Random(20261025)
    cases = []
    for index in range(96):
        rows, cols = rng.randint(1, 9), rng.randint(1, 10)
        row_offset, col_offset = rng.choice((0, 0, 7)), rng.choice((0, 0, 11))
        coordinates = [(row_offset + row, col_offset + col) for row in range(rows) for col in range(cols)]
        density = (0.08, 0.25, 0.65, 0.95)[index % 4]
        points = [point for point in coordinates if rng.random() < density]
        rectangles = []
        spans = {}
        for _ in range(rng.randint(0, 3)):
            row, col = rng.choice(coordinates)
            row_end = min(row + rng.randint(0, 3), row_offset + rows - 1)
            col_end = min(col + rng.randint(0, 3), col_offset + cols - 1)
            rectangles.append((row, row_end, col, col_end))
            spans[(row, col)] = (row_end - row + 1, col_end - col + 1)
        semantic = [point for point in coordinates if rng.random() < density * 0.7]
        if index % 7 == 0:
            semantic = []
        for point in rng.sample(coordinates, min(len(coordinates), rng.randint(0, 3))):
            spans[point] = (rng.randint(1, 5), rng.randint(1, 5))
        starts = [point for point in points if rng.random() < 0.65]
        if index % 3 == 0:
            starts.append(rng.choice(coordinates))
        if index % 5 == 0:
            rng.shuffle(starts)
        if starts and index % 4 == 0:
            starts.insert(rng.randrange(len(starts) + 1), rng.choice(starts))
        cases.append(
            _Case(
                f"seed-20261025-{index:02d}",
                starts=tuple(starts),
                points=tuple(points),
                rectangles=tuple(rectangles),
                semantic=tuple(semantic),
                spans=tuple((row, col, row_span, col_span) for (row, col), (row_span, col_span) in spans.items()),
                max_row=row_offset + rows - 1,
                max_col=col_offset + cols - 1,
            )
        )
    return cases


_CASES = _named_cases() + _random_cases()


@pytest.mark.parametrize("case", _CASES, ids=[case.name for case in _CASES])
def test_native_candidate_trace_matches_frozen_python_exactly(case: _Case) -> None:
    """逐阶段对照每档连接集合、bbox、全部评分指标、精确浮点及最终筛选。"""
    actual = get_native().spreadsheet_select_regions(
        case.starts, case.points, case.rectangles, case.semantic, case.spans, case.max_row, case.max_col, diagnostics=True
    )
    _assert_trace_exact(actual, nonpdf_golden()["regions"][case.name][0])


@pytest.mark.parametrize("case", _CASES, ids=[case.name for case in _CASES])
@pytest.mark.parametrize("gap", [-3, -1, 0, 1, 2, 5])
def test_native_fixed_gap_preserves_seed_order_cells_and_bounds(case: _Case, gap: int) -> None:
    """固定 gap 独立核对 BFS，包含负 gap、重复起点、越界起点和非内容起点。"""
    expected = nonpdf_golden()["regions"][case.name][1][str(gap)]
    actual = get_native().spreadsheet_discover_regions(
        case.starts, case.points, case.rectangles, case.max_row, case.max_col, gap
    )
    assert _native_regions(actual) == _native_regions(expected)


@pytest.mark.parametrize(
    "semantic_sets",
    [
        [],
        [[], []],
        [[(1, 1)], [(1, 1)]],
        [[], [(1, 1)], [(2, 2)], [(1, 1), (2, 2)]],
        [[(0, 0), (1, 1)], [(1, 1)], [(0, 0), (1, 1)]],
        [[(0, 0), (0, 0)], [(2, 2)], []],
    ],
)
def test_native_strict_semantic_subset_keeps_equal_sets_and_order(semantic_sets) -> None:
    """空集合与相等集合只按严格包含判定，重复坐标不改变语义集合及保留顺序。"""
    sets = list(map(set, semantic_sets))
    expected = [index for index, points in enumerate(sets) if not any(points < other for other in sets)]
    assert get_native().spreadsheet_keep_maximal_semantic_sets(semantic_sets) == expected


def test_native_strict_semantic_subset_matches_fixed_seed_set_families() -> None:
    """独立生成有重复、包含与交叉的集合族，避免筛选测试只覆盖嵌套链。"""
    rng = random.Random(2026102501)
    coordinates = [(row, col) for row in range(4) for col in range(5)]
    for _ in range(60):
        families = [rng.sample(coordinates, rng.randint(0, 12)) for _ in range(rng.randint(0, 12))]
        if families:
            families.append(list(rng.choice(families)))
        sets = list(map(set, families))
        expected = [index for index, points in enumerate(sets) if not any(points < other for other in sets)]
        assert get_native().spreadsheet_keep_maximal_semantic_sets(families) == expected


def test_native_large_sparse_bbox_scores_without_materializing_dense_mask() -> None:
    """用一万余连接格包围六千余万槽位，按冻结的空白比例与惩罚值检查评分。"""
    size = 8192
    points = [(row, row) for row in range(size)] + [(row, row + 1) for row in range(size - 1)]
    semantic = [(0, 0), (size - 1, size - 1)]
    result = get_native().spreadsheet_select_regions([(0, 0)], points, [], semantic, [], size - 1, size - 1, diagnostics=True)
    gap, penalty, regions, kept, candidates = result
    blank_ratio = 1.0 - 2 / (size * size)
    expected_summary = {
        "real_singleton_ratio": 0.0,
        "weighted_blank_ratio": (size * size * blank_ratio) / (size * size),
        "interior_blank_line_ratio": 1.0,
        "sparse_large_table_ratio": 1.0,
        "severe_separator_count": 1,
        "row_overlap_excess_ratio": 0.0,
    }
    expected_penalty = 10.499999985098839
    assert gap == 1
    assert list(kept) == [0]
    _assert_float_exact(penalty, expected_penalty)
    assert _native_regions(regions) == [(sorted(points), (0, size - 1, 0, size - 1))]
    assert len(candidates) == 3
    for (candidate_gap, candidate_penalty, candidate_regions, summary), expected_gap in zip(candidates, (0, 1, 2), strict=True):
        assert candidate_gap == expected_gap
        assert summary == expected_summary
        for field, value in expected_summary.items():
            if isinstance(value, float):
                _assert_float_exact(summary[field], value)
        _assert_float_exact(candidate_penalty, expected_penalty)
        assert _native_regions(candidate_regions) == _native_regions(regions)


def _xlsx_source() -> bytes:
    """生成包含空白值、布尔值、离散表和合并单元格的真实 XLSX 小包。"""
    from openpyxl import Workbook

    workbook = Workbook()
    sheet = workbook.active
    sheet["A1"] = "left"
    sheet["A2"] = "   "
    sheet["A3"] = 0
    sheet["B1"] = False
    sheet["D1"] = "right"
    sheet["D2"] = "merged"
    sheet.merge_cells("D2:E3")
    sheet["G5"] = "separate"
    output = BytesIO()
    workbook.save(output)
    return output.getvalue()


def _ods_source() -> bytes:
    """生成具有重复、合并和内部空白格的最小 ODS 包，使用真实 ODF 入口。"""
    content = (
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2">'
        '<office:body><office:spreadsheet><table:table table:name="Sheet">'
        "<table:table-row><table:table-cell><text:p>left</text:p></table:table-cell>"
        '<table:table-cell table:number-columns-repeated="2"/>'
        '<table:table-cell table:number-columns-spanned="2" table:number-rows-spanned="2">'
        "<text:p>merged</text:p></table:table-cell><table:covered-table-cell/></table:table-row>"
        "<table:table-row><table:table-cell><text:p>second</text:p></table:table-cell>"
        '<table:table-cell table:number-columns-repeated="2"/>'
        '<table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>'
        '<table:table-row table:number-rows-repeated="2"><table:table-cell/></table:table-row>'
        "<table:table-row><table:table-cell><text:p>separate</text:p></table:table-cell></table:table-row>"
        "</table:table></office:spreadsheet></office:body></office:document-content>"
    )
    output = BytesIO()
    with ZipFile(output, "w") as archive:
        archive.writestr("mimetype", "application/vnd.oasis.opendocument.spreadsheet")
        archive.writestr("content.xml", content)
    return output.getvalue()


@pytest.mark.parametrize("suffix", ["xlsx", "ods"])
def test_public_nonpdf_entry_uses_native_and_matches_frozen_output(suffix: str) -> None:
    """两种表格格式都应命中 Rust 选区并保持冻结的模型、素材及诊断。"""
    from docvortex import parse

    payload = _xlsx_source() if suffix == "xlsx" else _ods_source()
    native = get_native()
    before = native.spreadsheet_region_stats()
    actual = parse(payload, file_suffix=suffix, keep_model_json=True)
    assert native.spreadsheet_region_stats()[0] > before[0]
    assert public_evidence(actual) == nonpdf_golden()["public"][suffix]
