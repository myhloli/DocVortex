"""不导入应用依赖，直接在当前 CPython 上检查实际 wheel 中的原生 ABI。"""

from __future__ import annotations

import importlib.util
import ctypes
import platform
from pathlib import Path
import re
import sys
import subprocess
import struct
import tempfile
import zipfile


def _expected_protocol_version() -> int:
    """以文本方式读取 Python 侧协议常量（本脚本不导入应用依赖），协议版本升级时无需同步修改本脚本。"""
    source = Path(__file__).resolve().parents[1] / "src" / "docvortex" / "_compute_backend.py"
    match = re.search(r"^_PROTOCOL_VERSION = (\d+)$", source.read_text(encoding="utf-8"), re.MULTILINE)
    assert match is not None, f"protocol constant not found in {source}"
    return int(match.group(1))


def verify_binary(binary: Path) -> None:
    """在独立进程中执行内核，让 Windows 在退出后释放已加载 DLL。"""
    spec = importlib.util.spec_from_file_location("_native", binary)
    assert spec is not None and spec.loader is not None
    native = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(native)
    assert native.NativeTableMerger().finish() == []
    assert native.crop_bitmap_bgr(bytes([1, 2, 3]), 1, 1, 3, "RGB", (0, 0, 1, 1), 0) == (bytes([3, 2, 1]), 1, 1)
    assert native.inline_style_stats() == 0
    assert native.PROTOCOL_VERSION == _expected_protocol_version()
    # 用可见端点检查私有协议的物理框归属、排版框裁剪与字符记录转换。
    table = (0.0, 0.0, 100.0, 20.0)
    glyph = {"char": "1", "char_idx": 0, "bbox": (95.0, 10.0, 99.0, 19.0), "loose_bbox": (95.0, 9.0, 106.0, 20.0)}
    assert native.table_source_chars([glyph], table)[0] is glyph
    assert native.table_local_box(glyph["loose_bbox"], table, 0) == (95.0, 9.0, 100.0, 20.0)
    assert native.table_contains_cjk("一") and not native.table_contains_cjk("1")
    assert native.box_bounds([glyph["bbox"], table], True) == glyph["bbox"]
    assert native.text_spacing([glyph]) == ([], [], [])
    assert native.blank_top_bitmap(b"\xff" * 3 + bytes(97), 1, 100, 1, "L") == 0.03
    # 结构标记桥接在解引用之前拒绝无效地址，同时验证当前解释器的参数转换与异常 ABI。
    try:
        native.read_pdfium_marked_content([0] * 6, [1])
    except ValueError:
        pass
    else:
        raise AssertionError("Marked-content bridge accepted invalid addresses")
    assert native.source_rows_plain([], (100.0, 100.0), 0) == []
    assert native.script_roles_raw_batch(
        [(0.0, 0.0, 5.0, 10.0), (0.0, 0.0, 5.0, 10.0)],
        [(0.0, 1.0, 5.0, 9.0), (0.0, 1.0, 5.0, 9.0)],
        [(0.0, 9.0), (0.0, 9.0)],
        [4, 4],
        [0, 0],
        [0, 1, 2],
    ) == [b"\x00", b"\x00"]
    baseline = native.BaselineGeometryCandidates(
        [(0, 10), (0, 10)], [0, 0], [(0, 0, 10, 10), (11, 0, 20, 10)], [10, 10], [None, None]
    )
    assert baseline.rows(0, 64, 8192) == [[1], []]
    assert native.inline_script_matches([((10, 0, 12, 4), 4, 4, 1, False, 0, 0), ((0, 2, 10, 12), 10, 10, 1, False, 1, 0)]) == [
        (0, 1, False, False)
    ]
    annotations = native.AnnotationGeometry([(0, (0, 0, 2, 2), (0, 0, 2, 2))])
    assert annotations.aggregate([0], [], None) == ([(0, [0, 0, 0, 0], 1)], [0, 0, 0, 0])
    columns = native.StableColumnClusters(sys.version_info >= (3, 12))
    assert columns.extend([[(0.0, 1.0)], [(0.0, 1.0)]], 3.0) == (1, 1.0)
    metrics = native.TableNoteMetrics([(0, 0.0, 1.0), (1, 1.0, 2.0), (2, 2.0, 3.0), (3, 3.0, 4.0)])
    assert metrics.height_for_rows(metrics.prepare_rows([[]]), 0, 1, 100.0, 200.0, 1.25) == 4.0
    rows = native.TableRowGeometry([(0.0, 0.0, 2.0, 2.0), (1.0, 1.0, 3.0, 4.0)])
    assert list(rows.union_indices(0, 2)) == [0, 0, 1, 1]
    assert rows.first_after(2.0) == 1
    assert native.PDFIUM_RECORD_BATCH_SIZE == 1024
    assert native.BaselineCandidates([(0, 1), (1, 2), (3, 4)], [0, 0, 0]).rows(0, 3, 8192) == [[1], [], []]
    assert native.TableNoteMetrics([(0, 0, 1), (1, 1, 2), (2, 2, 3), (3, 3, 4)]).height(100, 200, [], 1.25) == 4.0
    assert native.deduplicated_glyphs([]) == []
    ideograph = dict(glyph, char="一")
    assert native.deduplicated_glyphs([ideograph])[0][0][0] is ideograph
    assert native.anchor_pairs([], False) == []
    assert native.NativeStyleDocument().finish([]) == ([], [], [])
    assert native.NativeStyleDocument(True).finish_layout([], [], object, object) == ([], {}, {}, set(), {})
    assert native.NativeStyleDocument(True).finish_layout([], [], object, object, with_metrics=True) == (
        [],
        {},
        {},
        set(),
        {},
        (([], [], False), []),
    )
    risk = native.NativeGeometryRisk()
    assert risk.add_line(0, 0, 10.0, False, []) is False
    assert risk.finish() == (False, False)
    assert native.title_gaps([(0, None, (0, 0, 10, 10), 10, False)]) == [(None, None)]
    assert native.line_neighbors([(0, (0, 0, 10, 10), 10, 10)]) == [(None, None)]
    try:
        native.read_pdfium_text_snapshot([0] * 15, [0, 0], 0, 0, False, [0.0] * 4, 0, None)
    except ValueError:
        pass
    else:
        raise AssertionError("null PDFium bridge arguments were accepted")
    assert native.ordered_clusters([0.0, 0.5, 2.0], 0.5, 0.0, False) == [[0, 1], [2]]
    assert native.table_row_occupancy([[10.0]], [0.0, 10.0, 20.0]) == [[0]]
    # ABI 验收只加载解包后的扩展，带页面对象的整行排版由安装包与页面测试验证。
    assert native.pdf_typographic_scale([10.0, 10.0, 12.0]) == 10.0
    assert native.lane_gap([], [], [], []) == (0.35, 0.0)
    assert native.grid_parents(4, [(0, 1)]) == [0, 0, 2, 3]
    assert native.coverage_batch([(0, 1, 0, 10)], [(0, [1], 0, 10, 0)]) == [1.0]
    # 用非空输入真正执行协议37至40新增内核，不能只核对导出名称。
    points = [(0, 0), (0, 1)]
    regions = [([(0, 0), (0, 1)], (0, 0, 0, 1))]
    assert native.spreadsheet_discover_regions(points, points, [], 1, 2, 0) == regions
    assert native.spreadsheet_select_regions(points, points, [], points, [], 1, 2) == (1, 0.0, regions, [0], [])
    assert native.spreadsheet_keep_maximal_semantic_sets([[(0, 0)], points, points]) == [1, 2]
    assert native.spreadsheet_region_stats() == (1, 1, 1)
    assert native.rtf_group_spans(b"{x{y}}", False, 100, 10) == ([(2, 5)], None)
    assert native.rtf_group_stats() == (1, 6, 1, 0)
    lines = [(True, y, 0.0, 10.0) for y in (0.0, 5.0, 10.0)] + [(False, x, 0.0, 10.0) for x in (0.0, 5.0, 10.0)]
    assert native.ofd_table_components(lines, 0, 1000) == ([[0, 1, 2, 3, 4, 5]], 15, False)
    assert native.ofd_table_logical_cells([0.0, 5.0, 10.0], [0.0, 5.0, 10.0], lines, 0, 1000) == (
        [[0, 0, 1, 1], [0, 1, 1, 2], [1, 0, 2, 1], [1, 1, 2, 2]],
        24,
        False,
    )
    assert native.ofd_table_stats()[:2] == (1, 1)
    identity = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    assert native.ofd_glyph_geometries(
        identity, identity, [(1.0, 2.0)], [(0.0, -1.0, 2.0, 3.0)], (-100.0, -100.0, 100.0, 100.0)
    ) == [((1.0, 1.0, 3.0, 5.0), ((1.0, 1.0), (3.0, 1.0), (3.0, 5.0), (1.0, 5.0)), (1.0, 2.0))]
    assert native.ofd_glyph_geometry_stats() == (1, 1, 1)


