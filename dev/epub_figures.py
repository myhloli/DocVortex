"""从已交付的 EPUB 和原始样式复验两种浏览器排版。仅在开发机使用本地回环服务和 Playwright CLI。"""

from collections import Counter
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread
from zipfile import ZipFile

from lxml import etree as et

sys.path.insert(0, str(Path(__file__).resolve().parent))
from binary_checks import ROOT, digest, pairs

OUT = ROOT / "output"
STORE = OUT / "playwright"
INDEX = STORE / "epub-figures.json"
REVIEW = ROOT / "migration/epub-figures-macos-arm64.json"
CSS = "EPUB/styles/docvortex.css"
BODY = "EPUB/text/content.xhtml"


def read(file):
    """从本机保存的独立产物和裁决中读取实际记录。"""
    return json.loads(file.read_bytes())


def sources():
    """重用既有验收生成的文件，多次输出按正文和含摘要的图像引用去重。"""
    for _, _, file, _ in pairs("epub"):
        yield "M3", file
    for group in ["M5-iwork-corpus", "M6-ofd-corpus"]:
        for path in sorted((OUT / group / "products").glob("*/epub/out.epub")):
            yield group, path
    for key, item in read(ROOT / "migration/format-evidence.json")["cases"].items():
        yield "M5-all", ROOT / item["folder"] / "products" / key / "epub/out.epub"
    base = OUT / "m8-metafiles"
    index = read(base / "exports.json")
    for name in index["groups"]:
        yield "metafiles", base / index["folder"] / name / "epub/文档.epub"


def prepare(folder, ledger):
    """校验文件内容后仅提供静态正文和相关素材，使用两端实际样式的精确差值。"""
    old = (OUT / "oracle/source/src/docvortex/resources/epub/docvortex.css").read_bytes()
    new = (ROOT / "resources/epub/docvortex.css").read_bytes()
    assert [digest(old), digest(new)] == ledger["styles"] and new.startswith(old)
    books = {}
    counts = Counter()
    for group, file in sources():
        with ZipFile(file) as z:
            assert z.read(CSS) == new, file
            raw = z.read(BODY)
            key = digest(raw)
            if key in books:
                continue
            tree = et.fromstring(raw, parser=et.XMLParser(resolve_entities=False, no_network=True))
            pictures = list(tree.iter("{*}img"))
            if not pictures:
                continue
            assert not any(True for _ in tree.iter("{*}script"))
            standalone = 0
            for img in pictures:
                src = img.get("src")
                assert src == "../assets/" + Path(src).name
                ref = "EPUB/" + src[3:]
                data = z.read(ref)
                assert digest(data) == Path(src).stem
                standalone += int("docvortex-visual-body--image" in img.getparent().get("class", "").split())
                if folder:
                    write(folder / key / ref, data)
            if folder:
                write(folder / key / BODY, raw)
                write(folder / key / CSS, old)
            counts[group] += 1
            books[key] = [len(pictures), standalone]
    assert dict(counts) == ledger["cases"]
    assert len(books) == ledger["documents"] and sum(v[0] for v in books.values()) == ledger["images"]
    assert sum(v[1] for v in books.values()) == ledger["figures"]
    index = json.dumps({k: v[0] for k, v in books.items()}, sort_keys=True, separators=(",", ":"))
    assert digest(index.encode()) == ledger["content"]
    if folder:
        write(
            folder / "index.json",
            json.dumps(dict(books=books, screens=ledger["screens"], delta=new[len(old) :].decode())).encode(),
        )
        write(
            folder / "reader.html",
            b'<!doctype html><meta charset="utf-8"><style>body{margin:0}iframe{display:block;border:0}</style><iframe width="392" height="800"></iframe>',
        )
    return books


