"""用独立安装包交叉核对 DocVortex、metafile-render 命令行和 Python 绑定，所有文档只在临时目录处理。"""

from collections import Counter
from hashlib import sha256
from itertools import product
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile

import docvortex as dv
from bs4 import BeautifulSoup
from loguru import logger
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from offline import ROOT, DIST, NAME, digest, run, sandbox, unpack, validate_guards
from oracle import dump, read
from package import VERSION
from verify_upstream import identity, BASE

sys.path.insert(0, str(BASE / "tests/unittest"))
import test_flash_office_metafile as helpers
from test_docx_table_metafiles import DocxConverter, _docx_with_image, _table_content

MF = ROOT.parent / "metafile-render/review-artifacts/rust-port"
MFD = ROOT / "output/metafile-1.0.0"
REVIEW = ROOT.parent / "metafile-render/tools/rust_port/viewport-macos-arm64.json"
OUT = ROOT / "output/m8-metafiles"
ARCHIVE = DIST / (NAME + ".tar.gz")


def standalone(work):
    """固定原件和原版成败、尺寸及部分渲染标志，独立命令行与解包后的绑定须输出相同 SVG。"""
    for label in ["python", "rust", "wheel", "inputs"]:
        (work / label).mkdir()
    import tarfile
    package = MFD / "metafile-render-1.0.0-macos-arm64.tar.gz"
    wheel = MFD / "metafile_render-1.0.0-cp311-abi3-macosx_14_0_arm64.whl"
    assert digest(package) == "384574fb875f9e3b9b8a8c39aa89e27a8275722ff372eb1965f2764783b8bb98"
    assert digest(wheel) == "45404e9e8602674bd76a3f965ab85e497d5f93215ecefd70c1c0aa6d6083d3cb"
    with tarfile.open(package) as tar:
        tar.extractall(work, filter="data")
    mf = work / "metafile-render"
    shutil.copy2(work / "metafile-render-1.0.0-macos-arm64" / mf.name, mf)
    with zipfile.ZipFile(wheel) as archive:
        archive.extractall(work / "wheel")
    validate_guards(work, [mf])
    jobs = []
    reviewed = read(REVIEW)["real"]
    assert len(reviewed) == 15
    for r in read(MF / "reference/summary.json"):
        src = MF / "corpus" / r["path"]
        assert digest(src) == r["key"] and r["options"]["dpi"] == 200
        assert src.name == r["key"] + src.suffix and Path(r["path"]).parent == Path("inputs")
        shutil.copyfile(src, work / r["path"])
        meta = r["results"]["svg"].get("outcome") or {}
        if r["key"] in reviewed:
            entry = reviewed[r["key"]]
            assert entry["options"] == r["options"] and entry["reason"]
            pair = entry["outputs"]["svg"]
            assert pair["reference"]["size"] == [meta["width"], meta["height"]]
            assert pair["reference"]["partial"] == meta["partial"]
            w, h = pair["rust"]["size"]
            meta = dict(width=w, height=h, partial=pair["rust"]["partial"])
        jobs.append(
            dict(
                id=r["key"],
                file=r["path"],
                ok="width" in meta,
                partial=meta.get("partial"),
                size=[meta.get("width"), meta.get("height")],
                backend=r["options"]["backend"],
            )
        )
    assert len(jobs) == len({j["id"] for j in jobs}) == 90
    dump(work / "cases.json", jobs)
    shutil.copyfile(ROOT / "dev/metafile_wheel.py", work / "probe.py")
    py = Path(sys.executable).resolve()
    proc = subprocess.run(
        [*sandbox([py]), py, "-IS", "probe.py"],
        cwd=work,
        env=dict(HOME=str(work), PATH="/nonexistent", TMPDIR=str(work)),
        capture_output=True,
    )
    assert proc.returncode == 0, proc.stderr[-1000:]
    rows = read(work / "py.json")
    for j, r in zip(jobs, rows, strict=True):
        assert r["id"] == j["id"]
        out = work / "rust" / (j["id"] + ".svg")
        run(
            work,
            mf,
            mf,
            j["file"],
            "--output",
            out,
            "--dpi",
            "200",
            "--backend",
            j["backend"],
            expected=int(not j["ok"]),
        )
        if j["ok"]:
            assert out.read_bytes() == (work / "python" / out.name).read_bytes()
            assert digest(out) == r["svg"]
            r["old_svg"] = digest(MF / "reference" / j["id"] / "image.svg")
            assert digest(MF / "candidate" / j["id"] / "image.svg") == r["svg"]
            if j["id"] in reviewed:
                pair = reviewed[j["id"]]["outputs"]["svg"]
                assert pair["reference"]["sha256"] == r["old_svg"] and pair["rust"]["sha256"] == r["svg"]
        else:
            assert "error" in r and not out.exists()
        r["file"] = j["file"]
    assert Counter(r["source"] for r in rows if "source" in r) == {"emf": 71, "wmf": 10}
    assert set(reviewed) <= {r["id"] for r in rows if "svg" in r}
    return dict(library=digest(mf), wheel=digest(wheel), rows=rows, review=digest(REVIEW))


