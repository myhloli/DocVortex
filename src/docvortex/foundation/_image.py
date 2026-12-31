"""兼容像素裁剪的 Pillow 输入和输出。"""

from PIL import Image

from .image_encoding import _pixels


def crop_pil_image(bbox, image):
    """使用 SDK 的归一化坐标计算裁片，源图仍归调用者持有。"""
    data, w, h = _pixels(image, "", bbox)
    mode = image.mode if image.mode in {"L", "RGB", "RGBA"} else "RGBA"
    return Image.frombytes(mode, (w, h), data) if w and h else Image.new(mode, (0, 0))
