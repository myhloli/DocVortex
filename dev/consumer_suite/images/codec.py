"""对照显式高位深、半整数及透明通道在像素编码时的饱和与舍入规则。"""

from docvortex.assets import encode_crop_as_jpeg_data_uri as jpeg, encode_crop_as_webp_data_uri as webp
from PIL import Image
from io import BytesIO
from base64 import b64decode
from pathlib import Path
import numpy as np
from itertools import product

angles = [-90, 0, 45, 90, 180, 270]
records = []
for dtype, data in [
    (np.uint8, [1, 128, 255, 0]),
    (np.uint16, [1, 128, 511, 0]),
    (np.float32, [1.5, 128.5, 511.5, 0.0]),
]:
    colors = (1, 128, 255) if dtype != np.float32 else (2, 128, 255)
    with Image.new("RGB", (23, 19), colors) as original, BytesIO() as stream:
        original.save(stream, format="JPEG", quality=95, subsampling=2, optimize=False, progressive=False)
        expected = stream.getvalue()
    for ch, rot in product([3, 4], angles):
        img = np.empty((19, 23, ch), dtype=dtype)
        img[:] = data[:ch]
        encoded = [op(img, (0, 0, 23, 19), rot) for op in (jpeg, webp)]
        if rot == 0:
            assert b64decode(encoded[0].split(",")[1]) == expected
        records.extend(encoded)
cases = [np.nan, np.inf, -np.inf, -1.5, 0.5, 1.5, 2.5, 3.5, 254.5, 255.5, 511.0, 123.7, 1.0e10]
for ch, rot in product([3, 4], angles):
    values = np.resize(np.array(cases, dtype=np.float32), (19, 23, ch))
    for op in (jpeg, webp):
        records.append(op(values, (0, 0, 23, 19), rot))
Path("codec.txt").write_text("\n".join(records) + "\n")
print(len(records), "JPEG and WebP outputs", len(set(records)), "unique")