def word(work, cli, worker, rows):
    """使用原 DOC 真实调用清单核对资源。删除文档后再从 Bundle 导出，逐文件确认内容与数量。"""
    corpus = read(MF / "corpus/manifest.json")
    source = BASE / "demo/ms_office_docs/docx_01.doc"
    (doc,) = [d for d in corpus["documents"] if d["source_sha256"] == digest(source)]
    shutil.copyfile(source, work / "真实 演示.doc")
    run(work, cli, worker, "bundle", "--legacy-bundle", "真实 演示.doc", "-o", "文档.bundle")
    (work / "真实 演示.doc").unlink()
    run(work, cli, worker, "export", "文档.bundle", "--format", "markdown", "-o", "导出/word.md")
    supplied = Counter(digest(x) for x in (work / "文档.bundle").rglob("*.svg"))
    used = Counter(digest(x) for x in (work / "导出").rglob("*.svg"))
    by_id = {r["id"]: r["svg"] for r in rows if "svg" in r}
    linked = {c["id"]: c["asset"] for c in corpus["cases"]}
    called = Counter(by_id[linked[x["case"]]] for x in doc["calls"])
    assert set(called) == set(supplied) and sum(called.values()) == 39 and len(called) == 38
    assert sum(supplied.values()) == 77 and used == Counter(set(supplied))
    return dict(input=doc["source_sha256"], real_calls=called, bundle=supplied, markdown=used)


def protocol(folder, version, key):
    """核对实际的 Bundle、两份 JSON 和素材清单，只将经字节验证的 SVG 路径、大小和摘要归一。"""
    data = [read(folder / name) for name in ("manifest.json", "model.json", "middle.json")]
    manifest, model, middle = data
    for obj in (model, middle):
        assert obj["metadata"]["producer"].pop("version") == version
    files = {p.relative_to(folder).as_posix() for p in (folder / "images").rglob("*") if p.is_file()}
    assert files == {v["path"] for v in manifest["assets"]}
    assert len(files) == len(manifest["assets"]) == (2 if key else 0)
    for entry in manifest["assets"]:
        file = folder / entry["path"]
        assert file.stat().st_size == entry["size"] > 0 and digest(file) == entry["sha256"] == key
        if file.suffix == ".svg":
            entry["size"] = "<verified-svg-size>"
    encoded = json.dumps(data, ensure_ascii=False, allow_nan=False, sort_keys=True)
    if key and any(name.endswith(".svg") for name in files):
        assert f"images/{key}.svg" in files
        encoded = encoded.replace(f"images/{key}.svg", "images/<verified-svg>.svg")
        encoded = encoded.replace(f'"sha256": "{key}"', '"sha256": "<verified-svg>"')
    return encoded


