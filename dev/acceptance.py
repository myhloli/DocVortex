"""从同一版源码、全量回归、实包验收和原始配对性能重建本机交付索引。"""

from argparse import ArgumentParser
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_pair
import bench_report
import bench_tables
import map_tests
import verify_all
from package import ROOT, DIST, NAME, SDK, RELEASE, digest

INDEX = ROOT / "migration/acceptance-macos-arm64.json"
OUTPUT = ROOT / "output"
MIGRATION = ROOT / "migration"


def read(path):
    """读取本机留存的结构化证据，缺文件时直接报错。"""
    return json.loads(path.read_bytes())


def regression(folder):
    """拒绝只跑部分分组、日志被替换及中途变更源码的快照。"""
    folder = folder.resolve(strict=True)
    assert folder.parent == verify_all.CHECKS
    state = read(folder / "status.json")
    assert state["full"] and state["complete"] and state["selection"] == list(verify_all.TASKS)
    assert state["identity"] == verify_all.signature()
    logs = {}
    for name, cmd in verify_all.TASKS.items():
        last = state["attempts"][name][-1]
        assert last["returncode"] == 0 and last["command"] == cmd, name
        assert last["sha256"] == digest(folder / last["log"]), name
        logs[name] = dict(log=last["log"], sha256=last["sha256"], elapsed=last["elapsed"])
    return dict(folder=folder.relative_to(ROOT).as_posix(), identity=state["identity"], groups=logs)


def related_formats():
    """绑定跨写入器和跨项目的真实输入、未引用公式以及 ODF 与 HTML 边界的验收摘要。"""
    sources = read(MIGRATION / "office-cross-inputs.json")["files"]
    assert len(sources) == len(set(sources.values())) == 32
    for name, sha in sources.items():
        assert digest(OUTPUT / "interop" / name) == sha
    result = {}
    foreign = read(MIGRATION / "format-cross-inputs.json")
    assert len(foreign) == 33
    for group, count in (
        ("office-cross", 66),
        ("office-odf-edges", 272),
        ("metadata-declared", 312),
        ("html-namespace", 23),
        ("html-edges", 1077),
        ("additional-formats", 149),
    ):
        folder = OUTPUT / "native" / group
        report = read(folder / "report-all.json")
        cases = read(folder / "index.json")
        assert report["count"] == len(cases) == count and report["failures"] == []
        assert sum(report["groups"].values()) == count
        inputs = set()
        errors = 0
        for case in cases:
            f = folder / case["key"]
            assert digest(f) == case["key"]
            data = read(f)
            expected = data["request"]["input"]
            src = folder.parent / "inputs" / expected
            assert digest(src) == expected
            inputs.add(expected)
            errors += "error" in data
        result[group] = dict(
            count=count,
            inputs=len(inputs),
            errors=errors,
            index=digest(folder / "index.json"),
            report=digest(folder / "report-all.json"),
        )
        if group == "office-cross":
            assert set(sources.values()) < inputs and len(inputs) == 33 and errors == 1
            images = read(folder / "media-report.json")
            verified = read(MIGRATION / "office-cross-macos-arm64.json")
            pairs = sorted([row["original"], row["rust"]] for row in images)
            assert pairs == read(folder / "media-equivalents.json")
            assert {x["diff_sha256"] for x in images if not x["identical_pixels"]} <= set(verified)
            result[group]["images"] = len(images)
            result[group]["readback"] = digest(folder / "media-report.json")
        elif group == "office-odf-edges":
            assert errors == 180
        elif group == "additional-formats":
            assert inputs == set(foreign) and errors == 20
        elif group == "metadata-declared":
            assert len(inputs) == 312 and errors == 0
        elif group == "html-namespace":
            assert len(inputs) == 12 and errors == 0
        else:
            assert len(inputs) == 359 and errors == 93
    return result


