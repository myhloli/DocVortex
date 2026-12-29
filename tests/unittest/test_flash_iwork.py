"""验证 iWork 归档身份、可见页、素材边界及跨格式共享约定。"""

from io import BytesIO
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile

import pytest
from click.testing import CliRunner
from PIL import Image

import docvortex
from docvortex.analyzers.native.office.iwork.converter import _Canvas, _chart
from docvortex.cli import main
from docvortex.document import iwork
from docvortex.document.detection import guess_suffix_by_bytes, guess_suffix_by_path
from docvortex.document.filetypes import IWORK_EXTENSIONS
from docvortex.errors import DocumentError, ResourceLimitError

_SAMPLES = Path(__file__).parents[1] / "fixtures/iwork"


def _archive(parts: dict[str, bytes]) -> bytes:
    """构造受控归档，便于分别测试容器、IWA 和素材。"""
    output = BytesIO()
    with ZipFile(output, "w") as archive:
        for name, payload in parts.items():
            archive.writestr(name, payload)
    return output.getvalue()


@pytest.mark.parametrize("suffix", sorted(IWORK_EXTENSIONS))
def test_iwork_path_bytes_and_explicit_metadata_agree(tmp_path: Path, suffix: str) -> None:
    """根对象优先于错误扩展名，含表格的幻灯片仍须按放映文稿读取。"""
    data = (_SAMPLES / f"sample.{suffix}").read_bytes()
    path = tmp_path / "wrong.csv"
    path.write_bytes(data)
    assert guess_suffix_by_path(path) == guess_suffix_by_bytes(data) == guess_suffix_by_bytes(data, "wrong.tex") == suffix
    document = docvortex.parse(path).middle_json
    assert document.metadata.file_suffix == suffix
    assert document.extensions.pop("source_file_suffix") == "csv"
    assert document == docvortex.parse(data).middle_json == docvortex.parse(data, file_suffix=suffix).middle_json
    assert docvortex.extract_metadata(data).metadata == document.metadata
    wrong = "numbers" if suffix != "numbers" else "key"
    for read in (docvortex.parse, docvortex.extract_metadata):
        with pytest.raises(DocumentError) as exc:
            read(data, file_suffix=wrong)
        assert exc.value.code == "file_type_unsupported"
    with pytest.raises(DocumentError) as exc:
        docvortex.parse(data, page_range="1")
    assert exc.value.code == "page_range_invalid"


def test_keynote_slide_order_placeholders_and_notes(tmp_path: Path) -> None:
    """第三张跳过页不输出，文字框按位置排序，讲者备注和跨格式表格保留原始归属。"""
    path = _SAMPLES / "sample.key"
    result = docvortex.parse(path)
    props = result.middle_json.metadata.document
    assert (props.page_count_kind, props.page_count) == ("slide", 2)
    first, second = result.middle_json.pages
    assert [block.type for block in first.blocks] == ["doc_title", "text", "text", "page_footnote"]
    assert [block.content[0].content for block in first.blocks] == ["原生演示", "第一行 Slide", "第二行", "演讲者备注"]
    assert [block.type for block in second.blocks] == ["paragraph_title", "text", "table"]
    assert "成本" in second.blocks[-1].content[-1].content
    target = tmp_path / "slides.md"
    command = CliRunner().invoke(main, ["convert", str(path), "-o", str(target)])
    assert command.exit_code == 0, command.output
    markdown = target.read_text(encoding="utf-8")
    assert "隐藏内容" not in markdown and "演讲者备注" in markdown and "320" in markdown


def test_metadata_only_reads_root_and_broken_slide_is_rejected() -> None:
    """标题目录可以独立使用，但缺失真实幻灯片时全文解析不能悄悄少页。"""
    with ZipFile(_SAMPLES / "sample.key") as package:
        payload = _archive({iwork.ROOT: package.read(iwork.ROOT), "Index/Slide.iwa": b""})
    assert docvortex.extract_metadata(payload).metadata.document.page_count == 2
    with pytest.raises(DocumentError) as exc:
        docvortex.parse(payload)
    assert exc.value.code == "open_failed"