def write(path, raw):
    """只向临时目录下的固定路径写入已验证素材。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(raw)


def run_browser(origin, browser, ledger, work):
    """每次使用独立的无持久化阅读器，用 CLI 返回的原始测量值核实页面，而非仅依赖进程退出码。"""
    cli = os.environ.get("PWCLI", "playwright-cli")
    prefix = [cli, "--session=" + work.name + "-" + browser]
    source = Path(__file__).with_suffix(".js")
    rows = {}

    def invoke(*args):
        """保留实际阅读器日志，脚本加载和解码错误不得被当成空书。"""
        return subprocess.check_output([*prefix, *args], cwd=work, text=True, timeout=150)

    try:
        invoke("open", "--browser", browser)
        for scale in ledger["readers"]:
            rows[scale] = []
            for part in range((ledger["documents"] + 51) // 52):
                invoke("goto", f"{origin}/reader.html?scale={scale}&part={part}")
                raw = invoke("run-code", "--filename=" + str(source))
                assert raw.startswith("### Result\n"), raw[:300]
                rows[scale].append(json.loads(raw.splitlines()[1]))
            print(browser, scale, "measured", flush=True)
    finally:
        invoke("close")
    return rows


def collect(ledger):
    """短时只监听回环地址，关闭浏览器和服务后移除展开的阅读材料。"""
    STORE.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="dvbook", dir=STORE) as tmp:
        work = Path(tmp)
        folder = work / "static"
        prepare(folder, ledger)
        reports = {}
        with ThreadingHTTPServer(
            ("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory=str(folder))
        ) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                origin = "http://127.0.0.1:" + str(server.server_port)
                for browser in ["webkit", "firefox"]:
                    reports[browser] = run_browser(origin, browser, ledger, work)
            finally:
                server.shutdown()
                thread.join()
        return reports


def validate(ledger, reports, books):
    """按两种字号、四个视口和两种浏览器验证覆盖数及越界、失真和非独立图片的尺寸。"""
    assert set(reports) == {"webkit", "firefox"}
    for engine, scales in reports.items():
        assert set(scales) == set(ledger["readers"])
        for scale, rows in scales.items():
            assert len(rows) == (ledger["documents"] + 51) // 52 and all(not r["issues"] for r in rows)
            observed = [entry for r in rows for entry in r["sources"].items()]
            assert len(observed) == len(books) and dict(observed) == books
            changes = [v for r in rows for v in r["changed"]]
            for key, width, height, pos, before, after in changes:
                assert [width, height] in ledger["screens"] and 0 <= pos < books[key][0]
                assert before != after and not after[2] and min(after[:2]) > 0
            metrics = {
                k: sum(r[k] for r in rows)
                for k in ("docs", "calls", "loaded", "independent", "clippedBefore", "clippedAfter")
            }
            metrics.update(changed=len(changes), issues=0, docs_changed=len({r[0] for r in changes}))
            assert metrics == ledger["readers"][scale][engine], (engine, scale, metrics)
            assert metrics["clippedAfter"] == 0 and metrics["calls"] == ledger["images"] * len(
                ledger["screens"]
            )
    return ledger["readers"]


def verify():
    """交付索引复算归档和核实结果，不要求接收离线包的用户安装阅读器。"""
    ledger = read(REVIEW)
    books = prepare(None, ledger)
    metrics = validate(ledger, read(INDEX), books)
    reports = read(OUT / "exports/epub-report.json")
    assert len(reports) == 120 and all(
        r["figure_style"] == ledger["styles"] and not r["error"] and not r["differences"] for r in reports
    )
    return dict(
        archives=len(reports), source=ledger["content"], results=digest(INDEX.read_bytes()), readers=metrics
    )


if __name__ == "__main__":
    assert not sys.flags.optimize
    if sys.argv[1:] == ["--run"]:
        ledger = read(REVIEW)
        reports = collect(ledger)
        validate(ledger, reports, prepare(None, ledger))
        staged = INDEX.with_suffix(".tmp")
        staged.write_text(json.dumps(reports, indent=1) + "\n")
        staged.replace(INDEX)
    else:
        assert sys.argv[1:] == ["--check"]
    print("checked", verify()["results"])
