"""验证 DocVortex 独立命名和已明确移除的旧品牌协议。"""

from __future__ import annotations

from importlib import util
import json
from pathlib import Path

import pytest

from docvortex.codecs.json import load_middle, load_model
from docvortex.export.bundle import load_bundle, save_bundle
from docvortex.result import DocumentResult
from docvortex.schema import MiddleJson, ModelJson


def test_only_new_package_and_protocol_names_are_available() -> None:
    """包和原生协议仅使用新品牌，不提供旧导入名。"""
    assert util.find_spec("docgale") is None
    model = ModelJson(
        pages=[], page_index_map=[], metadata={"file_suffix": "pdf", "producer": {"name": "docvortex", "version": "0.2.0"}}
    )
    middle = MiddleJson(
        pages=[], is_full_document=True, metadata={"file_suffix": "pdf", "producer": {"name": "docvortex", "version": "0.2.0"}}
    )
    for document, schema, loader in [(model, "docvortex.model", load_model), (middle, "docvortex.middle", load_middle)]:
        payload = document.to_dict(skip_defaults=False)
        assert payload["schema"] == schema
        assert payload["schema_version"] == ("2.0" if schema == "docvortex.model" else "2.1")
        assert payload["metadata"]["producer"] == {"name": "docvortex", "version": "0.2.0"}
        assert loader(payload).to_dict(skip_defaults=False) == payload
        payload["schema"] = schema.replace("docvortex", "docgale")
        with pytest.raises(ValueError, match="Expected docvortex"):
            loader(payload)


def test_old_bundle_schema_is_rejected_without_rewriting(tmp_path: Path) -> None:
    """旧结果包明确拒绝，读取失败不得重写清单或尝试隐式迁移。"""
    result = DocumentResult(
        MiddleJson(
            pages=[],
            is_full_document=True,
            metadata={"file_suffix": "pdf", "producer": {"name": "docvortex", "version": "0.2.0"}},
        )
    )
    save_bundle(result, tmp_path)
    assert load_bundle(tmp_path).middle_json == result.middle_json
    path = tmp_path / "manifest.json"
    manifest = json.loads(path.read_text())
    assert manifest["schema"] == "docvortex.bundle"
    manifest["schema"] = "docgale.bundle"
    original = json.dumps(manifest).encode()
    path.write_bytes(original)
    with pytest.raises(ValueError, match="Unsupported DocVortex bundle"):
        load_bundle(tmp_path)
    assert path.read_bytes() == original


def test_old_producer_and_user_text_are_not_rebranded_on_load() -> None:
    """新协议中的真实生产者与用户文字不因品牌名相同而被字符串替换。"""
    model = ModelJson(
        pages=[
            [{"type": "text", "content": [{"type": "text", "content": "DocGale docgale-file https://example.com/docgale/"}]}]
        ],
        page_index_map=[],
        metadata={"file_suffix": "html", "producer": {"name": "docgale", "version": "custom"}},
    )
    payload = model.to_dict(skip_defaults=False)
    assert load_model(payload).to_dict(skip_defaults=False) == payload


def test_bundle_validates_middle_independently_of_manifest_and_model(tmp_path: Path) -> None:
    """清单和 Model 仍为 2.0，包内 Middle 必须是 2.1，不能套用 Doclib 的旧缓存转换。"""
    from docvortex import postprocess_document

    model = ModelJson(
        pages=[], page_index_map=[], metadata={"file_suffix": "pdf", "producer": {"name": "external", "version": "original"}}
    )
    save_bundle(postprocess_document(model, keep_model_json=True), tmp_path)
    assert json.loads((tmp_path / "manifest.json").read_bytes())["schema_version"] == "2.0"
    result = load_bundle(tmp_path)
    assert result.model_json == model and result.model_json.schema_version == "2.0"
    assert result.middle_json.schema_version == "2.1"
    path = tmp_path / "middle.json"
    stale = dict(json.loads(path.read_bytes()), schema_version="2.0")
    path.write_text(json.dumps(stale))
    with pytest.raises(ValueError, match=r"docvortex.middle schema version 2\.1"):
        load_bundle(tmp_path)
