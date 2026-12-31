"""构建有边缘、有透明值的真实数组，以固定实现输出每个裁片的完整尺寸及字节。"""

import numpy as np
from pathlib import Path
from PIL import Image
from collections import Counter
from docvortex.assets import crop_pil_image
from docvortex.geometry import normalize_to_int_bbox
from docvortex.document.pdf.images import get_crop_img, get_crop_np_img, crop_img
import struct

rng = np.random.default_rng(20836)
boxes = [
    (-1.0, -1.0, 1.0, 1.0),
    (0.0, 0.0, 17.0, 11.0),
    (1.2, 1.8, 9.5, 7.1),
    (1.5, 1.5, 1.5, 1.5),
    (-15.0, -10.0, -2.0, -2.0),
    (15.0, 10.0, 32.0, 30.0),
    (9.0, 7.0, 3.0, 2.0),
    (3.0, 2.0, 3.0, 5.0),
]
for _ in range(152):
    x, y = rng.integers([-24, -12], [86, 56]) / 4
    w, h = rng.integers([1, 1], [34, 26]) / 4
    boxes.append((float(x), float(y), float(x + w), float(y + h)))
counts = Counter()
with Path("color.txt").open("w") as data, Path("color.bin").open("wb") as ref:
    for c in [1, 2, 3, 4]:
        a = ((np.arange(11 * 17 * c) * 17 + 3) % 256).astype("uint8")
        a = a.reshape([11, 17] + ([c] if c > 1 else []))
        with Image.fromarray(a) as im:
            for i, b in enumerate(boxes):
                scale = [0.5, 1.0, 1.25, 2.5][i % 4]
                floor = normalize_to_int_bbox(b)
                all_modes = [
                    get_crop_img(b, im, scale),
                    get_crop_np_img(b, a, scale),
                    crop_pil_image([b[j] / [17.0, 11.0][j % 2] for j in range(4)], im),
                ]
                pad_x, pad_y = i % 4, (i + 2) % 3
                if floor is not None:
                    rgb, coords = crop_img({"bbox": b}, im, pad_x, pad_y)
                    assert list(floor) == coords[2:6] and list(rgb.size) == coords[6:]
                    all_modes.append(rgb)
                print(c, *b, scale, pad_x, pad_y, len(all_modes), file=data)
                for j, item in enumerate(all_modes):
                    pixel = np.asarray(item)
                    h, w = pixel.shape[:2]
                    channels = pixel.shape[2] if pixel.ndim > 2 else 1
                    ref.write(struct.pack("<III", w, h, channels) + pixel.tobytes())
                    counts[j] += 1
                    if isinstance(item, Image.Image):
                        item.close()
print(counts, sum(counts.values()), flush=True)