def vector_warnings(key, mime, value):
    """以独立图元库的真实结果核实 Office 警告中的格式、失败原因、诊断码和画布。"""
    ext = Path(value["file"]).suffix[1:]
    fmt = ext.upper()
    outcome = read(MF / "candidate" / key / "record.json")["svg"]["outcome"]
    if "error" in outcome:
        reason = outcome["error"]["message"]
        if reason == "input does not contain a valid WMF or EMF signature":
            return [
                f"WARN Vector image payload does not match WMF/EMF signature, part_name=word/media/image1.{ext}, "
                f"content_type={mime}. Using placeholder instead."
            ]
        return [f"WARN Failed to render {fmt} image with metafile-render: {reason}. Using placeholder instead."]
    if not outcome["partial"]:
        return []
    assert fmt == outcome["source_format"].upper()
    codes = sorted({d["code"] for d in outcome["diagnostics"]})[:16]
    return [
        f"WARN Rendered partial {fmt} image with metafile-render, diagnostics={codes}, "
        f"size={outcome['width']}x{outcome['height']}"
    ]


def embedded(work, cli, worker, item, nested, alternate):
    """交叉测试表格层级和 MIME。旧版预解析与完整上下文回退都要与归档程序相符。"""
    src = work / item["file"]
    ext = src.suffix[1:]
    mime = "image/" + ("x-" if alternate else "") + ext
    raw = _docx_with_image(src.read_bytes(), extension=ext, content_type=mime, nested=nested, next_table=True)
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        folder = Path(tmp)
        file = folder / "图片.docx"
        file.write_bytes(raw)
        ref = folder / "reference"
        new = folder / "bundle"
        dv.parse(file, keep_model_json=True).save_bundle(ref)
        warnings = []
        run(work, cli, worker, "bundle", "--legacy-bundle", file, "-o", new, logs=warnings)
        assert warnings == vector_warnings(item["id"], mime, item), (item["id"], warnings)
        left, right = dv.load_bundle(ref), dv.load_bundle(new)
        a, b = _table_content(left), _table_content(right)
        assert a == b and len(b) == 2 and "later table" in b[1], (a, b)
        assert all(t in b[0] for t in ["before", "after", "right cell"])
        assert ("outer cell" in b[0]) == nested
        with pytest.MonkeyPatch.context() as patch:
            # 两端都走文件入口，传原始字节会使旧版省去 source_file_suffix 扩展字段。
            patch.setattr(DocxConverter, "_preparse_tables_with_mammoth", lambda _self, _bytes: [])
            fallback = dv.parse(file, keep_model_json=True)
            assert _table_content(fallback) == a
            back = folder / "fallback"
            fallback.save_bundle(back)
            assert {f.relative_to(ref): digest(f) for f in ref.rglob("*") if f.is_file()} == {
                f.relative_to(back): digest(f) for f in back.rglob("*") if f.is_file()
            }
        file.unlink()
        soup = BeautifulSoup(a[0], "html.parser")
        images = soup.find_all("img")
        if not images:
            assert not nested and ext == "wmf" and soup.find("eq") and "svg" in item
            old = actual = None
            kind = "equation"
        else:
            (tag,) = images
            assert tag["alt"] == "Table logo"
            path = tag["src"]
            old = sha256(left.assets[path]).hexdigest()
            actual = sha256(right.assets[path]).hexdigest()
            if "svg" in item:
                assert path.endswith(".svg") and old == item["old_svg"] and actual == item["svg"]
                kind = "svg"
            else:
                assert path.endswith(".jpg") and old == actual
                kind = "placeholder"
        before = protocol(ref, "0.11.2", old)
        after = protocol(new, VERSION, actual)
        if before != after:
            dump(OUT / "before.json", json.loads(before))
            dump(OUT / "after.json", json.loads(after))
            raise AssertionError((item["id"], nested, mime))
        return dict(
            id=item["id"],
            nested=nested,
            warnings=warnings,
            mime=mime,
            kind=kind,
            old=old,
            actual=actual,
            protocol=sha256(before.encode()).hexdigest(),
        )


