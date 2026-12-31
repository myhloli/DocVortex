"""逐项核对公开坐标归一化、像素编码和 PDF 页面裁片的边界条件。"""

from docvortex.assets import crop_pil_image, encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri
from docvortex.geometry import normalize_to_int_bbox
from docvortex.document.pdf.images import get_crop_img, get_crop_np_img, crop_img
from PIL import Image
import numpy as np
from math import nan, inf
from collections import Counter

errors = Counter()
with Image.new("RGB", (3, 4), (20, 30, 90)) as im:
    a = np.asarray(im)
    for j, n in enumerate([nan, inf, -inf]):
        for i in range(4):
            b = [0.0, 0.0, 1.0, 1.0]
            b[i] = n
            pairs = [
                (normalize_to_int_bbox, (b,)),
                (normalize_to_int_bbox, ([[b[0], b[1]], [b[2], b[3]]],)),
                (crop_pil_image, (b, im)),
                (encode_crop_as_jpeg_data_uri, (a, b, 0)),
                (encode_crop_as_webp_data_uri, (a, b, 0)),
                (get_crop_img, (b, im, 1)),
                (get_crop_np_img, (b, a, 1)),
                (crop_img, ({"bbox": b}, im)),
            ]
            for op, (fn, args) in enumerate(pairs):
                try:
                    fn(*args)
                except (ValueError, OverflowError) as exc:
                    errors[(type(exc).__name__, str(exc))] += 1
                    print(j, i, op, "invalid_data", str(exc))
                else:
                    print(j, i, op, "ok")
print(errors, file=__import__("sys").stderr)
