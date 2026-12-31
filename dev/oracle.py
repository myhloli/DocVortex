"""独立 Python 基准，仅离线开发验收使用，产品构建及运行均不引用。"""

import argparse
import dataclasses
import hashlib
import importlib
import importlib.metadata as meta
import inspect
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import time
import traceback

ROOT = Path(__file__).resolve().parents[1]
ORACLE = ROOT / "output/oracle"
BASE = ORACLE / "source"
MIG = ROOT / "migration"
REV = "f92089f75d120f42763d81d5b61a071288025e72"
sys.path.extend(
    str(BASE / p) for p in ("tests", "tests/unittest", "tests/benchmarks", "tools")
)
import docvortex as dv
from docvortex.public_api import PUBLIC_API
from docvortex.render import RenderFormat
from docvortex.document.contracts import HtmlSourceContext
from docvortex.document.filetypes import (
    PARSEABLE_EXTENSIONS,
    IMAGE_EXTENSIONS,
    WPS_FORMATS,
)
from docvortex.schema import FILE_SUFFIXES
from docvortex._compute_backend import backend_info
from docvortex.errors import DocumentError
from pdf_corpus import corpus_paths, corpus_manifest
from prepare_nonpdf_corpus import freeze_corpus, load_frozen_manifest
from test_format_matrix import source_payload

TARGETS = {
    f.value: ext
    for f, ext in zip(
        RenderFormat, ("md", "html", "tex", "docx", "epub", "json", "pdf"), strict=True
    )
}
assert TARGETS["structured_content"] == "json" and TARGETS["pdf"] == "pdf"
FORMATS = sorted(FILE_SUFFIXES)


def digest(data):
    """冻结输入、资源及产物的实际内容。"""
    return hashlib.sha256(data).hexdigest()


def dump(path, value):
    """使用稳定且便于审阅的 JSON 保存验收证据。"""
    path.write_text(
        json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )


def read(path):
    """按 UTF-8 加载已冻结清单。"""
    return json.loads(path.read_text(encoding="utf-8"))


def runtime_identity():
    """拒绝误用原工作树、旧版轮子或不匹配的扩展。"""
    prefix = Path(sys.prefix)
    info = backend_info()
    if (
        not Path(dv.__file__).is_relative_to(prefix)
        or not Path(info["extension"]).is_relative_to(prefix)
        or dv.__version__ != "0.11.2"
        or info["protocol"] != 55
        or meta.version("docvortex") != dv.__version__
    ):
        raise RuntimeError(f"参照环境不符 {dv.__file__} {info}")
    site = Path(dv.__file__).parents[1]
    files = [
        *site.glob("pypdfium2_raw/libpdfium.*"),
        *site.glob("onnxruntime/capi/libonnxruntime.*dylib"),
        *site.glob("magika/models/*/model.onnx"),
        *site.glob("docvortex/resources/fonts/*.ttf"),
    ]
    if len(files) < 4:
        raise RuntimeError(files)
    return {
        "version": dv.__version__,
        "protocol": 55,
        "extension": info["extension_sha256"],
        "python": platform.python_version(),
        "system": platform.system(),
        "arch": platform.machine(),
        "runtime": {
            str(f.relative_to(site)): digest(f.read_bytes()) for f in sorted(files)
        },
        "deps": {
            p.metadata["Name"]: p.version
            for p in sorted(meta.distributions(), key=lambda d: d.metadata["Name"])
        },
    }


def source_identity(repo):
    """核对解包出来的所有受控文件，构建产物不进入源码身份。"""
    rows = subprocess.check_output(["git", "-C", repo, "ls-tree", "-rz", REV])
    file_list = {}
    for row in rows.split(b"\0"):
        if not row:
            continue
        header, name = row.split(b"\t", 1)
        path = BASE / os.fsdecode(name)
        data = path.read_bytes()
        actual = (
            hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data)
            .hexdigest()
            .encode()
        )
        if actual != header.split()[-1]:
            raise RuntimeError(f"源码与固定提交不匹配 {name}")
        file_list[os.fsdecode(name)] = digest(data)
    dump(ORACLE / "source-files.json", file_list)
    return digest((ORACLE / "source-files.json").read_bytes())


