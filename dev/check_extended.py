"""从两个实际归档重建独立消费方，输入由 v0.11.2 产生。验收工具不参与产品运行。"""

from argparse import ArgumentParser
from collections import Counter
from hashlib import sha256
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from offline import DIST, NAME, SDK, ROOT, digest, sandbox, unpack, validate_guards

SUITE = Path(__file__).resolve().parent / "consumer_suite"
RECORD = ROOT / "migration/consumer-macos-arm64.json"


def load(path):
    """始终重新读取记录，目录变化时不能复用内存中的旧条目。"""
    return json.loads(path.read_bytes())


def save(path, value):
    """用同目录原子替换发布一份完整检查结果。"""
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as f:
        json.dump(value, f, ensure_ascii=False, indent=1)
        f.write("\n")
    Path(f.name).replace(path)


def execute(file, cwd, work, log):
    """以固定解释器运行一个开发期步骤。实包应用另行限制程序、路径和网络权限。"""
    env = dict(os.environ, PROJ=str(ROOT), CLIENT_SPACE=str(work), OPENBLAS_NUM_THREADS="1")
    with log.open("wb") as out:
        subprocess.run([sys.executable, "-IB", SUITE / file], cwd=cwd, env=env, stdout=out, check=True)
    print("verified", file, cwd.name, flush=True)