def asset_evidence():
    """复核原断言触发的素材操作，以及独立编码、签名、别名和协议错误回放。"""
    root = OUTPUT / "asset-assertions"
    source = read(root / "report.json")
    program = digest(ROOT / "target/release/examples/check_semantics")
    assert source["code"] == 0 and source["totals"] == {"passed": 65} and source["program"] == program
    index = read(root / "index.json")
    assert source["tests"] == len({row["suite"] for row in index}) == 36
    assert source["unique"] == len({row["key"] for row in index}) == 68
    assert Counter(row["op"] for row in index) == source["calls"] and len(index) == 75
    for row in index:
        artifact = root / "artifacts" / row["key"]
        for name, field in (("input", "key"), ("rust", "rust"), ("reference", "reference")):
            assert digest(artifact / (name + ".json")) == row[field]
        assert read(artifact / "input.json")["op"] == row["op"]
        assert read(artifact / "rust.json") == read(artifact / "reference.json")
    folder = OUTPUT / "payload-cases"
    report = read(folder / "report.json")
    cases = read(folder / "cases.json")
    assert report["cases"] == digest(folder / "cases.json") and report["program"] == program
    assert not report["differences"] and report["calls"] == len(cases) == 867
    assert all(row["reference"] == row["rust"] for row in cases)
    return dict(
        upstream=source["totals"], calls=source["calls"], index=digest(root / "index.json"), payloads=report
    )


def extra_products():
    """将补充原件的协议、失败条件、七类成品和每一页的复核指纹关联到本轮回归。"""
    import format_chain

    report = read(OUTPUT / "format-extra/current.json")
    source = OUTPUT / "format-extra/frozen"
    folder = ROOT / report["folder"]
    assert folder.parent == OUTPUT / "accepted" and folder.name.startswith("M8-foreign-")
    assert report == read(folder / "report.json")
    rows = format_chain.verify_inputs(source)
    assert report["reference"] == digest(source / "reference/summary.json")
    assert report["ledger"] == digest(format_chain.LEDGER)
    assert set(report["checks"]) == {
        "compare.json",
        "parse/summary.json",
        "products/index.json",
        "readback.json",
        "results.json",
    }
    for path, sha in report["checks"].items():
        assert digest(folder / path) == sha
    manual = read(format_chain.LEDGER)
    assert read(folder / "readback.json") == manual["documents"]
    assert report["counts"] == manual["counts"]
    assert report["counts"]["inputs"] == len(rows) == 33 and report["counts"]["exports"] == 224
    assert read(folder / "compare.json")["matched"] == len(rows)
    cases = read(folder / "results.json")
    assert set(cases) == set(manual["documents"]) == set(read(folder / "products/index.json"))
    for k, row in cases.items():
        assert set(row["formats"]) == set(format_chain.check_chain.TYPES)
        for fmt, data in row["formats"].items():
            suffix = format_chain.check_chain.TYPES[fmt]
            assert digest(folder / "products" / k / fmt / ("out." + suffix)) == data["sha256"]
        assert row["formats"]["pdf"]["binary"]["sha"] == manual["documents"][k]["sha"]
    return report


def pdf_text():
    """逐件验证混排、补字、链接矩形和复用产物的身份，避免旧报告误计入本版。"""
    import pdf_glyphs
    import link_boxes

    program = digest(ROOT / "target/release/examples/check_semantics")
    links = read(link_boxes.BASE / "report.json")
    cases = read(link_boxes.BASE / "cases.json")
    assert links["program"] == program and links["cases"] == digest(link_boxes.BASE / "cases.json")
    assert links["count"] == len(cases) == 120 and links["targets"] == sum(c["targets"] for c in cases) == 140
    assert links["max_pt"] == max(c["delta"] for c in cases) < 0.0001
    assert links["tabs"] == sum(c["source"] != c["rust"] for c in cases) == 12
    for i, c in enumerate(cases):
        assert c["sha"] == [digest(link_boxes.BASE / f"{i}-{tag}.pdf") for tag in ("source", "rust")]
    base = pdf_glyphs.BASE
    report = read(base / "report.json")
    assert report["program"] == program and report["ledger"] == digest(pdf_glyphs.LEDGER)
    assert report["mixed"] == 97 and report["cases"] == digest(base / "mixed.json")
    for i, (case, text) in enumerate(zip(read(base / "mixed.json"), pdf_glyphs.copy_cases(), strict=True)):
        assert case["sha256"] == digest(base / f"{i}.pdf") and case["source"] == text
        assert set(case["readers"]) == {"pdfium", "pypdf", "poppler", "objects"}
        assert set(case["readers"].values()) == {text}
    assert digest(base / "index.json") == report["index"]
    inventory = {g + "/" + k: digest(p) for g, k, p in pdf_glyphs.products()}
    assert read(base / "index.json") == inventory and report["files"] == len(inventory) == 1536
    assert len(set(inventory.values())) == report["unique"]
    assert (report["restored"], report["improved"], report["private"], report["affected"]) == (17, 37, 8, 12)
    return dict(links=links, glyphs=report)