def inventory():
    """冻结公开符号、直接声明的公开方法及属性，复用别名保留同一锚点。"""
    entries = []
    members = {}
    for name, names in PUBLIC_API.items():
        module = importlib.import_module(name)
        for symbol in names:
            obj = (
                getattr(module, symbol)
                if hasattr(module, symbol)
                else importlib.import_module(f"{name}.{symbol}")
            )
            key = f"{name}.{symbol}"
            entries.append(dict(source=key, rust=None, status="pending", evidence=[]))
            if inspect.isclass(obj) and obj.__module__.startswith("docvortex"):
                member_id = f"{obj.__module__}.{obj.__name__}"
                methods = {}
                for attr, value in vars(obj).items():
                    if attr.startswith("_") or not (
                        inspect.isroutine(value)
                        or isinstance(value, (property, classmethod, staticmethod))
                    ):
                        continue
                    fn = (
                        value.fget
                        if isinstance(value, property)
                        else getattr(obj, attr)
                    )
                    try:
                        methods[attr] = str(inspect.signature(fn))
                    except (ValueError, TypeError):
                        methods[attr] = None
                if methods:
                    members[member_id] = methods
    assert len(entries) == 379 and len(PUBLIC_API) == 45
    if not (MIG / "api-matrix.json").exists():
        dump(
            MIG / "api-matrix.json",
            dict(baseline=REV, modules=45, symbols=entries, declared_methods=members),
        )
    if not (MIG / "format-matrix.json").exists():
        dump(
            MIG / "format-matrix.json",
            dict(
                baseline=REV,
                extensions=sorted(PARSEABLE_EXTENSIONS - IMAGE_EXTENSIONS),
                wps=WPS_FORMATS,
                formats={s: dict.fromkeys(TARGETS, "pending") for s in FORMATS},
            ),
        )


def freeze_inputs():
    """构建一次输入，后续所有运行复用同一批字节，保留容器、显式提示和真实文件名的区别。"""
    inputs = ORACLE / "inputs"
    inputs.mkdir()
    records = {}

    def add(
        key, suffix, data, *, named=False, context=None, group="matrix", options=None
    ):
        """记录调用参数及源字节，避免不同模式被误作同一测试。"""
        path = inputs / f"{key}.{suffix}"
        path.write_bytes(data)
        records[key] = {
            "path": path.name,
            "sha256": digest(data),
            "suffix": suffix,
            "named": named,
            "context": context,
            "group": group,
            "options": options or {},
        }

    data = {s: source_payload(s) for s in FORMATS}
    for s in FORMATS:
        add(f"matrix-{s}", s, data[s])
    for ext in sorted(PARSEABLE_EXTENSIONS - IMAGE_EXTENSIONS):
        for fmt in WPS_FORMATS.get(
            ext,
            (
                {"htm": "html", "shtml": "html", "mht": "mhtml", "latex": "tex"}.get(
                    ext, ext
                ),
            ),
        ):
            add(f"named-{ext}-{fmt}", ext, data[fmt], named=True, group="named")
    perf = freeze_corpus(
        BASE / "tests/fixtures/nonpdf_performance_manifest.json",
        ORACLE / "nonpdf",
        root=BASE,
    )
    for case in load_frozen_manifest(perf):
        add(
            case["name"],
            case["file_suffix"],
            Path(case["path"]).read_bytes(),
            group="nonpdf",
            context=case["source_context"],
        )
    pdfs = corpus_manifest(corpus_paths("all", BASE))
    for i, item in enumerate(pdfs):
        p = Path(item["path"])
        contents = p.read_bytes()
        if p.suffix == ".xor":
            k = b"MinerU flash layout fixture"
            contents = bytes(b ^ k[j % len(k)] for j, b in enumerate(contents))
        add(f"pdf-{i:03}", "pdf", contents, group="pdf")
        item["path"] = str(p.relative_to(BASE))
        records[f"pdf-{i:03}"]["origin"] = item
    add("error-ocr", "pdf", data["pdf"], group="errors", options={"parse_mode": "ocr"})
    add("error-mode", "csv", data["csv"], group="errors", options={"parse_mode": "txt"})
    add("error-pages", "tsv", data["tsv"], group="errors", options={"page_range": "1"})
    add("error-invalid-wps", "wps", data["ppt"], group="errors")
    dump(ORACLE / "inputs.json", records)
    return records


