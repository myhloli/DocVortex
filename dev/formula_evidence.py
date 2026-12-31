"""以固定版的五组真实文档测试复验 PDF 公式检测，验证观察点和公开输出的边界。"""

import json
import os
from functools import wraps
from hashlib import sha256
from pathlib import Path
import subprocess
import sys
import tempfile
from unittest.mock import patch

from docvortex.analyzers.native.models import PdfModel
from docvortex.analyzers.native.pdf import pipeline
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity, results

OUT = ROOT / "output/native/pdf/formula-evidence"
PROGRAM = ROOT / "target/release/examples/historical_pdf"
MODULES = ("samples", "semantics", "reviewed_history", "layout_repairs", "scripts")
NORMALIZE = pipeline._normalize_output_block
ROWS = {}


def digest(data):
    """对每个真实输入与整份结果按原始字节计算指纹。"""
    return sha256(data).hexdigest()


def run(mode, source):
    """独立进程只得到 PDF 字节，原件相同时仍分别调用常规入口和验收观察点。"""
    return subprocess.check_output(
        [PROGRAM, mode],
        input=source,
        cwd="/",
        env=dict(PATH="/nonexistent", DOCVORTEX_RUNTIME_DIR=str(ROOT / "output/runtime")),
    )


def annotated(mode, source, expected, held):
    """按页验证公式数量、顺序和每个框，原版断言只收到从 Rust 自身证据取出的文字。"""
    key = digest(source)
    name = ("detected-" if held else "regular-") + mode + "-" + key
    f = OUT / name
    if name not in ROWS:
        (OUT / key).write_bytes(source)
        normal = run(mode, source)
        actual = json.loads(normal)
        raw = run("detected", source) if held else None
        equations = letters = 0
        if raw is not None:
            for page, notes in zip(actual, json.loads(raw), strict=True):
                outputs = (b for b in page if b["type"] == "equation")
                for block, (bbox, text) in zip(outputs, notes, strict=True):
                    assert block["content"] == "" and block["bbox"] == bbox, (name, bbox)
                    block["content"] = text
                    equations += 1
                    letters += len(text)
            (OUT / ("trace-" + key)).write_bytes(raw)
        observed = json.dumps(actual, ensure_ascii=False, allow_nan=False).encode()
        control = json.dumps(expected, ensure_ascii=False, allow_nan=False).encode()
        f.write_bytes(observed)
        (OUT / ("public-" + name)).write_bytes(normal)
        (OUT / ("reference-" + name)).write_bytes(control)
        ROWS[name] = dict(
            mode=mode,
            key=key,
            tests=[],
            held=held,
            equations=equations,
            letters=letters,
            reference=digest(control),
            actual=digest(observed),
            production=digest(normal),
            trace=digest(raw) if raw is not None else None,
            pages=len(actual),
            blocks=sum(map(len, actual)),
        )
    value = json.loads(f.read_bytes())
    assert value == json.loads(json.dumps(expected, ensure_ascii=False, allow_nan=False)), name
    test = os.environ["PYTEST_CURRENT_TEST"].rsplit(" (", 1)[0]
    if test not in ROWS[name]["tests"]:
        ROWS[name]["tests"].append(test)
    return value


def checked(original, mode):
    """限定替换范围，保留原缓存、文件身份验证和检测上下文。"""

    @wraps(original)
    def wrapped(*args, **kwargs):
        """脚本诊断仍来自参照，仅对进入断言的整套页块做独立替换。"""
        assert len(args) == (1 if mode == "native" else 2) and set(kwargs) <= {"script_diagnostics"}
        source = args[-1].bytes
        held = pipeline._normalize_output_block is not NORMALIZE
        old = original(*args, **kwargs)
        return annotated(mode, source, old, held)

    return wrapped


def pytest_collection_modifyitems(items):
    """按真实导入位置拦截测试入口，避免内部嵌套调用被重复计数。"""
    for mod in {item.module for item in items}:
        name = mod.__name__.split(".")[-1]
        if name.endswith("_samples"):
            PdfModel.predict = checked(PdfModel.predict, "model")
        elif not name.endswith("_layout_repairs"):
            mod._analyze_native_document = checked(mod._analyze_native_document, "native")


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_call(item):
    """只在使用模块限定名的版面测试内拦截管线，避免侵入普通模型的内部实现。"""
    if item.module.__name__.endswith("_layout_repairs"):
        with patch.object(
            pipeline, "_analyze_native_document", checked(pipeline._analyze_native_document, "native")
        ):
            yield
    else:
        yield


def main():
    """区分上游测试总数、实际进入观察的原件和双入口的重复调用。"""
    identity()
    OUT.mkdir(parents=True, exist_ok=True)
    temp = Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    tests = ["tests/unittest/test_flash_pdf_" + name + ".py" for name in MODULES]
    code = pytest.main(
        [
            "-q",
            "--tb=short",
            "-p",
            "no:cacheprovider",
            "--junitxml",
            str(temp / "results.xml"),
            "--basetemp",
            str(temp / "tmp"),
            *tests,
        ],
        plugins=[sys.modules[__name__]],
    )
    report = results(temp / "results.xml")
    unique = {}
    for row in ROWS.values():
        if row["held"]:
            prior = unique.setdefault(row["key"], row)
            assert row["trace"] == prior["trace"]
    counts = {k: sum(v[k] for v in unique.values()) for k in ("pages", "blocks", "equations", "letters")}
    index = json.dumps(list(ROWS.values()), ensure_ascii=False, indent=1).encode()
    report.update(
        program=digest(PROGRAM.read_bytes()),
        calls=len(ROWS),
        documents=len({r["key"] for r in ROWS.values()}),
        detected=len(unique),
        counts=counts,
        code=code,
        index=digest(index),
    )
    (temp / "report.json").write_text(json.dumps(report, ensure_ascii=False, indent=1))
    (temp / "index.json").write_bytes(index)
    print(temp, report["totals"], len(ROWS), report["documents"], len(unique), counts, flush=True)
    identity()
    if code:
        raise SystemExit(code)
    assert report["totals"] == {"passed": 130} and len(ROWS) == 41 and report["documents"] == 23
    assert len(unique) == 20 and counts == dict(pages=172, blocks=2961, equations=63, letters=2327)
    assert all(v["tests"] for v in ROWS.values())
    for name in ("index.json", "report.json"):
        (OUT / name).write_bytes((temp / name).read_bytes())


if __name__ == "__main__":
    main()
