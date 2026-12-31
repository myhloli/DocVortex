"""检查固定参照解释器和 Rust GB18030 解码器的全部双、四字节索引。"""
from itertools import product
from pathlib import Path
from struct import pack

ROOT = Path(__file__).resolve().parents[1]


def main():
    """索引顺序使用 GB18030 规范中的双字节和四字节指针顺序。"""
    high = range(0x81, 0xff)
    digits = range(0x30, 0x3a)
    double = product(high, [i for i in range(0x40, 0xff) if i != 0x7f])
    quad = product(high, digits, high, digits)
    with (ROOT / "output/gb18030-ref.bin").open("wb") as fp:
        for sequence in [double, quad]:
            for values in sequence:
                raw = bytes(values)
                try:
                    value = ord(raw.decode("gb18030"))
                except UnicodeDecodeError:
                    value = 0xffff_ffff
                fp.write(raw.ljust(4, b"\x00") + pack("<I", value))


if __name__ == "__main__":
    main()