@pytest.mark.parametrize("suffix", sorted(IWORK_EXTENSIONS))
@pytest.mark.parametrize(
    "payload",
    [b"abc,def,ghi\n1,2,3\n", b"-----BEGIN PRIVATE KEY-----\n", _archive({"note": b"hi"})],
    ids=["csv", "private-key-header", "ordinary-zip"],
)
def test_extension_alone_never_selects_iwork(payload: bytes, suffix: str) -> None:
    """普通归档、密钥文件头和分隔文本不能仅凭文件名进入 iWork 解析。"""
    assert guess_suffix_by_bytes(payload, f"not-iwork.{suffix}") not in IWORK_EXTENSIONS
    with pytest.raises(DocumentError):
        docvortex.parse(payload, file_suffix=suffix)


def test_iwork_rejects_invalid_packages_and_independent_budgets(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """加密、损坏和资源限制返回独立错误，并覆盖显式指定后缀的分支。"""
    folder = tmp_path / "package.pages"
    folder.mkdir()
    with pytest.raises(DocumentError) as exc:
        docvortex.parse(folder)
    assert exc.value.code == "file_type_unsupported"
    for parts, code in [
        ({iwork.ROOT: b"bad"}, "open_failed"),
        ({iwork.ROOT: b"bad", ".iwpv2": b"header"}, "file_encrypted"),
        ({"Index.zip": b"nested"}, "file_type_unsupported"),
    ]:
        with pytest.raises(DocumentError) as exc:
            docvortex.parse(_archive(parts), file_suffix="pages")
        assert exc.value.code == code
    monkeypatch.setattr(iwork, "_MAX_INDEX_BYTES", 1)
    for read in (docvortex.parse, docvortex.extract_metadata):
        with pytest.raises(ResourceLimitError):
            read(_SAMPLES / "sample.pages")


@pytest.mark.parametrize("compression", [ZIP_STORED, ZIP_DEFLATED])
def test_iwork_read_budget_uses_actual_member_length(compression: int) -> None:
    """缩小目录声明后仍要识别多出的字节，元数据和正文均保留资源超限错误。"""
    data = BytesIO()
    with ZipFile(data, "w", compression=compression) as archive:
        archive.writestr(iwork.ROOT, b"index")
        archive.writestr("Data/image.png", b"image")
    with ZipFile(data) as archive:
        for part in archive.infolist():
            part.file_size -= 1
        for metadata_only in (True, False):
            with pytest.raises(ResourceLimitError):
                iwork.read_index(archive, metadata_only=metadata_only)
        with pytest.raises(ResourceLimitError):
            iwork.read_member(archive, archive.getinfo("Data/image.png"))
        assert all(part.file_size == 4 for part in archive.infolist())


def test_iwork_image_reference_and_shared_chart() -> None:
    """只读取引用的媒体资源，组内循环引用不重复输出，图表内容严格转义。"""
    stream = BytesIO()
    Image.new("RGB", (4, 3), "cyan").save(stream, format="PNG")
    package = _archive({"Data/图.png": stream.getvalue(), "preview.jpg": b"unused"})
    index = {
        "suffix": "key",
        "media": {"4": "Data/图.png"},
        "tables": {},
        "elements": {"1": {"kind": "group", "children": [1, 2, 2]}, "2": {"kind": "image", "data": 4, "poster": None}},
        "text": {"storages": {}},
    }
    with ZipFile(BytesIO(package)) as archive:
        canvas = _Canvas(archive, index, [])
        [image] = canvas.emit(1)
        assert image["image_base64"].startswith("data:image/png;base64,")
        assert not canvas.diagnostics
    [chart] = _chart({"columns": ["A & B"], "labels": ["<One>"], "rows": [["42"]]})
    assert chart["type"] == "chart"
    assert "<th>A &amp; B</th>" in chart["content"] and "<th>&lt;One&gt;</th><td>42</td>" in chart["content"]
