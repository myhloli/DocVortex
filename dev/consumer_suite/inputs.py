"""用相同的原件和参数分别交给固定版及外部 SDK 调用者，保留所有成功和失败记录。"""

from pathlib import Path
from dataclasses import asdict
import os, sys, json, subprocess, shutil
from loguru import logger
import docvortex as dv
from docvortex.document.pdf import PDFDocument

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, DIST, digest, sandbox, validate_guards

here = Path.cwd()
mode = here.name
work = Path(os.environ["CLIENT_SPACE"])
folder = work / mode
runtime = work / SDK / "runtime"
exe = work / "应用/target/release/retryread"
worker = runtime / "bin/docvortex-pdf-worker"
sources = work / "应用/src/bin"


def input_jobs():
    """建立缺省、未知、显式、别名、选页与借用句柄的组合，原始文件字节保持相同。"""
    td = folder / "inputs"
    td.mkdir()
    index = json.loads((root / "output/oracle/inputs.json").read_bytes())
    seen = {}
    records = []

    def add(suffix, kind, source, extension="", hint="*", pages="", mode="auto", structure="auto"):
        """为每个用例复制独立输入，在异常时保留传入路径与原始文件指纹。"""
        label = f"{suffix}-{kind}"
        assert label not in seen
        name = label + " 原始输入 (1)+@%20~_" + ("." + extension if extension else "")
        file = td / name
        item = index["matrix-" + suffix]
        shutil.copy2(root / "output/oracle/inputs" / item["path"], file)
        assert digest(file) == item["sha256"]
        seen[label] = item["sha256"]
        records.append([label, str(file), source, hint, pages, mode, structure])

    for suffix in sorted(i[7:] for i in index if i.startswith("matrix-")):
        add(suffix, "bytes", "bytes")
        add(suffix, "empty-hint", "bytes", hint="")
        add(suffix, "no-extension", "path")
        add(suffix, "unknown-extension", "path", "dat")
        add(suffix, "uppercase", "path", suffix.upper())
        add(suffix, "uppercase-hint", "bytes", hint=suffix.upper())
        add(suffix, "unsupported-hint", "path", suffix, hint="foo")
    for official, alias in [
        ("doc", "wps"),
        ("docx", "wps"),
        ("xls", "et"),
        ("xlsx", "et"),
        ("ppt", "dps"),
        ("pptx", "dps"),
    ]:
        add(official, "wps-hint", "bytes", hint=alias)
        add(official, "wps-source", "path", alias.upper())
        add(official, "wrong-alias", "bytes", hint="wps" if alias != "wps" else "dps")
    for alias, official in [("htm", "html"), ("shtml", "html"), ("latex", "tex"), ("mht", "mhtml")]:
        add(official, "alias-" + alias, "path", alias.upper())
        add(official, "hint-" + alias, "bytes", hint=alias)
    for i, hint in enumerate(("*", "docx", "pdf", "wps")):
        add("pdf", "borrowed-" + str(i), "open", hint=hint)
    for suffix in ("pdf", "csv", "docx", "html"):
        for i, (pages, mode, structure) in enumerate(
            [
                ("1", "auto", "auto"),
                ("r1", "txt", "off"),
                ("", "ocr", "auto"),
                ("", "unsupported", "auto"),
                ("", "auto", "test"),
                ("0", "auto", "auto"),
                ("r3", "auto", "auto"),
            ]
        ):
            add(
                suffix,
                "options-" + str(i),
                "bytes",
                hint=suffix,
                pages=pages,
                mode=mode,
                structure=structure,
            )
    (folder / "tasks.tsv").write_text("".join("\t".join(r) + "\n" for r in records))
    return records, seen


