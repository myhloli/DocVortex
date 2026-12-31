"""可跨版本交换的 Bundle。"""

from __future__ import annotations

from pathlib import Path

from .. import _bridge
from ..result import DocumentResult, ExportResult


def save_bundle(result: DocumentResult, path: Path, *, overwrite: bool = False, legacy: bool = False) -> ExportResult:
    """通过 Rust 保存中间协议、素材和诊断，legacy 用于输出 0.11 可读的清单。"""
    return _bridge.written(
        _bridge.invoke(
            "save_bundle",
            path,
            overwrite,
            legacy,
            result.middle_json.to_json(indent=None),
            list(result.assets.items()),
            _bridge.encode_notes(result.diagnostics),
            result.model_json.to_json(indent=None) if result.model_json is not None else None,
        )
    )


def load_bundle(path: str | Path) -> DocumentResult:
    """校验路径和摘要并恢复离线结果。"""
    return _bridge.document(_bridge.invoke("load_bundle", path))
