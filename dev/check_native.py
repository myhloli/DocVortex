"""读取固定的原版运行库，逐页对照 Rust 实际导出的字符、几何与像素。"""

from pathlib import Path
from hashlib import sha256
import struct
import ctypes as ct
import sys
import pypdfium2 as pdfium
import pypdfium2.raw as raw
from docvortex.document.pdf import initialize_pdfium_runtime
from docvortex.document.pdf._object_bridge import read_clipped_objects
from docvortex.foundation.magika import Magika

root = Path(__file__).resolve().parents[1]
inputs = root / "output/oracle/inputs"


def identify():
    """对全部输入比较路径和无文件名内存识别。"""
    classifier = Magika()
    for path in sorted(inputs.iterdir()):
        print(
            path.name,
            classifier.identify_bytes(path.read_bytes()).prediction.output.label,
            classifier.identify_path(path).prediction.output.label,
            sep="\t",
        )


def snapshots():
    """使用原始 PDFium ABI 得到参考字框和码点，避免直接调用候选内核。"""
    initialize_pdfium_runtime()
    for path in sorted(inputs.glob("pdf-*.pdf")):
        with pdfium.PdfDocument(path.read_bytes()) as doc:
            for i, page in enumerate(doc):
                text = page.get_textpage()
                n = text.count_chars()
                chars = sha256()
                boxes = sha256()
                rect = raw.FS_RECTF()
                l, r, b, t = (ct.c_double() for _ in range(4))
                for idx in range(n):
                    chars.update(struct.pack("<I", raw.FPDFText_GetUnicode(text, idx)))
                    if raw.FPDFText_GetLooseCharBox(text, idx, rect):
                        boxes.update(
                            struct.pack(
                                "<4d", rect.left, rect.bottom, rect.right, rect.top
                            )
                        )
                    if raw.FPDFText_GetCharBox(text, idx, l, r, b, t):
                        boxes.update(
                            struct.pack("<4d", l.value, b.value, r.value, t.value)
                        )
                text.close()
                bitmap = page.render(scale=0.5)
                image = bitmap.to_pil().convert("RGB")
                print(
                    path.name,
                    i,
                    n,
                    chars.hexdigest(),
                    boxes.hexdigest(),
                    len(list(read_clipped_objects(page, 2, 30))),
                    len(list(read_clipped_objects(page, 3, 30))),
                    page.get_rotation(),
                    f"{image.width}x{image.height}",
                    sha256(image.tobytes()).hexdigest(),
                    sep="\t",
                    flush=True,
                )
                image.close()
                bitmap.close()
                page.close()


def code():
    """逐行调用原版代码语言识别，含最后的空行。"""
    from docvortex.foundation.language import guess_code_language

    for line in (root / "tests/fixtures/m1/code.txt").read_text().splitlines():
        print(guess_code_language(line))


if __name__ == "__main__":
    {"magika": identify, "pdfium": snapshots, "code": code}[sys.argv[1]]()
