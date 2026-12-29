"""WPS 三种输入别名的容器校验和规范输出回归。"""

from pathlib import Path

import pytest
from test_format_matrix import source_payload

import docvortex
from docvortex.document.detection import guess_suffix_by_bytes, guess_suffix_by_path
from docvortex.document.filetypes import OFFICE_EXTENSIONS, mime_type_for_extension
from docvortex.errors import InvalidRequestError


@pytest.mark.parametrize("alias,binary", [("wps", "doc"), ("et", "xls"), ("dps", "ppt")])
@pytest.mark.parametrize("variant", ["", "x"])
def test_wps_office_containers(tmp_path: Path, alias: str, binary: str, variant: str) -> None:
    """同类 OLE 和 OOXML 使用原有解析器，正文、属性和两种 JSON 的格式标识一致。"""
    suffix = binary + variant
    data = source_payload(suffix)
    source = tmp_path / f"示例.{alias.upper()}"
    source.write_bytes(data)

    assert alias in OFFICE_EXTENSIONS
    assert mime_type_for_extension(source) == f"application/wps-office.{alias}"
    assert guess_suffix_by_path(source) == guess_suffix_by_bytes(data, source.name) == suffix
    result = docvortex.parse(source, keep_model_json=True)
    assert result.middle_json.pages and result.model_json is not None
    assert result.model_json.metadata.file_suffix == result.middle_json.metadata.file_suffix == suffix
    assert result.model_json.extensions == result.middle_json.extensions == {"source_file_suffix": alias}
    named = docvortex.extract_metadata(source)
    unnamed = docvortex.extract_metadata(data, file_suffix=alias)
    assert named.source_file_suffix == alias and unnamed.source_file_suffix is None
    assert named.metadata == unnamed.metadata == result.middle_json.metadata
    assert named.diagnostics == unnamed.diagnostics
    anonymous = docvortex.parse(data, file_suffix=alias).middle_json
    assert "source_file_suffix" not in anonymous.extensions
    assert anonymous == result.middle_json.model_copy(update={"extensions": {}})


@pytest.mark.parametrize("alias,other", [("wps", "xls"), ("et", "pptx"), ("dps", "doc")])
def test_wps_requires_matching_office_content(tmp_path: Path, alias: str, other: str) -> None:
    """私有二进制、普通文本、伪签名和跨类型容器不应按文件名强制解析。"""
    source = tmp_path / f"无效.{alias}"
    for data in (b"\x00\x01legacy", b"foo,bar\n1,2", b"PK\x03\x04", b"%PDF-1.7", source_payload(other)):
        source.write_bytes(data)
        assert guess_suffix_by_path(source) == guess_suffix_by_bytes(data, source.name) == "unknown"
        with pytest.raises(InvalidRequestError) as parsed:
            docvortex.parse(source)
        with pytest.raises(InvalidRequestError) as metadata:
            docvortex.extract_metadata(data, file_suffix=alias)
        assert parsed.value.code == metadata.value.code == "file_type_unsupported"


def test_wps_ole_string_terminator(monkeypatch: pytest.MonkeyPatch) -> None:
    """WPS 的宽字符串在第一个终止符处结束，后续属性不得拼入标题或作者。"""
    import olefile

    def read_properties(document: olefile.OleFileIO) -> olefile.OleMetadata:
        """模拟 olefile 返回带有后续属性数据的宽字符串。"""
        document.metadata = olefile.OleMetadata()
        document.metadata.title = "标题\x00\x1f\x00作者"
        document.metadata.author = "作者\x00\x00\x1f\x00Normal.dotm"
        return document.metadata

    monkeypatch.setattr(olefile.OleFileIO, "get_metadata", read_properties)
    props = docvortex.extract_metadata(source_payload("doc"), file_suffix="wps").metadata.document
    assert props.title == "标题" and props.authors == ["作者"]
