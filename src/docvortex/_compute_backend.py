"""惰性加载进程内必需的 Rust 扩展，不改变公共 Python 类型。"""

from __future__ import annotations

import importlib
import os
from functools import lru_cache
from pathlib import Path
from types import ModuleType

_PROTOCOL_VERSION = 56


def get_native() -> ModuleType:
    """子进程须在新解释器初始化运行时，禁止访问继承的全局进程池。"""
    module = _load()
    if os.getpid() != module.OWNER_PID:
        raise RuntimeError("Inherited DocVortex runtime after fork; use spawn")
    return module


@lru_cache(maxsize=1)
def _load() -> ModuleType:
    """惰性加载并缓存匹配协议的必需扩展，安装错误保留原始原因且不降级。"""
    try:
        native = importlib.import_module("docvortex._native")
        if getattr(native, "PROTOCOL_VERSION", None) != _PROTOCOL_VERSION:
            raise ImportError("DocVortex native protocol mismatch; rebuild the extension")
    except (ImportError, OSError) as exc:
        raise RuntimeError(
            "DocVortex requires a compatible Rust native extension. "
            "Reinstall the platform wheel or rebuild the extension for this checkout."
        ) from exc
    from .version import __version__

    if native.VERSION != __version__:
        raise ImportError("DocVortex SDK version mismatch")
    native.install_runtime(Path(__file__).resolve().parent / "_runtime")
    return native
