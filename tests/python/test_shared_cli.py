"""在独立解释器检查共用 Rust 引擎的两个公开入口。"""

import subprocess
import sys


def test_lightweight_entrypoint_and_lazy_api():
    """导入命令行时跳过业务类型，首次访问顶层导出或原有子模块仍得到原对象。"""
    code = """
import docvortex as dv
import docvortex.cli
import sys
assert 'docvortex.api' not in sys.modules and 'pydantic' not in sys.modules
assert 'docvortex._native' not in sys.modules
assert set(dv.__all__) <= set(dir(dv))
assert dv.document.contracts.HtmlSourceContext
assert dv.foundation.image_encoding.ImageArtifact
assert dv.export.bundle.load_bundle
assert dv.errors.InvalidRequestError
assert dv.parse is dv.api.parse
assert dv.DocumentResult is dv.result.DocumentResult
assert dv.render_artifact is dv.api.render
assert dv.postprocess_document is dv.api.postprocess
assert dv.load_bundle is dv.export.bundle.load_bundle
"""
    subprocess.run([sys.executable, "-IB", "-c", code], check=True)


def test_cli_returns_to_host_after_argument_errors():
    """参数错误和帮助只返回命令退出码，不终止解释器，也不改变后续 SDK 的中断处理。"""
    code = """
import signal, sys
from docvortex import cli
original = signal.getsignal(signal.SIGINT)
sys.argv = ['docvortex', 'no-such-command']
assert cli.main() == 2
assert signal.getsignal(signal.SIGINT) == original
signal.signal(signal.SIGINT, signal.SIG_IGN)
sys.argv = ['docvortex', '--version']
assert cli.main() == 0
assert signal.getsignal(signal.SIGINT) == signal.SIG_IGN
from docvortex import parse
assert parse(b'a,b\\n1,2\\n', file_suffix='csv').middle_json.pages
"""
    result = subprocess.run([sys.executable, "-IB", "-c", code], capture_output=True, text=True)
    assert result.returncode == 0, result.stderr
    assert "docvortex-rs" in result.stdout
    assert "no-such-command" in result.stderr
