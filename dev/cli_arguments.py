"""在相同目录和输入下核对 v0.11.2 CLI 与解压的 macOS 程序。只在开发验收时使用。"""

from collections import Counter
from contextlib import chdir
from hashlib import sha256
from pathlib import Path
import json
import shutil
import subprocess
import tempfile

from unittest.mock import patch

from click.testing import CliRunner
from docvortex.cli import main, _configure_log_level
from loguru import logger

from binary_checks import image_key
from offline import ROOT, digest, sandbox
from package import VERSION


def requests():
    """枚举原版入口实际接受的命令、参数冲突、页范围、重复选项与路径。"""
    csv, pdf = "输入.csv", "文档.pdf"
    for args in [[], ["--help"], ["--version"], ["no-such"], ["classify"], ["convert"], ["convert", pdf]]:
        yield args, {}
    for source in (pdf, "坏.pdf", csv):
        yield ["classify", source], {}
    for source in ("目录", "没有", csv, pdf, "坏.pdf", "扫描.pdf", "未知.dat", "空.pdf"):
        yield ["convert", source, "-o", "out.md"], {}
    target = ["-o", "out.md"]
    for source, pages in (
        (
            pdf,
            [
                "",
                "all",
                "1",
                "1-1",
                "1 - 1",
                "2",
                "r1",
                "r2",
                "2-1",
                "r1-r2",
                "r1-1",
                "r1,1",
                "1,r1-1",
                "0",
                "a",
                "-1",
                "+1",
                "Ｒ１",
                "--",
                "2-",
                "-3",
                "05",
                "-",
                'x"',
                "3\t,0",
                "1,",
                "3:5",
                "1-99",
            ],
        ),
        (csv, ["0", "1", "r1", "all", "-2", "2-", "x", "pdf"]),
    ):
        for value in pages:
            yield ["convert", source, "--pages", value, *target], {}
    for option, values in (
        ("--parse-mode", ["auto", "txt", "ocr", "native", "TXT"]),
        ("--pdf-structure", ["auto", "off", "ON"]),
        ("--pdf-layout", ["auto", "original", "reflow", "other"]),
        ("--format", ["markdown", "md", "MARKDOWN", "html", "latex"]),
    ):
        for value in values:
            for source in (csv, pdf):
                yield ["convert", source, option, value, *target], {}
    for option, first, last in (
        ("--format", "html", "markdown"),
        ("--pages", "1", "all"),
        ("--parse-mode", "ocr", "auto"),
        ("--pdf-structure", "off", "auto"),
        ("--pdf-layout", "original", "auto"),
    ):
        yield ["convert", pdf, option, first, option, last, *target], {}
        for a, b in (("bad", last), (last, "bad")):
            yield ["convert", csv, *target, option, a, option, b], {}
    yield ["convert", pdf, "-o", "discard.md", *target], {}
    yield ["convert", pdf, *target, "--overwrite", "--overwrite"], {}
    simple = ["convert", csv, *target]
    for level in ("debug", "Info", "WARNING", "trace", "error", "critical", "bad", ""):
        env = {"DOCVORTEX_LOG_LEVEL": level}
        yield simple, env
        yield ["--log-level", "info", *simple], env
        yield ["--log-level", level, *simple], {}
    for a, b in (("info", "bad"), ("bad", "info"), ("debug", "error"), ("error", "debug")):
        yield ["--log-level", a, "--log-level", b, *simple], {}
    for name in (
        "-",
        "--result.md",
        "-o",
        "-1.md",
        "out.md",
        "./out.md",
        "目录/../out.md",
        "目录//中文.md",
        "目录/",
        "嵌套/out.md",
        "",
    ):
        yield ["convert", csv, "-o", name], {}
    for name in (
        ".",
        "./",
        "",
        "--",
        "--format",
        "-o",
        "--overwrite",
        "-file.md",
        "a/",
        "./a/",
        "a/.",
        "目录/./",
        "missing/../foo.md",
    ):
        yield ["convert", csv, "--output=" + name], {}
    for extra in (
        ["--log-level", "DEBUG"],
        ["--log-level", "bad"],
        ["--format=markdown"],
        ["--pages="],
        ["--parse-mode="],
        ["--pdf-layout="],
        ["--overwrite=false"],
    ):
        yield [*simple, *extra], {}
    for page in ("abc", "0", "-1", "F", ""):
        yield [*simple, "--pages=" + page], {}


