"""从已安装的 wheel 启动同版 Rust 命令行。"""

import os
import subprocess
import sys
from pathlib import Path


def main() -> int:
    """保留标准流、信号和退出码，禁止从 PATH 查找同名程序。"""
    root = Path(__file__).resolve().parent / "_runtime"
    executable = root / "bin" / ("docvortex-rs.exe" if os.name == "nt" else "docvortex-rs")
    args = [str(executable), *sys.argv[1:]]
    env = dict(os.environ, DOCVORTEX_RUNTIME_DIR=str(root))
    if os.name == "nt":
        return subprocess.call(args, env=env)
    os.execve(executable, args, env)


if __name__ == "__main__":
    raise SystemExit(main())