def setup(args):
    """生成独立基准与可移植清单，已有冻结文件禁止覆盖。"""
    if (ORACLE / "inputs.json").exists():
        raise RuntimeError("已存在冻结清单，禁止覆盖")
    identity = runtime_identity()
    identity["source"] = source_identity(args.src)
    inventory()
    cases = freeze_inputs()
    identity["commit"] = REV
    identity["inputs"] = digest((ORACLE / "inputs.json").read_bytes())
    identity["cases"] = len(cases)
    identity["pdf_pages"] = sum(
        r.get("origin", {}).get("pages", 0) for r in cases.values()
    )
    dump(ORACLE / "baseline.json", identity)
    if not (MIG / "baseline.json").exists():
        dump(MIG / "baseline.json", identity)
    print(json.dumps(identity, indent=2))


def capture(case, output, render):
    """记录公共解析、完整模型、中间协议、素材、诊断、结果包和选择的输出，不用内部近似结果。"""
    payload = (ORACLE / "inputs" / case["path"]).read_bytes()
    if digest(payload) != case["sha256"]:
        raise RuntimeError("输入已变化")
    params = dict(file_suffix=case["suffix"]) if not case["named"] else {}
    source = (ORACLE / "inputs" / case["path"]) if case["named"] else payload
    if case["context"]:
        params["source_context"] = HtmlSourceContext(**case["context"])
    record = {}
    try:
        result = dv.parse(source, **params, keep_model_json=True, **case["options"])
    except DocumentError as e:
        record["error"] = dict(code=e.code, message=e.message, param=e.param)
        dump(output / "record.json", record)
        return "error:" + e.code
    meta_result = dv.extract_metadata(source, **params)
    record.update(
        metadata=meta_result.metadata.to_dict(skip_defaults=False),
        source_file_suffix=meta_result.source_file_suffix,
        metadata_diagnostics=[dataclasses.asdict(d) for d in meta_result.diagnostics],
        diagnostics=[dataclasses.asdict(d) for d in result.diagnostics],
        model=result.model_json.to_dict(skip_defaults=False),
        middle=result.middle_json.to_dict(skip_defaults=False),
        assets={k: digest(v) for k, v in sorted(result.assets.items())},
    )
    dump(output / "record.json", record)
    result.save_bundle(output / "bundle")
    restored = dv.load_bundle(output / "bundle")
    if restored.middle_json != result.middle_json:
        raise ValueError("原版 Bundle 回读差异")
    if render:
        formats = {}
        for target, ext in TARGETS.items():
            a = dv.render_artifact(result.middle_json, target, assets=result.assets)
            assert a.content, target
            (output / f"out.{ext}").write_bytes(a.content)
            formats[target] = dict(
                mime=a.mime_type,
                assets={k: digest(v) for k, v in a.assets.items()},
                diagnostics=[dataclasses.asdict(d) for d in a.diagnostics],
            )
            if a.assets:
                a.write(output / target / f"out.{ext}")
        dump(output / "renders.json", formats)
    return "ok"


def replay(args):
    """按组重放并给每份输出存独立摘要，失败可诊断，不会覆盖任一旧结果。"""
    identity = read(ORACLE / "baseline.json")
    if (
        any(identity[k] != v for k, v in runtime_identity().items())
        or digest((ORACLE / "inputs.json").read_bytes()) != identity["inputs"]
    ):
        raise RuntimeError("基线环境或输入清单与冻结值不符")
    output = ORACLE / args.run
    output.mkdir()
    summary = {}
    failures = []
    for key, case in read(ORACLE / "inputs.json").items():
        if args.group and case["group"] not in args.group:
            continue
        folder = output / key
        folder.mkdir()
        start = time.monotonic()
        try:
            status = capture(
                case, folder, case["group"] == "matrix" and not args.parse_only
            )
            if (case["group"] == "errors") != status.startswith("error:") and case[
                "group"
            ] != "pdf":
                raise RuntimeError(f"意外的解析状态 {status}")
        except Exception:
            (folder / "error.log").write_text(traceback.format_exc())
            failures.append(key)
            status = "failed"
        files = {
            str(f.relative_to(folder)): digest(f.read_bytes())
            for f in sorted(folder.rglob("*"))
            if f.is_file()
        }
        summary[key] = dict(
            status=status, sha256=files, seconds=time.monotonic() - start
        )
        dump(output / "summary.json", summary)
        print(key, status, round(summary[key]["seconds"], 3), flush=True)
    if not summary or failures:
        raise SystemExit(f"failed {failures}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["setup", "replay"])
    parser.add_argument("--src", type=Path, default=ROOT)
    parser.add_argument("--run", default="reference")
    parser.add_argument("--group", action="append")
    parser.add_argument("--parse-only", action="store_true")
    args = parser.parse_args()
    (setup if args.action == "setup" else replay)(args)
