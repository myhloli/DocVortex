"""在固定版重放裁图数组分支，不混入图像对象输入的预期行为。"""

from docvortex.document.pdf.images import crop_img
from collections import Counter
from pathlib import Path
import numpy as np
import struct

counts = Counter()
with Path("array.bin").open("wb") as output, Path("array.txt").open("w") as desc:
    for typ, dtype in enumerate([np.uint8, np.uint16, np.float32]):
        for i, line in enumerate(Path("color.txt").read_text().splitlines()):
            c, *box, scale, px, py, n = map(float, line.split())
            c, px, py = int(c), int(px), int(py)
            raw = (np.arange(11 * 17 * c) * 17 + 3) % 256
            data = (
                [raw, raw * 13, raw * 2.5 - 103.25][typ]
                .astype(dtype)
                .reshape([11, 17] + ([c] if c > 1 else []))
            )
            try:
                pic, loc = crop_img({"bbox": box}, data, px, py)
            except ValueError as e:
                msg = str(e)
                counts["broadcast" if "broadcast" in msg else msg] += 1
            else:
                assert pic.dtype == np.uint8 and pic.shape == (loc[7], loc[6], 3)
                msg = "ok"
                counts[msg] += 1
                output.write(struct.pack("<8q", *loc) + pic.tobytes())
            print(typ, c, *box, px, py, msg, sep="\t", file=desc)
print(counts, sum(counts.values()))