def formula_evidence():
    """由两次独立调用的留存结果复建检测断言，同时确认公开页块从未返回公式原文。"""
    folder = OUTPUT / "native/pdf/formula-evidence"
    report = read(folder / "report.json")
    rows = read(folder / "index.json")
    assert report["code"] == 0 and report["totals"] == {"passed": 130}
    assert report["index"] == digest(folder / "index.json")
    assert report["program"] == digest(ROOT / "target/release/examples/historical_pdf")
    assert len(rows) == report["calls"] == 41
    assert len({row["key"] for row in rows}) == report["documents"] == 23
    unique = {}
    for row in rows:
        key = row["key"]
        assert digest(folder / key) == key and row["tests"]
        name = ("detected-" if row["held"] else "regular-") + row["mode"] + "-" + key
        public = folder / ("public-" + name)
        ref = folder / ("reference-" + name)
        assert digest(public) == row["production"] and digest(ref) == row["reference"]
        assert digest(folder / name) == row["actual"]
        pages = read(public)
        assert len(pages) == row["pages"] and sum(map(len, pages)) == row["blocks"]
        equations = [[b for b in page if b["type"] == "equation"] for page in pages]
        assert all(b["content"] == "" for page in equations for b in page)
        if row["held"]:
            trace = folder / ("trace-" + key)
            assert row["trace"] == digest(trace)
            assert unique.setdefault(key, row)["trace"] == row["trace"]
            assert sum(map(len, equations)) == row["equations"]
            letters = 0
            for blocks, notes in zip(equations, read(trace), strict=True):
                for block, (bbox, text) in zip(blocks, notes, strict=True):
                    assert block["bbox"] == bbox
                    block["content"] = text
                    letters += len(text)
            assert letters == row["letters"]
        else:
            assert row["trace"] is None and row["equations"] == row["letters"] == 0
        assert pages == read(folder / name) == read(ref)
    assert len(unique) == report["detected"] == 20
    counts = {k: sum(r[k] for r in unique.values()) for k in ("pages", "blocks", "equations", "letters")}
    assert counts == report["counts"] == dict(pages=172, blocks=2961, equations=63, letters=2327)
    return dict(
        report=digest(folder / "report.json"),
        **{k: report[k] for k in ("totals", "index", "program", "calls", "documents", "detected", "counts")},
    )


def flow():
    """重算直接样例、扩展输入与两套 PDF 成品指纹，确保像素复验属于本轮输出。"""
    base = OUTPUT / "flow-pages"
    report = read(base / "report.json")
    names = set()
    for file, field, count in (("index.json", "sha256", 15), ("public.json", "public_sha256", 145)):
        specs = read(base / file)
        assert digest(base / file) == report[field] and len(specs) == count
        for item in specs:
            name = item["name"]
            assert Path(name).name == name and name not in names
            names.add(name)
            row = report["records"][name]
            assert item["sha256"] == row["sha256"][0]
            assert row["sha256"] == [digest(base / part / name) for part in ("reference", "rust")]
            assert row["pages"] and all(len(p["rgb"]) == len(p["text"]) == 64 for p in row["pages"])
    assert names == set(report["records"])
    assert sum(len(row["pages"]) for row in report["records"].values()) == report["pages"] == 376
    return dict(cases=len(names), pages=report["pages"], sha256=digest(base / "report.json"))