def reopen_jobs():
    """从实包生成的矩阵中二次打开可用作输入的五种输出，保留旁件位置和完整名称。"""
    source = here.parent / "matrix"
    summary = json.loads((source / "verified.json").read_bytes())
    assert summary["app"]["sdk"] == digest(DIST / (SDK + ".tar.gz"))
    records = []
    seen = {}
    for name, r in summary["rows"].items():
        for fmt in ("docx", "epub", "pdf", "html", "latex"):
            label = name + "-to-" + fmt
            side = source / summary["app"]["folder"] / "products" / name / fmt
            target = folder / "inputs" / label
            shutil.copytree(side, target)
            item = r["products"][fmt]
            assert {str(f.relative_to(target)): digest(f) for f in target.rglob("*") if f.is_file()} == {
                "primary": item["primary"],
                **item["files"],
            }
            main = target / (label + "." + ("tex" if fmt == "latex" else fmt))
            (target / "primary").rename(main)
            seen[label] = digest(main)
            records.append([label, str(main), "path", "*", "", "auto", "auto"])
    assert len(records) == 105
    (folder / "tasks.tsv").write_text("".join(chr(9).join(r) + chr(10) for r in records))
    return records, seen


def html_jobs():
    """将相同的已验证 Bundle 在 Rust 下复用，核对 v0.11.2 的 HTML、普通网页、内嵌图片网页和强制文本模式。"""
    source = here.parent / "matrix"
    summary = json.loads((source / "verified.json").read_bytes())
    assert summary["app"]["sdk"] == digest(DIST / (SDK + ".tar.gz"))
    reopened = json.loads((here.parent / "reopen/app.json").read_bytes())
    assert reopened["program"] == digest(exe)
    assert reopened["source"] == digest(sources / "retryread.rs")
    single = exe.with_name("singlehtml")
    programs = [single, worker]
    validate_guards(folder, programs)
    products = source / summary["app"]["folder"] / "products"
    (folder / "single").mkdir()
    (folder / "bundles.txt").write_text("\n".join(summary["rows"]) + "\n")
    for k, record in summary["rows"].items():
        b = folder / "bundles" / k
        shutil.copytree(products / k / "bundle", b)
        assert {str(p.relative_to(b)): digest(p) for p in b.rglob("*") if p.is_file()} == record["bundle"]
    with (here / "export.log").open("w") as f:
        subprocess.run(
            [*sandbox(programs), single, runtime],
            cwd=folder,
            env=dict(PATH="/nonexistent", HOME=str(folder), TMPDIR=str(folder)),
            stdout=f,
            check=True,
        )
    records = []
    seen = {}
    cuts = {}
    for k, record in summary["rows"].items():
        original = root / "output/oracle/reference" / ("matrix-" + k)
        candidate = folder / "html" / k
        main = candidate / "out.html"
        assert digest(main) == record["products"]["html"]["primary"]
        for n, h in record["products"]["html"]["files"].items():
            assert digest(candidate / n) == h
        picks = {
            "original": original / "out.html",
            "from-bundle": main,
            "standalone": folder / "single" / (k + ".html"),
            "pdf-txt": products / k / "pdf/primary",
        }
        for variant, file in picks.items():
            label = k + "-" + variant
            out = folder / "inputs" / label
            out.mkdir(parents=True)
            pdf = variant == "pdf-txt"
            if pdf:
                assert digest(file) == record["products"]["pdf"]["primary"]
            if variant in ("original", "from-bundle"):
                assets = (original / "html" if variant == "original" else candidate) / "images"
                if assets.exists():
                    shutil.copytree(assets, out / "images")
            path = out / ("out.pdf" if pdf else "out.html")
            shutil.copyfile(file, path)
            seen[label] = digest(path)
            if variant == "standalone":
                assert list(out.iterdir()) == [path]
            records.append([label, str(path), "path", "*", "", "txt" if pdf else "auto", "auto"])
        cuts[k] = dict(
            html=digest(main), embedded=digest(picks["standalone"]), baseline=digest(picks["original"])
        )
    assert len(records) == 84
    (here / "html.json").write_text(
        json.dumps(dict(exe=digest(single), source=digest(sources / "singlehtml.rs"), all=cuts), indent=1)
        + "\n"
    )
    (folder / "tasks.tsv").write_text("".join("\t".join(r) + "\n" for r in records))
    return records, seen


def error(exc):
    """保留原版错误码、参数和完整消息，额外记录 Python 异常类型。"""
    return dict(
        code=getattr(exc, "code", None),
        param=getattr(exc, "param", None),
        message=getattr(exc, "message", str(exc)),
        kind=type(exc).__name__,
    )


