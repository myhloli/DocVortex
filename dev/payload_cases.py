"""从标准图像签名、MIME 子类型、XML 字符编码与 Base64 填充构造公开载荷输入并完整比较错误消息。"""

from base64 import b64encode
import json
import itertools
import sys
import subprocess
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import semantic_assertions as a
from docvortex.assets import parse_image_data_uri_strict, validate_image_payload


def cases():
    """真实 SDK 的格式别名、扩展名与错误消息都需要保持。"""
    sigs = [
        b"GIF89a",
        b"GIF87a",
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"II*\0",
        b"MM\0*",
        b"BM",
        b"RIFF\0\0\0\0WEBP",
        b"<svg/>",
        b"<path/>",
        b"<svg",
        b"",
    ]
    # 分别保留文件名扩展和 MIME 两个入口，各自的别名及前导点规则不同。
    for ext, data in itertools.product(
        (
            "gif",
            "JPEG",
            ".Jpg",
            "jpg",
            "png",
            ".PNG",
            "PNG+xml",
            "TIF",
            "TIFF",
            "tif+xml",
            ".TIF",
            "BMP",
            "WebP",
            "webp+xml",
            "svg+xml",
            "SVG",
            "jpeg+xml",
            "",
            ".gif",
            "gif+zip",
            "webp",
            "ico",
            "unknown",
            "..TIFF",
        ),
        sigs,
    ):
        yield dict(op="signature", input=dict(data=data.hex(), extension=ext, assets=[]))
        yield dict(op="uri", input=dict(uri=f"data:image/{ext};base64,{b64encode(data).decode()}", assets=[]))
    for text in (
        "<svg/>",
        "<SVG/>",
        '<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><title>hello</title></svg>',
        '<svg xmlns="http://www.w3.org/2000/svg"><text>图</text></svg>',
        "<!DOCTYPE svg><svg/>",
        "<svg><text>A &amp; B</text></svg>",
        "<svg>",
        "<html></html>",
    ):
        for codec in ("utf8", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be", "utf-32"):
            data = text.encode(codec)
            yield dict(op="signature", input=dict(data=data.hex(), extension="svg", assets=[]))
    for prefix, data, end in itertools.product(
        ("data:image/png;base64,", "data:image/bmp;base64,", "data:image/tif;base64,"),
        ("", "Qk0", "Qk0x", "Qk0xZQ", "Qk0xZ", "Qk0xZQE", "Qk0xZQF", "Qk0xZQT", "Qk1"),
        ("", "=", "==", "===", "\n", "-", "\t", "+", "/"),
    ):
        yield dict(op="uri", input=dict(uri=prefix + data + end, assets=[]))


def main():
    """分别调用两个产品入口，将原版参数、返回的字节和诊断保存在隔离目录。"""
    a.identity()
    records = []
    different = []
    folder = a.ROOT / "output/payload-cases"
    folder.mkdir(exist_ok=True)
    for q in cases():
        v = q["input"]
        try:
            if q["op"] == "signature":
                result = validate_image_payload(bytes.fromhex(v["data"]), v["extension"])
            else:
                data, ext = parse_image_data_uri_strict(v["uri"])
                result = [data.hex(), ext]
            answer = dict(Ok=result)
        except ValueError as e:
            answer = dict(Err=str(e))
        got = json.loads(
            subprocess.check_output([a.BINARY], input=a.packed(q), env={"PATH": "/nonexistent"}, cwd="/")
        )["result"]
        records.append(dict(q=q, reference=answer, rust=got))
        if answer != got:
            different.append(len(records) - 1)
    raw = a.packed(records)
    (folder / "cases.json").write_bytes(raw)
    report = dict(
        program=a.digest(a.BINARY.read_bytes()),
        cases=a.digest(raw),
        calls=len(records),
        differences=different,
    )
    (folder / "report.json").write_bytes(a.packed(report))
    print(len(records), len(different), different[:8])
    a.identity()
    assert len(records) == 867 and not different


if __name__ == "__main__":
    main()
