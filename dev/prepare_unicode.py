"""按锁定版本提取开源字符数据。生成的资源随 Rust 库嵌入，运行时只用 Rust。"""
from importlib.metadata import distribution
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]


def export_badness():
    """将 ftfy 的 verbose 正则转换为 Rust verbose 模式，转义字符类内部的空格。"""
    from ftfy.badness import BADNESS_RE

    source = distribution("ftfy")
    assert source.version == "6.3.1"
    license_file = next(item for item in source.files if str(item).lower().endswith("/licenses/license.txt"))
    (ROOT / "licenses/ftfy-6.3.1.txt").write_text(license_file.read_text())
    pattern = re.sub(
        r"\[[^\]]+\]",
        lambda match: "".join("\\x{%x}" % ord(c) if c.isspace() else c for c in match[0]),
        BADNESS_RE.pattern,
    )
    (ROOT / "resources/unicode/badness.regex").write_text(
        "(?x)\n# Adapted character-class whitespace for Rust regex. Source: ftfy 6.3.1, "
        "Copyright 2023 Robyn Speer, Apache-2.0.\n" + pattern + "\n"
    )


def export_categories():
    """冻结参照版本使用的 Unicode 字符分类，存储连续范围的起点、通用类别、属性位与组合类。"""
    import struct
    import unicodedata as ucd
    assert ucd.unidata_version == "16.0.0"
    records = bytearray()
    previous = None
    for cp in range(0x110000):
        ch = chr(cp)
        flags = sum(1 << i for i, test in enumerate((
            ch.isalpha, ch.isdigit, ch.islower, ch.isupper, ch.isspace, ch.isnumeric, ch.isprintable, ch.isdecimal
        )) if test())
        current = (ucd.category(ch).encode("ascii"), flags, ucd.combining(ch))
        if previous != current:
            records.extend(struct.pack("<I2sBB", cp, *current))
            previous = current
    (ROOT / "resources/unicode/ucd-16.0.0.bin").write_bytes(records)


def export_math_names():
    """冻结名称含有 GREEK 或 MATHEMATICAL 的码点区间端点，用于脚标候选识别。"""
    import struct
    import unicodedata as ucd
    assert ucd.unidata_version == "16.0.0"
    result = bytearray()
    previous = False
    for cp in range(0x110000):
        name = ucd.name(chr(cp), "")
        hit = "GREEK" in name or "MATHEMATICAL" in name
        if hit != previous:
            result.extend(struct.pack("<I", cp))
            previous = hit
    (ROOT / "resources/unicode/math-names-16.0.0.bin").write_bytes(result)


def export_wide():
    """冻结宽字符和全角字符范围，用于代码面板中按宽度分别估计等宽步长。"""
    import struct
    import unicodedata as ucd
    assert ucd.unidata_version == "16.0.0"
    result = bytearray()
    previous = False
    for cp in range(0x110000):
        hit = ucd.east_asian_width(chr(cp)) in ("W", "F")
        if hit != previous:
            result.extend(struct.pack("<I", cp))
            previous = hit
    (ROOT / "resources/unicode/wide-16.0.0.bin").write_bytes(result)


if __name__ == "__main__":
    export_badness()
    export_categories()
    export_math_names()
    export_wide()