def cases():
    """复核接口的正负对照、原始测试关联和每份固定主文件的实际摘要。"""
    matrix = read(MIGRATION / "format-matrix.json")
    proof = read(MIGRATION / "format-evidence.json")
    api = read(MIGRATION / "api-matrix.json")
    tests = map_tests.build()
    assert tests == read(MIGRATION / "test-matrix.json")
    assert all(data["baseline"] == verify_all.REV for data in (api, proof, matrix, tests))
    public = read(OUTPUT / "m8-public-probe/report.json")
    methods = sum(map(len, api["declared_methods"].values()))
    assert len(api["symbols"]) == 379 and methods == 106
    assert public["code"] == 0 and public["negative"] != 0 and not public["missing"]
    assert public["statuses"] == {"verified": 379 + methods} and public["paths"] == 449
    assert len(matrix["formats"]) == 21 and len(matrix["extensions"]) == 28
    wps = sum(map(len, matrix["wps"].values()))
    assert wps == 6 and not proof["pending"]
    formats = set(bench_report.RENDER)
    for outcomes in matrix["formats"].values():
        assert set(outcomes) == formats and set(outcomes.values()) == {"verified"}
    inputs = read(OUTPUT / "oracle/inputs.json")
    named = {k for k in inputs if k.startswith(("matrix-", "named-"))}
    assert len(named) == 52 and named == set(proof["cases"])
    for key, item in proof["cases"].items():
        assert (
            item["input"] == inputs[key]["sha256"] == digest(OUTPUT / "oracle/inputs" / inputs[key]["path"])
        )
        assert set(item["exports"]) == formats
        for fmt, sha in item["exports"].items():
            (product,) = (ROOT / item["folder"] / "products" / key / fmt).glob("out.*")
            assert digest(product) == sha, product
    return dict(
        symbols=379,
        methods=methods,
        paths=public["paths"],
        inputs=len(matrix["formats"]),
        extensions=len(matrix["extensions"]),
        wps=wps,
        outputs=len(formats),
        documents=len(named),
        suites=len(tests["suites"]),
        tests=tests["total"],
        upstream=tests["runs"],
        observations=tests["observations"],
    )


def archive(name, evidence):
    """以实包测试的指纹绑定压缩文件及对应的本地展开目录。"""
    tarball = DIST / (name + ".tar.gz")
    sha = digest(tarball)
    assert sha == evidence["archive"] and tarball.with_suffix(".gz.sha256").read_text().split() == [
        sha,
        tarball.name,
    ]
    root = DIST / name
    files = {s[66:]: s[:64] for s in (root / "SHA256SUMS").read_text().splitlines()}
    for key, expected in files.items():
        assert digest(root / key) == expected, key
    return dict(
        file=tarball.relative_to(ROOT).as_posix(), bytes=tarball.stat().st_size, sha256=sha, files=len(files)
    )