def containers(item):
    """用上游原有构造器替换十类容器内的图元。旧 Office 的预览构造器只接受 WMF。"""
    src = MF / "corpus" / item["file"]
    raw = src.read_bytes()
    for suffix in ("docx", "pptx", "xlsx"):
        yield suffix, getattr(helpers, "build_image_" + suffix)(raw)
    tag = b"\\emfblip " if src.suffix == ".emf" else b"\\wmetafile8 "
    yield "rtf", b"{\\rtf1 before {\\pict" + tag + raw.hex().encode("ascii") + b"} after\\par}"
    for suffix in ("odt", "ods", "odp"):
        data = getattr(helpers, f"build_{suffix}_fixture")()
        yield suffix, helpers._replace_zip_member(data, "Pictures/pixel.png", raw)
    if src.suffix == ".wmf":
        for suffix in ("doc", "ppt", "xls"):
            yield suffix, getattr(helpers, f"_build_{suffix}_with_wmf_preview")(raw)


def preview(work, cli, worker, item, suffix, raw):
    """核对非表格构造路径，已识别的公式或未识别的图片也要逐字段比对，不能当作渲染通过。"""
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        folder = Path(tmp)
        file = folder / ("图片." + suffix)
        file.write_bytes(raw)
        ref, new = folder / "reference", folder / "bundle"
        dv.parse(file, keep_model_json=True).save_bundle(ref)
        run(work, cli, worker, "bundle", "--legacy-bundle", file, "-o", new)
        file.unlink()
        entries = read(ref / "manifest.json")["assets"]
        old = actual = None
        if not entries:
            kind = "no_image"
        elif entries[0]["path"].endswith(".svg"):
            kind = "svg"
            old, actual = item["old_svg"], item["svg"]
        else:
            assert entries[0]["path"].endswith(".jpg") and "error" in item
            kind = "placeholder"
            old = actual = entries[0]["sha256"]
        before = protocol(ref, "0.11.2", old)
        assert before == protocol(new, VERSION, actual), (suffix, item["id"])
        return dict(
            id=item["id"],
            suffix=suffix,
            kind=kind,
            old=old,
            actual=actual,
            protocol=sha256(before.encode()).hexdigest(),
        )


def main():
    """全部调用完成且无缺项后才替换报告，按输入、目录和产物摘要保留重验依据。"""
    assert not sys.flags.optimize
    logger.remove()
    identity()
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="图元交叉验收 ") as tmp:
        work = Path(tmp).resolve()
        release = unpack(work, NAME)
        cli, worker = (release / "bin" / name for name in ("docvortex-rs", "docvortex-pdf-worker"))
        validate_guards(work, [cli, worker])
        report = standalone(work)
        report.update(archive=digest(ARCHIVE), program=digest(cli), worker=digest(worker))
        report["doc"] = word(work, cli, worker, report["rows"])
        checks = []
        for item, nested, alternate in product(report["rows"], (False, True), (False, True)):
            checks.append(embedded(work, cli, worker, item, nested, alternate))
            if len(checks) % 40 == 0:
                print(len(checks), Counter(c["kind"] for c in checks), flush=True)
        assert Counter(c["kind"] for c in checks) == {"svg": 318, "placeholder": 36, "equation": 6}
        report["docx"] = checks
        report["previews"] = [
            preview(work, cli, worker, item, suffix, raw)
            for item in report["rows"]
            for suffix, raw in containers(item)
        ]
        counts = Counter(entry["kind"] for entry in report["previews"])
        assert counts == {"svg": 574, "placeholder": 47, "no_image": 54}
        print("previews", len(report["previews"]), counts, flush=True)
        identity()
        dump(OUT / "result.tmp", report)
        os.replace(OUT / "result.tmp", OUT / "result.json")
        print("verified", digest(OUT / "result.json"), flush=True)


if __name__ == "__main__":
    main()
