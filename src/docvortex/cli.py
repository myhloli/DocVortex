"""复用 Python 扩展中的 Rust 命令行实现。"""

import signal
import sys
from threading import current_thread, main_thread

from ._compute_backend import get_native


def main() -> int:
    """保留 Rust 命令的参数、退出码和中断行为，不覆盖宿主自定义的信号处理器。"""
    native = get_native()
    args = ["docvortex-rs", *sys.argv[1:]]
    if current_thread() is not main_thread() or signal.getsignal(signal.SIGINT) is not signal.default_int_handler:
        return native.cli_run(args)
    # Python 的默认回调要等 Rust 返回才能抛出异常，命令执行期间沿用独立进程的中断语义。
    previous = signal.signal(signal.SIGINT, signal.SIG_DFL)
    try:
        return native.cli_run(args)
    finally:
        signal.signal(signal.SIGINT, previous)


if __name__ == "__main__":
    raise SystemExit(main())