def delivery():
    """对照两包的运行目录、独立图元库、Rust 源码、基准工作进程和消费方回读。"""
    cli = read(OUTPUT / "m8-delivery.json")
    consumer = read(OUTPUT / "m8-consumer.json")
    assert cli["complete"] and set(cli["cases"]) == set(read(MIGRATION / "format-evidence.json")["cases"])
    assert cli["products"] == sum(map(len, cli["cases"].values())) == 534
    assert (
        cli["files"]
        == sum(1 + x["assets"] for group in cli["cases"].values() for x in group.values())
        == 2752
    )
    assert {k: row["reports"] for k, row in cli["pdf_diagnostics"].items()} == {
        "matrix-pdf": 22, "matrix-docx": 2, "pdf-002": 293, "duplicate-link": 2,
    }
    counts = {k: cli["arguments"][k] for k in ("success", "failure", "usage")}
    assert counts == {"success": 85, "failure": 52, "usage": 32}
    assert len(cli["arguments"]["sha256"]) == 64
    assert consumer["all_targets"] and set(consumer["cases"]) == {
        "matrix-pdf",
        "matrix-docx",
        "matrix-csv",
        "real-doc",
    }
    import table_client

    example = consumer["external"]
    assert (
        not example["differences"]
        and not example["error"]
        and example["readback"][0] == example["readback"][1]
    )
    assert set(consumer["registry_files"]) <= {"registry/CACHEDIR.TAG"}
    sdk = DIST / SDK
    runtime = DIST / NAME
    assert digest(runtime / "SHA256SUMS") == digest(sdk / "runtime/SHA256SUMS")
    for binary in ("docvortex-rs", "docvortex-pdf-worker"):
        assert digest(runtime / "bin" / binary) == digest(RELEASE / binary)
    for base in ("bin/docvortex-pdf-worker", "lib", "resources"):
        src = runtime / base
        for path in [src] if src.is_file() else src.rglob("*"):
            if path.is_file():
                assert digest(path) == digest(bench_pair.RUNTIME / path.relative_to(runtime)), path
    for name in (
        "crates",
        "tests/fixtures/m1",
        "examples/sdk",
        "Cargo.toml",
        "Cargo.lock",
        "migration/api-matrix.json",
        "resources",
        "schemas",
        "vendor/cfb",
        "vendor/lopdf",
        "vendor/tex2word-latexwalker",
    ):
        src = ROOT / name
        for path in [src] if src.is_file() else src.rglob("*"):
            relative = path.relative_to(ROOT)
            if relative.as_posix() in {"Cargo.toml", "Cargo.lock", "examples/sdk/Cargo.lock"}:
                # 仅允许切换图元库的来源，反向还原并比较其余全部内容。
                from package import META
                text=(sdk / "docvortex-rs" / relative).read_text()
                if path.name=="Cargo.toml":
                    text=text.replace('path = "../registry/metafile-render-1.0.0"',f'git = "{META["git"]}", rev = "{META["rev"]}"')
                else:
                    text=path.read_text().replace(f'source = "git+{META["git"]}?rev={META["rev"]}#{META["rev"]}"\n','')
                    assert text==(sdk / "docvortex-rs" / relative).read_text()
                    continue
                assert text==path.read_text()
            elif path.is_file() and "target" not in relative.parts and path.name != ".DS_Store":
                assert digest(path) == digest(sdk / "docvortex-rs" / relative), relative
    for guide, dest in [("offline.md", runtime), ("sdk.md", sdk)]:
        assert digest(ROOT / "docs" / guide) == digest(dest / "README.md")
    return dict(
        cli=archive(NAME, cli),
        sdk=archive(SDK, consumer),
        documents=len(cli["cases"]),
        products=cli["products"],
        files=cli["files"],
        pdf_diagnostics=cli["pdf_diagnostics"],
        arguments=cli["arguments"],
        consumer=list(consumer["cases"]),
        external_epub=example["readback"][0],
        table_regions=table_client.verify(consumer["regions"]),
        all_targets=True,
    )


def word_pages(folder, suite):
    """从阅读器文件重算 PNG 像素摘要，绑定逐页裁决和实际留存的两个 Word 文档。"""
    from PIL import Image
    import word_geometry
    import word_visual
    from zipfile import ZipFile

    path = folder / "pages.json"
    reports = read(path)
    summary = word_geometry.verify_pages(reports, suite)
    if suite == "matrix":
        origins = {name: (a, b) for name, a, b in word_visual.matrix_pairs()}
        assert set(origins) == {r["key"] for r in reports}
    for report in reports:
        key = report["key"]
        for i, side in enumerate(("old", "rust")):
            doc = folder / side / (key + ".docx")
            pdf = folder / side / (key + ".pdf")
            assert digest(doc) == doc.with_suffix(".sha").read_text()
            assert digest(pdf) == pdf.with_suffix(".render").read_text()
            if suite == "metafiles":
                origin = folder.parent / key / ("docx/文档.docx" if i else "reference.docx")
                assert digest(origin) == digest(doc)
            else:
                # 后续组可能重新写出同一文档。允许 ZIP 封装不同，逐项核对解包后的完整内容。
                with ZipFile(origins[key][i]) as inputs, ZipFile(doc) as actual:
                    assert inputs.namelist() == actual.namelist()
                    assert len(set(inputs.namelist())) == len(inputs.namelist())
                    assert all(inputs.read(n) == actual.read(n) for n in inputs.namelist())
        for page in report["rows"]:
            for i, side in enumerate(("old", "rust")):
                source = folder / page["images"][i]
                assert source.parent == folder / side and source.name.startswith(key + "-")
                with Image.open(source) as image:
                    assert list(image.size) == page["size"][i]
                    assert sha256(image.convert("RGB").tobytes()).hexdigest() == page["hashes"][i]
    return dict(**summary, sha256=digest(path))


