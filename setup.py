"""构建必需的 Rust 原生扩展。"""

import platform
import sys
import sysconfig
from pathlib import Path

from setuptools import setup
from setuptools.command.build_py import build_py
from setuptools_rust import Binding, RustExtension

supported = (
    platform.python_implementation() == "CPython"
    and not sysconfig.get_config_var("Py_GIL_DISABLED")
    and (3, 11) <= sys.version_info[:2] <= (3, 15)
)
if not supported:
    raise RuntimeError("Native wheels currently require GIL-enabled CPython 3.11-3.15")


class BuildPython(build_py):
    """把独立运行目录随同扩展放入同一平台 wheel。"""

    def run(self):
        """在临时构建目录组装程序，不向源包目录写入本机文件。"""
        from runpy import run_path

        # 从旧版本归档恢复的兼容文件可能具有更早的时间戳，始终以本次源码为准。
        self.force = True
        super().run()
        run_path("tools/python_runtime.py")["assemble"](Path(self.build_lib) / "docvortex" / "_runtime")


setup(
    cmdclass={"build_py": BuildPython},
    rust_extensions=[
        RustExtension(
            "docvortex._native",
            path="rust/docvortex-python/Cargo.toml",
            binding=Binding.PyO3,
            py_limited_api=True,
            optional=False,
            debug=False,
            cargo_manifest_args=["--locked"],
        )
    ],
    options={"bdist_wheel": {"py_limited_api": "cp311"}},
    zip_safe=False,
)