def verify(directory: Path) -> None:
    """解包唯一构建产物，子进程验证结束后再删除临时二进制。"""
    assert (3, 11) <= sys.version_info[:2] <= (3, 14), sys.version
    wheels = list(directory.glob("*.whl"))
    assert len(wheels) == 1, wheels
    assert "-cp311-abi3-" in wheels[0].name, wheels[0].name
    with tempfile.TemporaryDirectory(prefix="docvortex-abi-") as temporary:
        with zipfile.ZipFile(wheels[0]) as archive:
            members = [
                name for name in archive.namelist() if name.startswith("docvortex/_native.") and name.endswith((".so", ".pyd"))
            ]
            assert len(members) == 1, members
            binary = Path(temporary) / Path(members[0]).name
            data = archive.read(members[0])
            if wheels[0].name.endswith("-win_arm64.whl"):
                # 防止 x64 模拟解释器或错误 wheel 标签掩盖 ARM64 指令集构建失败。
                assert sys.platform == "win32" and platform.machine().lower() in {"arm64", "aarch64"}
                assert ctypes.sizeof(ctypes.c_void_p) == 8
                assert data[:2] == b"MZ"
                offset = struct.unpack_from("<I", data, 0x3C)[0]
                assert data[offset : offset + 4] == b"PE\0\0"
                assert struct.unpack_from("<H", data, offset + 4)[0] == 0xAA64
            binary.write_bytes(data)
        subprocess.run([sys.executable, str(Path(__file__).resolve()), "--binary", str(binary)], check=True)
    print(f"CPython {sys.version_info.major}.{sys.version_info.minor} ABI and native kernels verified: {wheels[0].name}")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--binary":
        verify_binary(Path(sys.argv[2]))
    else:
        verify(Path(sys.argv[1]))