def word_geometry_evidence():
    """文档对照、读回与变更清单必须覆盖同一批已裁决的表格，不能漏掉原有案例。"""
    folder = OUTPUT / "exports"
    report = folder / "docx-report.json"
    docs = read(report)
    assert len(docs) == len({item["key"] for item in docs}) == 148
    assert all(not d["differences"] and not d["error"] and d["readback"][0] == d["readback"][1] for d in docs)
    ledger = MIGRATION / "docx-geometry-macos-arm64.json"
    reviewed = read(ledger)["documents"]
    expected = {
        key: dict(before=k, after=r["after"], changes=r["changes"])
        for k, r in reviewed.items()
        for key in r["cases"]
        if key != "wmf-00"
    }
    assert {d["key"]: d["geometry"] for d in docs if "geometry" in d} == expected
    pages = word_pages(folder / "word-cjk", "matrix")
    return dict(
        ledger=digest(ledger), report=digest(report), archives=len(docs), geometry=len(expected), reader=pages
    )


def metafile_exports(report, rows):
    """绑定合并文档、七种实际导出、双端 PDF 页面记录和人工裁决，拒绝重用过期产物。"""
    from check_chain import TYPES

    path = report.parent / "exports.json"
    record = read(path)
    assert record["input"] == digest(report)
    directory = report.parent / record["folder"]
    assert directory.parent == report.parent and directory.name.startswith("exports-")
    assert read(directory / "checks.json") == record
    word = word_pages(directory / "word", "metafiles")
    assert {key: word[key] for key in ("documents", "pages", "reviewed")} == record["word"]
    groups = record["groups"]
    assert len(groups) == 6 and len(TYPES) == 7
    ids = []
    pages = exact = 0
    exceptions = {}
    for name, group in groups.items():
        case_ids = group["cases"]
        ids.extend(case_ids)
        assert len(case_ids) == 15 and all(
            rows[k]["file"].endswith("." + name.split("-")[0]) for k in case_ids
        )
        assert group["images"] == sorted({rows[k]["svg"] for k in case_ids if "svg" in rows[k]})
        folder = directory / name
        assert read(folder / "progress.json") == group and set(group["outputs"]) == set(TYPES)
        for fmt, ext in TYPES.items():
            check = group["outputs"][fmt]
            artifact = folder / fmt / ("文档." + ext)
            assert digest(artifact) == check["sha256"]
            if fmt != "pdf":
                assert check["bytes"] == artifact.stat().st_size
                assert check["check"] == (
                    "package_and_readback" if fmt in ("docx", "epub") else "full_content"
                )
                continue
            data = read(folder / "pages.json")
            assert check["reference"] == digest(folder / "reference.pdf")
            assert data["sha"] == [check["reference"], check["sha256"]]
            assert data["metadata"] and data["content"] is data["reading"] is None
            assert data["counts"] == [check["pages"]] * 2 and len(data["pages"]) == check["pages"]
            assert sum(p["rgb"] for p in data["pages"]) == check["exact"]
            records = [read(directory / "pdf" / key / "record.json")["pages"] for key in data["sha"]]
            changed = [
                dict(page=i, rgb=[a[i]["rgb"] for a in records], visual=p["visual"])
                for i, p in enumerate(data["pages"])
                if not p["rgb"]
            ]
            assert check["review"] == changed
            if changed:
                exceptions[name] = changed
            pages += check["pages"]
            exact += check["exact"]
    assert sorted(ids) == sorted(rows)
    assert (
        exceptions
        == read(directory / "page-differences.json")
        == read(MIGRATION / "metafile-pages-macos-arm64.json")
    )
    return dict(
        sha256=digest(path),
        groups=len(groups),
        word=word,
        outputs=len(groups) * len(TYPES),
        pdf_pages=pages,
        rgb_equal=exact,
    )