def oracle(row):
    """调用固定版，保存独立读取属性和解析的协议或异常，同时核对传入文档仍可访问。"""
    label, filename, kind, hint, pages, mode, structure = row
    path = Path(filename)
    source = {
        "path": lambda: path,
        "bytes": path.read_bytes,
        "open": lambda: PDFDocument(path.read_bytes()),
    }[kind]()
    report = {}
    hint = None if hint == "*" else hint
    try:
        try:
            m = dv.extract_metadata(source, file_suffix=hint)
            report.update(
                metadata=m.metadata.to_dict(skip_defaults=False),
                diagnostics=[asdict(o) for o in m.diagnostics],
                suffix=m.source_file_suffix,
            )
        except Exception as e:
            report["metadata_error"] = error(e)
        try:
            doc = dv.parse(
                source,
                file_suffix=hint,
                page_range=pages,
                parse_mode=mode,
                pdf_structure=structure,
                keep_model_json=True,
            )
        except Exception as e:
            report["parse_error"] = error(e)
        else:
            try:
                doc.save_bundle(folder / "reference" / label / "bundle")
            except Exception as e:
                report["bundle_error"] = error(e)
                from hashlib import sha256

                report["raw"] = dict(
                    middle=doc.middle_json.to_dict(skip_defaults=False),
                    model=doc.model_json.to_dict(skip_defaults=False),
                    assets={k: sha256(b).hexdigest() for k, b in doc.assets.items()},
                )
            report["parse_diagnostics"] = [asdict(x) for x in doc.diagnostics]
    finally:
        if kind == "open":
            assert source.page_count > 0
            source.close()
    (folder / "reference" / (label + ".json")).write_text(json.dumps(report, ensure_ascii=False))


def main():
    """固定 SDK 归档和源码身份，仅开发参照使用 Python，调用者不能执行额外程序或访问仓库。"""
    assert dv.__version__ == "0.11.2" and not sys.flags.optimize
    assert (work / "sdk-hash").read_text() == digest(DIST / (SDK + ".tar.gz"))
    logger.remove()
    folder.mkdir()
    validate_guards(folder, [exe, worker])
    cases, seen = {"inputs": input_jobs, "reopen": reopen_jobs, "html": html_jobs}[mode]()
    report = dict(
        sdk=digest(DIST / (SDK + ".tar.gz")),
        program=digest(exe),
        worker=digest(worker),
        source=digest(sources / "retryread.rs"),
        jobs=seen,
    )
    (here / "app.json").write_text(json.dumps(report, indent=1) + "\n")
    (folder / "reference").mkdir(exist_ok=True)
    for i, row in enumerate(cases):
        if not (folder / "reference" / (row[0] + ".json")).exists():
            oracle(row)
        if i % 5 == 0:
            print(i, row[0], flush=True)
    print("reference", len(cases), flush=True)
    (folder / "observed").mkdir()
    with (here / "observed.log").open("w") as f:
        subprocess.run(
            [*sandbox([exe, worker]), exe, runtime],
            cwd=folder,
            env={"PATH": "/nonexistent", "HOME": str(folder), "TMPDIR": str(folder)},
            stdout=f,
            check=True,
        )
    assert (here / "observed.log").read_text().splitlines() == [row[0] for row in cases]
    print("rust", len(cases), flush=True)
    capture = here / "capture"
    capture.mkdir()
    for name in ("inputs", "observed", "reference", "tasks.tsv"):
        shutil.move(folder / name, capture / name)
    if mode == "html":
        for name in ("html", "single"):
            shutil.copytree(folder / name, capture / name)
        guide = exe.with_name("guide")
        validate_guards(folder, [guide])
        out = subprocess.check_output(
            [*sandbox([guide]), guide, runtime], cwd=folder, env={"PATH": "/nonexistent"}, text=True
        )
        assert (
            out.splitlines() == (folder / "bundles.txt").read_text().splitlines()
            and len(out.splitlines()) == 21
        )
        (here / "guide.json").write_text(
            json.dumps(
                dict(
                    source=digest(sources / "guide.rs"),
                    sdk=report["sdk"],
                    program=digest(guide),
                    passed=out.splitlines(),
                ),
                indent=1,
            )
            + "\n"
        )


if __name__ == "__main__":
    main()
