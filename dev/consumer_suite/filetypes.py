"""比对固定版文件分类集合、扩展名查询和有界文件头判定。"""

from pathlib import Path
import json
import os
import sys
import subprocess

from docvortex.document import filetypes as ft
from docvortex.document.source import source_file_suffix

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, digest, sandbox, validate_guards


def cases():
    """每个登记后缀覆盖短名称、路径、锁文件等写法，另测点号与未知类型。"""
    names = [
        variant
        for ext in sorted(ft.INGESTIBLE_EXTENSIONS)
        for variant in (
            ext,
            "." + ext.upper(),
            "文件.备份." + ext,
            "有 空格/~$稿件." + ext.upper(),
            "~$父目录/正文." + ext,
            "~$." + ext,
            "。。。." + ext,
            ".." + ext.upper(),
        )
    ]
    names += [
        "",
        ".",
        "..",
        "...",
        "a.",
        "a.b.",
        "a.b..",
        "a/..",
        "dir/.hidden",
        "dir/.doc",
        "dir/..doc",
        "dir/..a.doc",
        "dir/...doc",
        "dir/...",
        "dir/.doc/",
        "dir/....PDF/.",
        "./a.b",
        ".a.b",
        "dir/a.",
        "dir/file.tar.gz",
        "no/extension",
        "pdf ",
        " PDF",
        "abc.ΤΕΛΟΣ",
        ".未知",
        "普通稿",
        "x.pdf/.",
        "x.doc/..",
        "dir/~$x.txt",
        "dir/~$x",
        "dir/name.MOBI",
    ]
    headers = [
        prefix + body
        for prefix in (b"", b"\xef\xbb\xbf", b" " * 64, b"\r" * 65, b"?")
        for body in (b"{\\rtf1", b"{\\RTF2}", b"{\\rtf", b"{\\rtfoo}")
    ]
    headers += [
        b"Content-Type: multipart/related; boundary=abc\r\n\r\n",
        b'CONTENT-TYPE: MULTIPART/RELATED;\r\n BOUNDARY="a;b"\r\n',
        b"Content-Type: multipart/related",
        b"Content-Type: multipart/related (html); boundary=q",
        b"Content-Type: (html) multipart/related; boundary=q",
        b'Content-Type: multipart/related; boundary=""',
        b"Content-Type: multipart/mixed; boundary=q",
        b"Content-Type: text/html\r\n\r\nContent-Type: multipart/related; boundary=n",
        b"X-Info: " + b"x" * 65536 + b"\r\nContent-Type: multipart/related; boundary=y",
    ]
    return names, headers


def check(binary, scratch):
    """原版只生成参照。独立应用没有文件系统输入，也不能启动别的程序。"""
    names, headers = cases()
    sets = {
        key: sorted(value) if isinstance(value, frozenset) else value
        for key, value in vars(ft).items()
        if key.isupper() and not key.startswith("_")
    }
    queries = [
        [
            ft.normalize_parse_extension(s),
            ft.file_type_for_extension(s),
            ft.mime_type_for_extension(s),
            ft.mime_type_for_extension(s, default="备用"),
            ft.is_tiered_parse_extension(s),
            ft.is_page_range_parse_extension(s),
            ft.is_flash_only_parse_extension(s),
            ft.is_office_temp_lock_file(s),
            source_file_suffix(Path(s)),
        ]
        for s in names
    ]
    results = [[ft.rtf_header_offset(h), ft.has_mhtml_header(h)] for h in headers]
    payload = json.dumps([names, [list(v) for v in headers]], ensure_ascii=False).encode()
    Path("jobs.json").write_bytes(payload)
    Path("reference.json").write_text(
        json.dumps([sets, queries, results], ensure_ascii=False, indent=1) + "\n"
    )
    validate_guards(scratch, [binary])
    output = subprocess.check_output(
        [*sandbox([binary]), binary], input=payload, cwd=scratch, env={"PATH": "/nonexistent"}
    )
    Path("actual.json").write_bytes(output)
    assert json.loads(output) == json.loads(Path("reference.json").read_bytes())
    return dict(
        groups=len(sets), extensions=len(ft.INGESTIBLE_EXTENSIONS), names=len(names), headers=len(headers)
    )


def main():
    """把比对范围与本次独立程序、源码及交付包关联。"""
    work = Path(os.environ["CLIENT_SPACE"])
    binary = work / "应用/target/release/filetypes"
    counts = check(binary, work)
    result = dict(
        sdk=(work / "sdk-hash").read_text(),
        worker=digest(work / SDK / "runtime/bin/docvortex-pdf-worker"),
        source=digest(Path(__file__).parent / "bin/filetypes.rs"),
        program=digest(binary),
        counts=counts,
    )
    Path("verified.json").write_text(json.dumps(result, indent=1) + "\n")
    print(counts)


if __name__ == "__main__":
    main()