def metafiles():
    """复核独立图元包和离线 CLI 的指纹，防止以重复输入或缺少某种表格组合获得通过。"""
    base = ROOT.parent / "metafile-render/review-artifacts/rust-port"
    native = OUTPUT / "metafile-1.0.0"
    (wheel,) = native.glob("metafile_render-1.0.0-*.whl")
    review = ROOT.parent / "metafile-render/tools/rust_port/viewport-macos-arm64.json"
    changes = read(review)
    suites = {}
    for label, directory, size, expected in (
        ("real", base, 90, 15),
        ("generated", base / "generated-run", 647, 2),
    ):
        ir = read(directory / "ir-diff.json")
        rendered = read(directory / "candidate/render-diff.json")
        summary = rendered["summary"]
        approved = changes[label]
        assert ir["files"] == size and len(approved) == ir["reviewed"] == expected
        assert ir["matched"] == size - expected and not ir["differences"]
        assert {v["key"] for v in ir["reviewed_changes"]} == set(approved)
        assert len(rendered["cases"]) == summary["cases"] == size * 4 and not summary["failed"]
        assert summary["reviewed_changes"] == expected * 4
        keys = {entry["key"] for entry in read(directory / "reference/summary.json")}
        assert len(keys) == size
        assert {(c["key"], c["format"]) for c in rendered["cases"]} == {
            (key, fmt) for key in keys for fmt in ("png", "svg", "jpeg", "webp")
        }
        for c in rendered["cases"]:
            if c["key"] in approved:
                pair = approved[c["key"]]["outputs"][c["format"]]
                assert c["reviewed_change"] == pair
                for side, folder in (("reference", "reference"), ("rust", "candidate")):
                    assert (
                        digest(directory / folder / c["key"] / ("image." + c["format"]))
                        == pair[side]["sha256"]
                    )
            else:
                assert "reviewed_change" not in c and "outcomes" not in c
        suites[label] = dict(inputs=size, matched=ir["matched"], reviewed=expected, renders=summary["cases"])
    assert read(base / "bindings-diff.json") == [
        dict(inputs=90, bindings=360, cli=360),
        dict(inputs=647, bindings=2588, cli=0),
    ]
    report = OUTPUT / "m8-metafiles/result.json"
    result = read(report)
    assert result["review"] == digest(review)
    import tarfile
    with tarfile.open(native / "metafile-render-1.0.0-macos-arm64.tar.gz") as tar:
        binary = tar.extractfile("metafile-render-1.0.0-macos-arm64/metafile-render").read()
    assert result["library"] == sha256(binary).hexdigest() and result["wheel"] == digest(wheel)
    assert result["archive"] == digest(DIST / (NAME + ".tar.gz"))
    assert result["program"] == digest(RELEASE / "docvortex-rs")
    assert result["worker"] == digest(RELEASE / "docvortex-pdf-worker")
    rows = {row["id"]: row for row in result["rows"]}
    assert len(rows) == len(result["rows"]) == 90
    assert set(rows) == {entry["key"] for entry in read(base / "reference/summary.json")}
    for key, row in rows.items():
        assert digest(base / "corpus" / row["file"]) == key
        if "svg" in row:
            assert digest(base / "reference" / key / "image.svg") == row["old_svg"]
            assert digest(base / "candidate" / key / "image.svg") == row["svg"]
            outcome = read(base / "candidate" / key / "record.json")["svg"]["outcome"]
            assert (
                row["size"] == [outcome["width"], outcome["height"]] and row["partial"] == outcome["partial"]
            )
        else:
            assert row["error"]
    doc = result["doc"]
    assert doc["input"] == digest(OUTPUT / "oracle/source/demo/ms_office_docs/docx_01.doc")
    assert len(doc["real_calls"]) == 38 and sum(doc["real_calls"].values()) == 39
    assert set(doc["real_calls"]) == set(doc["bundle"]) <= {r.get("svg") for r in rows.values()}
    assert Counter(doc["bundle"].keys()) == doc["markdown"] and sum(doc["bundle"].values()) == 77
    expected = {
        (key, nested, "image/" + prefix + Path(r["file"]).suffix[1:])
        for key, r in rows.items()
        for nested in (False, True)
        for prefix in ("", "x-")
    }
    checks = result["docx"]
    assert {(c["id"], c["nested"], c["mime"]) for c in checks} == expected and len(checks) == 360
    counts = Counter(c["kind"] for c in checks)
    assert counts == {"svg": 318, "placeholder": 36, "equation": 6}
    from metafile_delivery import vector_warnings

    for entry in checks:
        key = entry["id"]
        assert entry["warnings"] == vector_warnings(key, entry["mime"], rows[key])
    warnings = Counter(w.split()[1] for entry in checks for w in entry["warnings"])
    assert warnings == {"Rendered": 72, "Failed": 20, "Vector": 16}
    previews = result["previews"]
    targets = {
        (key, suffix)
        for key, r in rows.items()
        for suffix in ("docx", "pptx", "xlsx", "rtf", "odt", "ods", "odp", "doc", "ppt", "xls")
        if r["file"].endswith(".wmf") or suffix not in ("doc", "ppt", "xls")
    }
    assert {(v["id"], v["suffix"]) for v in previews} == targets and len(previews) == 675
    distribution = Counter(v["kind"] for v in previews)
    assert distribution == {"svg": 574, "placeholder": 47, "no_image": 54}
    for entry in checks + previews:
        r = rows[entry["id"]]
        assert len(entry["protocol"]) == 64
        if entry["kind"] == "svg":
            assert entry["old"] == r["old_svg"] and entry["actual"] == r["svg"]
        elif entry["kind"] == "placeholder":
            assert "error" in r and entry["old"] == entry["actual"] and entry["actual"]
        else:
            if entry["kind"] == "equation":
                assert r["source"] == "wmf" and not entry["nested"]
            assert entry["old"] is entry["actual"] is None
    return dict(
        sha256=digest(report),
        library=result["library"],
        wheel=result["wheel"],
        standalone=len(rows),
        review=result["review"],
        suites=suites,
        reuse=metafile_exports(report, rows),
        svg=sum("svg" in row for row in rows.values()),
        doc_svg=sum(doc["bundle"].values()),
        docx=counts,
        warnings=warnings,
        previews=distribution,
    )


