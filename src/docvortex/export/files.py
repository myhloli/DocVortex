"""由 Rust 负责预检和写出。"""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path

from .. import _bridge
from ..assets import AssetStore
from ..result import ExportResult, RenderArtifact
from ..schema import BLOCK_ADAPTER, ImagePayloadBlock, MiddleJson


def write_artifact(artifact: RenderArtifact, path: Path, *, overwrite: bool) -> ExportResult:
    """将正文和旁文件交给同一原子写出流程。"""
    return _bridge.written(_bridge.invoke("write_artifact", path, overwrite, artifact.content, list(artifact.assets.items())))


def materialize_middle(
    middle_json: MiddleJson,
    assets: AssetStore | None = None,
    *,
    image_resolver: Callable[[ImagePayloadBlock, int], tuple[bytes, str] | None] | None = None,
    asset_resolver: Callable[[str], bytes] | None = None,
) -> tuple[MiddleJson, AssetStore]:
    """为导出生成独立文档及已物化的素材。"""

    def resolve(payload, page):
        """回调接收类型化图片块和原页号。"""
        return image_resolver(BLOCK_ADAPTER.validate_json(payload), page)

    middle, files = _bridge.invoke(
        "materialize",
        middle_json.to_json(indent=None),
        list(assets.items()) if assets else [],
        False,
        resolve if image_resolver is not None else None,
        asset_resolver,
    )
    return MiddleJson.from_json(middle), AssetStore(files)


def validate_materialized_assets(middle_json: MiddleJson, assets: AssetStore) -> None:
    """通过 SDK 核对引用和内容，不访问宿主路径。"""
    _bridge.invoke("materialize", middle_json.to_json(indent=None), list(assets.items()), True)
