"""使用 Rust 检测器和内嵌 Magika 模型。"""

from pathlib import Path

from .._bridge import invoke


def guess_suffix_by_bytes(file_bytes: bytes, file_path: str | None = None) -> str:
    """保留字节输入及原始路径提示。"""
    return invoke("detect", file_bytes, file_path)


def guess_suffix_by_path(file_path: str | Path) -> str:
    """按路径探测输入类型。"""
    return invoke("detect", Path(file_path))
