"""复验真实跨项目文件、HTML 根元素与空白边界，完整保留固定版元数据、正文、错误和资源。"""

import codecs
import itertools
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from docvortex.analyzers.native import HtmlModel, EpubModel
from loguru import logger
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import native_reference as ref
from verify_upstream import identity

SEEN = []


def body_cases():
    """归纳跨注释、脚本、保留标签、公式和块边界的正文，并验证预格式化字符。"""
    remove = [
        "<!--x-->",
        "<script>const x = 3</script>",
        "<style>body{}</style>",
        "<button>ok</button>",
        "<input>",
        "<select><option>n</option></select>",
        "<script></script><!--c--><button>x</button>",
        "<span></span>",
        "<span hidden>n</span>",
        '<a href="https://example.org">x</a>',
        "<br>",
        '<script type="math/tex">x=2</script>',
    ]
    for tag, (a, b), drop in itertools.product(
        ["p", "pre", "b", "li", "td"],
        [("a  ", "\nb"), ("a", "b"), ("中\t", "  文"), ("a\u00a0", "\u00a0b")],
        remove,
    ):
        content = f"<{tag}>{a}{drop}{b}</{tag}>"
        if tag == "td":
            content = f"<table><tr>{content}</tr></table>"
        if tag == "li":
            content = f"<ul>{content}</ul>"
        yield "between", content.encode()
    for prefix in [
        "\x00",
        "\x00\x00\x00",
        "\ufffd",
        "text",
        " text\n",
        "<!--c-->",
        "<!doctype html>",
        "<!doctype html><!--c-->\t",
        "\x00<!doctype html>",
        "<html>",
        '<html lang="uk">',
        "<head></head>",
        "<body>",
        "<div>first</div>",
        "",
    ]:
        yield (
            "lang",
            (
                prefix + '<html lang="fr"><head><title>Titlé</title></head><body><p>Hello</p></body></html>'
            ).encode(),
        )
    for detail in [
        "<p>a\x00b</p>",
        "<pre>\x00a\x00</pre>",
        "\0",
        "<p>a\0 \0 b</p>",
        "<p>\0</p>",
        "<p>&#0;•</p>",
        "<textarea>A\0B</textarea>",
        '<a href="https://example.org">A\0B</a>',
        "<b>x\x00</b>",
        "<p>\0\x00\0</p>",
    ]:
        for enc in ["utf-8", "utf-16", "utf-32"]:
            yield "nul-" + enc, detail.encode(enc)


def encoding_cases():
    """区分原始空输入和有效解码后仍没有根或正文的异常文档。"""
    for source in (
        "",
        " ",
        "\t\n",
        "<!--x-->",
        "<!--x-->  <!--y-->",
        '<?xml version="1.0"?>',
        "<!doctype html>",
        "<!doctype html>\n<!-- ok -->",
        "<html></html>",
        "<body>",
        "<p></p>",
        "a",
        "\0",
        "&",
        "&#0;",
        "\f",
        "\v",
        "x\0",
        "\ufeffabc",
    ):
        for enc in ("utf-8", "utf-8-sig", "utf-16", "utf-32"):
            yield repr(source) + "@" + enc, source.encode(enc)
    for marker in [codecs.BOM_UTF16_BE, codecs.BOM_UTF16_LE, codecs.BOM_UTF32_BE]:
        yield marker.hex(), marker


def projects():
    """从已冻结的原件或本地 Git 对象恢复字节，仓库当前文件不参与对照。"""
    entries = json.loads((ref.ROOT / "migration/format-cross-inputs.json").read_bytes())
    assert len(entries) == 33
    for sha, row in entries.items():
        project = row["project"]
        assert project in ("Magic-PDF", "mineru-magika", "word-render")
        source = row["source"]
        raw = ref.SOURCES / sha
        data = (
            raw.read_bytes()
            if raw.exists()
            else subprocess.check_output(
                [
                    "git",
                    "--no-optional-locks",
                    "-C",
                    ref.ROOT.parent / project,
                    "show",
                    row["commit"] + ":" + source,
                ]
            )
        )
        assert ref.digest(data) == sha
        yield project + "/" + source, data, Path(source).suffix[1:].lower()


def pytest_collection_modifyitems(items):
    """记录原 HTML 协议测试明确交给 DOM 层的字节，继续执行原有断言。"""
    module = items[0].module
    parse = module.parse_html_document

    def capture(data):
        """返回未经修改的固定版解析结果并登记实际测试编号。"""
        SEEN.append((os.environ["PYTEST_CURRENT_TEST"], data))
        return parse(data)

    module.parse_html_document = capture


def save(group, count):
    """按源文件与调用选项去重，严格检查每组记录数。"""
    out = ref.OUT / group
    out.mkdir(exist_ok=True)
    assert len(ref.CASES) == count, (group, len(ref.CASES))
    ref.save(out)
    ref.CASES.clear()


def observe(name, data, hint):
    """元数据和全文分析分别记录，原版预期拒绝也进入差分。"""
    os.environ["NATIVE_FIXTURE"] = name
    for f in (ref.api.extract_metadata, ref.api.analyze):
        try:
            f(data, file_suffix=hint)
        except (ValueError, ref.DocumentError):
            pass


def main():
    """先执行原命名空间样例，再分别核验专门构造的边界和独立来源文件。"""
    identity()
    logger.remove()
    ref.SOURCES.mkdir(parents=True, exist_ok=True)
    ref.observe(HtmlModel, "predict", "html")
    ref.observe(EpubModel, "predict", "epub")
    os.chdir(ref.ORIGINAL)
    with tempfile.TemporaryDirectory(dir=ref.OUT) as tmp:
        result = pytest.main(
            ["-q", "-p", "no:cacheprovider", "--basetemp", tmp, "tests/test_html_namespace.py"],
            plugins=[sys.modules[__name__]],
        )
    assert not result and len(SEEN) == 11
    os.chdir(ref.ROOT)
    ref.observe(ref.api, "analyze")
    for test, data in SEEN:
        os.environ["PYTEST_CURRENT_TEST"] = test
        ref.api.analyze(data, file_suffix="html")
    os.environ.pop("PYTEST_CURRENT_TEST", None)
    save("html-namespace", 23)
    ref.observe(ref.api, "extract_metadata")
    for i, (kind, data) in enumerate(itertools.chain(body_cases(), encoding_cases())):
        observe(f"{kind}/{i}", data, "html")
    save("html-edges", 1077)
    for name, data, ext in projects():
        observe(name + "@" + ext, data, ext)
        observe(name + "@auto", data, None)
    save("additional-formats", 149)
    identity()


if __name__ == "__main__":
    main()