def trial(work, pair, args, env):
    """每侧恢复相同原件。核对实际落盘文件、原路径可读性与拒绝后的目录内容。"""
    folder = work / "相同调用"
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir()
    for src, dest in (
        ("matrix-pdf.pdf", "文档.pdf"),
        ("matrix-csv.csv", "输入.csv"),
        ("pdf-015.pdf", "扫描.pdf"),
    ):
        shutil.copy2(ROOT / "output/oracle/inputs" / src, folder / dest)
    (folder / "坏.pdf").write_bytes(b"%PDF-1.5\nContent")
    (folder / "未知.dat").write_bytes(b"XYZ\x00\x00")
    (folder / "空.pdf").touch()
    (folder / "目录").mkdir()
    before = {p.name: digest(p) for p in folder.iterdir() if p.is_file()}
    if pair:
        process = subprocess.run(
            [*sandbox(pair), pair[0], *args],
            cwd=folder,
            capture_output=True,
            env=dict(HOME=str(work), PATH="/nonexistent", **env),
        )
        code, output, log = process.returncode, process.stdout.decode(), process.stderr.decode()
    else:
        with chdir(folder):
            result = CliRunner().invoke(
                main, args, env={"DOCVORTEX_LOG_LEVEL": None, **env}, prog_name="docvortex", color=False
            )
        code, output, log = result.exit_code, result.stdout, result.stderr
        if result.exception and not isinstance(result.exception, SystemExit):
            assert str(result.exception) == "Failed to load document (PDFium: Data format error)."
            log = "Error: " + str(result.exception)
        logger.remove()
    after = {str(p.relative_to(folder)): digest(p) for p in folder.rglob("*") if p.is_file()}
    assert all(after.get(k) == v for k, v in before.items())
    products = {k: v for k, v in after.items() if k not in before}
    if "latex" in args:
        for key in products:
            if key.endswith(".png"):
                products[key] = image_key((folder / key).read_bytes())
    readable = None
    if code:
        assert not output and log and not products
    elif "convert" in args:
        assert output.endswith("\n")
        path = Path(output[:-1])
        # 固定版回显绝对路径的用户拼写，含不存在目录的 x/.. 只有解析后的实际文件可见。
        readable = path.is_file()
        assert str(path.resolve().relative_to(folder)) in products
    lines = log.replace(str(folder), "$cwd").splitlines()
    return dict(
        code=code,
        readable=readable,
        stdout=output.replace(str(folder), "$cwd"),
        error=lines[-1] if lines else "",
        files=products,
    )


def verify(work, cli, worker):
    """比较退出状态、业务错误、路径和产物。帮助、版本以及选项语法提示由各自框架生成。"""
    counts = Counter()
    evidence = sha256()
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        folder = Path(tmp)
        for args, env in requests():
            with patch("docvortex.cli._configure_log_level", wraps=_configure_log_level) as levels:
                old = trial(folder, None, args, env)
            new = trial(folder, [cli, worker], args, env)
            assert old["code"] == new["code"] and old["files"] == new["files"], (args, env, old, new)
            assert old["readable"] == new["readable"], (args, env, old, new)
            if args in (["--help"], ["--version"]):
                assert "docvortex" in new["stdout"].lower()
            else:
                assert new["stdout"] == old["stdout"], (args, env, old, new)
            if not old["code"] and levels.called and levels.call_args.args[0] in ("debug", "trace"):
                assert not old["error"] and new["error"] == f"DEBUG Starting DocVortex {VERSION}"
            elif old["code"] != 2 or old["error"].startswith("Error: Invalid value"):
                assert old["error"] == new["error"], (args, env, old, new)
            counts[old["code"]] += 1
            evidence.update(json.dumps([args, env, old, new], sort_keys=True).encode() + b"\n")
    assert counts == {0: 85, 1: 52, 2: 32}
    return dict(success=counts[0], failure=counts[1], usage=counts[2], sha256=evidence.hexdigest())