def prepare(folder, work):
    """编译一次仅依赖实包的应用，目录与 Cargo 缓存均为新建，示例来自同一包的 README。"""
    sdk = unpack(work, SDK)
    archive = digest(DIST / (SDK + ".tar.gz"))
    (work / "sdk-hash").write_text(archive)
    app = work / "应用"
    source = app / "src"
    source.mkdir(parents=True)
    text = (sdk / "README.md").read_text()
    assert text == (ROOT / "docs/sdk.md").read_text()
    deps = text.split("```toml\n")[1].split("```")[0]
    snippets = [row.split("```")[0] for row in text.split("```rust\n")[1:]]
    assert len(snippets) == 3
    (app / "Cargo.toml").write_text(
        # 模型裁图测试直接交换原始 JSON。最小 SDK 项目另由 check_consumer.py 独立构建。
        '[package]\nname="dv-regions"\nversion="0.1.0"\nedition="2024"\n' + deps + '\nserde_json = "1"\n'
    )
    shutil.copy2(SUITE / "main.rs", source)
    shutil.copytree(SUITE / "bin", source / "bin")
    (source / "regions.rs").write_text(snippets[1])
    guide = (SUITE / "guide.rs.in").read_text().replace("// GUIDE", snippets[2])
    (source / "bin/guide.rs").write_text(guide)
    stage = folder / "pixels"
    stage.mkdir()
    shutil.copy2(source / "regions.rs", stage)
    shutil.copy2(source / "bin/guide.rs", stage)
    fixtures = stage / "fixtures"
    fixtures.mkdir()
    for key in ("original", "frames", "codec", "color", "array"):
        execute(f"images/{key}.py", fixtures, work, stage / f"{key}-reference.log")
    for item in fixtures.iterdir():
        assert item.suffix in {".bin", ".txt"}
        shutil.copy2(item, source / "bin")
    tools = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()) / "bin"
    cargo = work / "empty"
    cargo.mkdir()
    env = dict(
        CARGO_HOME=str(cargo),
        HOME=str(work),
        TMPDIR=str(work),
        PATH=str(tools) + ":/usr/bin:/bin",
        CARGO_BUILD_JOBS="3",
        CARGO_NET_OFFLINE="true",
    )
    cmd = [
        *sandbox(),
        "/usr/bin/env",
        "DYLD_FALLBACK_LIBRARY_PATH=" + str(tools.parent / "lib"),
        tools / "cargo",
        "build",
        "--offline",
        "--release",
        "--config",
        f"../{SDK}/.cargo/config.toml",
    ]
    with (folder / "cargo.log").open("wb") as log:
        subprocess.run(cmd, cwd=app, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    caches = {str(p.relative_to(cargo)) for p in cargo.rglob("*") if p.is_file()}
    assert caches <= {
        "registry/CACHEDIR.TAG",
        ".global-cache",
        ".package-cache",
        ".package-cache-mutate",
    }, caches
    shutil.copy2(app / "Cargo.lock", folder)
    binaries = app / "target/release"
    programs = ["dv-regions", *[p.stem for p in sorted((source / "bin").glob("*.rs"))]]
    report = dict(
        sdk=archive,
        cargo_files=sorted(caches),
        programs={k: digest(binaries / k) for k in programs},
        worker=digest(sdk / "runtime/bin/docvortex-pdf-worker"),
    )
    for name in ("after", "checked", "codec", "color", "array"):
        binary = binaries / name
        validate_guards(app, [binary])
        output = subprocess.check_output(
            [*sandbox([binary]), binary], env={"PATH": "/nonexistent"}, cwd=app
        )
        (stage / (name + ".log")).write_bytes(output)
    save(folder / "build.json", report)
    print("independent programs", len(programs), flush=True)


def run():
    """按依赖执行双向调用。独立保留每轮原始记录，关闭临时应用时一并清除编译缓存。"""
    import docvortex

    assert docvortex.__version__ == "0.11.2" and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    folder = Path(tempfile.mkdtemp(prefix="consumers-", dir=ROOT / "output/accepted"))
    print("folder", folder, flush=True)
    save(folder / "identity.json", identity())
    with tempfile.TemporaryDirectory(prefix="实际离线应用 ") as temp:
        work = Path(temp).resolve()
        prepare(folder, work)
        for key, scripts in [
            ("pixels", ["region_inputs", "regions"]),
            ("matrix", ["matrix", "check_matrix"]),
            ("session", ["sessions"]),
            ("visual", ["visual"]),
            ("filetypes", ["filetypes"]),
            ("inputs", ["inputs", "check_inputs"]),
            ("reopen", ["inputs", "check_inputs"]),
            ("html", ["inputs", "check_inputs", "check_html"]),
            ("transaction", ["transactions"]),
        ]:
            where = folder / key
            where.mkdir(exist_ok=True)
            for script in scripts:
                execute(script + ".py", where, work, where / (script + ".log"))
    return folder


def collection(folder):
    """按相对路径和内容摘要绑定原始材料，排除桌面元数据和解释器缓存。"""
    h = sha256()
    count = 0
    for item in sorted(folder.rglob("*")):
        if item.name == ".DS_Store" or "__pycache__" in item.parts:
            continue
        assert not item.is_symlink(), item
        if item.is_file():
            h.update((str(item.relative_to(folder)) + " " + digest(item) + "\n").encode())
            count += 1
    assert count
    return dict(files=count, hash=h.hexdigest())


def identity():
    """运行前后均核对构建脚本、消费方代码和实包，避免跨版本复用测试结果。"""
    worker = digest(DIST / SDK / "runtime/bin/docvortex-pdf-worker")
    assert worker == digest(DIST / NAME / "bin/docvortex-pdf-worker")
    return dict(
        cli=digest(DIST / (NAME + ".tar.gz")),
        sdk=digest(DIST / (SDK + ".tar.gz")),
        worker=worker,
        driver=digest(Path(__file__)),
        test_sources=collection(SUITE),
    )


def pixels(stage, build, regions):
    """核实名义页数外的真实区域、诊断、像素和图像边界结果。两个 PDF 集合按内容排重。"""
    area = load(stage / "actual/report.json")
    known = load(stage / "old/index.json")
    assert digest(stage / "regions.rs") == area["source"] == regions["example"]
    assert area["sdk"] == build["sdk"] and area["binary"] == build["programs"]["dv-regions"]
    assert set(known["inputs"]) == set(area["cases"]) and area["stats"] == known["counts"]
    for label, script, size in [("after", "original", 12), ("checked", "frames", 96)]:
        log = stage / (label + ".log")
        assert (
            digest(log) == digest(stage / (script + "-reference.log"))
            and len(log.read_text().splitlines()) == size
        )
    assert (stage / "color.log").read_text().strip() == "2552 crops both shapes and pixels verified"
    assert (stage / "codec.log").read_text().strip() == "96 encoded outputs, differences []"
    assert (stage / "array.log").read_text().strip() == "accepted=207 rejected=1713 mismatch=0"
    images = dict(rotate=12, bounds=96, color=2552, codec=96, array_success=207, array_reject=1713)
    totals = Counter(regions["counts"])
    totals.pop("regions")
    documents = {v["pdf"] for v in regions["files"].values()}
    extra = Counter()
    for k, s in area["cases"].items():
        path = stage / "old" / k / "regions.json"
        assert digest(path) == s["reference"] == known["inputs"][k]
        assert digest(stage / "actual" / k / "results.json") == s["results"] and not s["delta"]
        data = load(path)
        assert data["source"] not in documents
        documents.add(data["source"])
        extra.update(s["counts"])
        extra.update(documents=1, pages=len(data["pages"]))
    assert extra.pop("rgb") == extra["table"] + extra["none"] == 1510
    totals.update(extra)
    assert totals == dict(documents=87, pages=345, table=1114, none=1487, error=1)
    assert len(documents) == totals["documents"]
    return images, dict(totals)


def check_program(app, build, name):
    """只接收本次空缓存构建的二进制及对应 Rust 源码。"""
    assert app["sdk"] == build["sdk"] and app["worker"] == build["worker"]
    assert app["source"] == digest(SUITE / "bin" / (name + ".rs"))
    assert build["programs"][name] == app.get("program", app.get("binary"))


def check_reopen(folder, build, formats):
    """检验两次回读的解析结果，并明确保留旧版相对路径表格图片无法再存为 Bundle 的边界。"""
    stages = {}
    for label, count in [("reopen", 105), ("html", 84)]:
        data = load(folder / label / "comparison.json")
        check_program(data["app"], build, "retryread")
        assert not data["issues"] and len(data["results"]) == len(data["app"]["jobs"]) == count
        calls = data["calls"]
        assert calls["metadata"] == count
        assert calls["parse"] + calls.get("parse_error", 0) == count
        assert calls["bundle_ok"] + calls["bundle_error"] == calls["parse"]
        errors = {}
        for key, row in data["results"].items():
            if "bundle_error" in row:
                errors[key] = row["bundle_error"]
            if "parse_error" in row:
                assert row["parse_error"]["code"] == "pdf_ocr_unsupported"
        paths = ["to-html"] if label == "reopen" else ["original", "from-bundle"]
        assert set(errors) == {x + "-" + y for x in ["docx", "xlsx"] for y in paths}
        stages[label] = dict(calls=calls, bundle_errors=errors)
    html = folder / "html"
    guide = load(html / "guide.json")
    assert digest(folder / "pixels/guide.rs") == guide["source"] and build["sdk"] == guide["sdk"]
    assert guide["program"] == build["programs"]["guide"] and set(guide["passed"]) == formats
    report = load(html / "html.json")
    assert (
        report["source"] == digest(SUITE / "bin/singlehtml.rs")
        and report["exe"] == build["programs"]["singlehtml"]
    )
    recovered = load(html / "images.json")["counts"]
    assert recovered == dict(src=77, html=21, pdf_pages=58, tables=2)
    return stages, recovered


def check_transactions(stage, cli):
    """安装中断后应恢复现场并可立即重试，已有同内容资产也必须接受逐项复查。"""
    tests = load(stage / "verified.json")
    assert tests["archive"] == cli
    steps = tests["cases"]
    assert len(steps) == 19
    for op in ("new", "replace", "mixed", "export"):
        assert steps[op + "-rollback"]["code"] == 1
        assert steps[op + "-retry"]["code"] == 0 and steps[op + "-retry"]["tree"]
    return len(steps)


def locate(path):
    """限定报告目录，避免录入意外指向其它批次的路径或外部目录。"""
    folder = Path(path).resolve(strict=True)
    assert folder.parent == ROOT / "output/accepted" and folder.name.startswith("consumers-")
    return folder


def summarize(path):
    """复核各阶段原始证据和当前格式矩阵，汇总时不重复计算图像、区域或重试。"""
    folder = locate(path)
    current = identity()
    assert current == load(folder / "identity.json")
    master = load(ROOT / "output/m8-consumer.json")
    assert (
        master["archive"] == current["sdk"]
        and load(ROOT / "output/m8-delivery.json")["archive"] == current["cli"]
    )
    build = load(folder / "build.json")
    assert build["sdk"] == current["sdk"] and build["worker"] == current["worker"]
    assert set(build["programs"]) == {
        "dv-regions",
        "guide",
        *[p.stem for p in (SUITE / "bin").glob("*.rs")],
    }
    assert len(build["programs"]) == 13 and not any(
        k.startswith("registry/") and k != "registry/CACHEDIR.TAG" for k in build["cargo_files"]
    )
    images, regions = pixels(folder / "pixels", build, master["regions"])
    stress = load(folder / "session/verified.json")
    check_program(stress, build, "stress")
    obs = stress["observations"]
    assert len(stress["files"]) == 9 and [x["backend"] for x in obs] == ["session", "session", "legacy"]
    assert obs[0]["counts"] == dict(resume=3, cancel=3, shutdown=3, timeout=3, crash=3, empty=15)
    assert obs[1]["counts"] == obs[2]["counts"] == dict(pages=3014, empty=2)
    visual = load(folder / "visual/verified.json")
    check_program(visual, build, "visual")
    assert visual["pdf"] == digest(ROOT / "output/oracle/inputs/matrix-pdf.pdf")
    assert visual["counts"] == {
        "pixels": dict(total=357, errors=129),
        "session": dict(total=17, errors=13),
        "fresh": dict(total=17, errors=9),
        "legacy": dict(total=17, errors=9),
    }
    for kind, counts in visual["counts"].items():
        actual = load(folder / "visual" / kind / "actual.json")
        assert (
            len(actual) == counts["total"]
            and sum(r["error"] is not None for r in actual) == counts["errors"]
        )
        assert actual == load(folder / "visual" / kind / "reference.json")
    types = load(folder / "filetypes/verified.json")
    check_program(types, build, "filetypes")
    sizes = types["counts"]
    assert sizes == dict(groups=23, extensions=46, names=399, headers=29)
    groups, names, headers = load(folder / "filetypes/actual.json")
    assert [groups, names, headers] == load(folder / "filetypes/reference.json")
    assert len(groups) == sizes["groups"] and len(groups["INGESTIBLE_EXTENSIONS"]) == sizes["extensions"]
    assert len(names) == sizes["names"] and len(headers) == sizes["headers"]
    info = load(folder / "inputs/comparison.json")
    check_program(info["app"], build, "retryread")
    assert not info["issues"] and len(info["results"]) == len(info["app"]["jobs"]) == 205
    calls = info["calls"]
    assert calls["parse"] + calls["parse_error"] == calls["metadata"] + calls["metadata_error"] == 205
    errors = Counter(row["parse_error"]["code"] for row in info["results"].values() if "parse_error" in row)
    assert sum(errors.values()) == 87
    mat = load(folder / "matrix/verified.json")
    check_program(mat["app"], build, "matrix")
    assert (
        mat["verified"]["products"] == 147 and mat["verified"]["bundles"] == 21 and len(mat["rows"]) == 21
    )
    chain = load(ROOT / "migration/format-evidence.json")["cases"]
    assert all(v["folder"] == chain["matrix-" + name]["folder"] for name, v in mat["rows"].items())
    stages, recovered = check_reopen(folder, build, set(mat["rows"]))
    transactions = check_transactions(folder / "transaction", current["cli"])
    return dict(
        **current,
        folder=str(folder.relative_to(ROOT)),
        programs=build["programs"],
        images=images,
        regions=regions,
        session=obs,
        visual=visual["counts"],
        filetypes=sizes,
        transactions=transactions,
        inputs=calls,
        parse_errors=dict(errors),
        matrix=mat["verified"],
        reopen=stages,
        embedded=recovered,
        evidence=collection(folder),
    )


def verify():
    """按已登记批次从磁盘重算，报告文件与所有原始输出均需一致。"""
    report = load(RECORD)
    assert report == summarize(ROOT / report["folder"])
    return report


def main():
    """构建及实测、登记和复核分开，允许全量回归并行更新参照目录后再登记。"""
    if sys.flags.optimize:
        raise SystemExit("请启用 Python 断言")
    parser = ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--run", action="store_true", help="新建目录并从离线归档编译独立程序")
    modes.add_argument("--record", type=Path, help="核对指定批次和最新格式参照，更新迁移索引")
    modes.add_argument("--check", action="store_true", help="只读复核索引和已登记批次")
    args = parser.parse_args()
    if args.check:
        result = verify()
    else:
        folder = locate(args.record) if args.record else run()
        if args.record:
            assert identity() == load(folder / "identity.json")
            execute("check_matrix.py", folder / "matrix", folder, folder / "matrix/check_matrix.log")
        result = summarize(folder)
        if args.record:
            save(RECORD, result)
    print("verified", result["folder"], result["evidence"], flush=True)


if __name__ == "__main__":
    main()
