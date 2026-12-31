"""直接向固定版提交无交集裁片，同时控制非旋转角度和非空图。"""

from docvortex.assets import (
    crop_pil_image,
    rotate_image_to_upright,
    image_size,
    encode_crop_as_jpeg_data_uri,
    encode_crop_as_webp_data_uri,
)
from PIL import Image
import numpy as np

with Image.new("RGB", (2, 3), (20, 30, 90)) as src:
    with crop_pil_image([3.0, 1.0, 4.0, 2.0], src) as empty:
        for label, pic in [("empty", empty), ("source", src)]:
            a = np.asarray(pic)
            for angle in [0, 45, -90, 90, 180, 270]:
                try:
                    r = rotate_image_to_upright(a, angle)
                    print(label, angle, "original" if r is a else "copy", *image_size(r))
                except Exception as e:
                    print(label, angle, type(e).__name__, str(e))
                if label == "empty":
                    for encode in [encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri]:
                        assert encode(a, (0, 0, 1, 1), angle) == ""