def performance():
    """由五轮配对与反序记录重建报告，检查每项超线指标和逐项表格。"""
    result = bench_report.summarize(OUTPUT / "M8-performance")
    summary = MIGRATION / "performance-macos-arm64.json"
    assert result == read(summary)
    assert bench_tables.tables(result) == summary.with_suffix(".md").read_text()
    return {
        key: result[key]
        for key in (
            "forward",
            "reverse",
            "pairs",
            "checked_files",
            "raw_sha256",
            "flagged",
            "confirmed",
            "reverse_only",
            "missing_reverse",
        )
    }


def main():
    """新验收显式指定全量回归目录。复查只核验现有索引，缺项不会覆盖原证据。"""
    parser = ArgumentParser(description=__doc__)
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--regression", type=Path)
    choice.add_argument("--check", action="store_true")
    args = parser.parse_args()
    assert not sys.flags.optimize
    folder = ROOT / read(INDEX)["regression"]["folder"] if args.check else args.regression
    import epub_figures
    import check_extended

    report = dict(
        regression=regression(folder),
        coverage=cases(),
        related_formats=related_formats(),
        additional_products=extra_products(),
        pdf_text=pdf_text(),
        formula_evidence=formula_evidence(),
        assets=asset_evidence(),
        flow=flow(),
        delivery=delivery(),
        independent=check_extended.verify(),
        word=word_geometry_evidence(),
        epub=epub_figures.verify(),
        metafiles=metafiles(),
        performance=performance(),
    )
    report["evidence"] = {
        p.name: digest(p)
        for p in sorted(MIGRATION.iterdir())
        if p.suffix in (".json", ".md") and p not in (INDEX, MIGRATION / "progress.json")
    }
    if args.check:
        assert read(INDEX) == report
    else:
        bench_pair.save(INDEX, report)
    print("checked", INDEX, report["regression"]["folder"], report["performance"]["pairs"], "pairs")


if __name__ == "__main__":
    main()
