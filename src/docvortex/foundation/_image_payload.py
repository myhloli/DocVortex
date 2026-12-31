"""调用 SDK 校验图片、SVG 和资源位置。"""

from .._bridge import invoke


def parse_image_data_uri_strict(data_uri: str) -> tuple[bytes, str]:
    """返回与签名匹配的原始图片和文件扩展名。"""
    return invoke("parse_data_uri", data_uri)


def validate_image_payload(payload: bytes, extension: str) -> None:
    """拒绝类型不一致或超出资源预算的图片。"""
    invoke("check_payload", payload, extension)


def extract_generated_svg_fallback(payload: bytes) -> tuple[bytes, int, int]:
    """在受限的程序生成 SVG 中读取备用 PNG。"""
    return invoke("svg_fallback", payload)


def validate_image_sidecar_path(image_path: str) -> str:
    """按文档协议校验素材相对路径。"""
    return invoke("image_reference", image_path, False)


def validate_remote_image_url(image_url: str) -> str:
    """保留允许的远程链接，校验过程中不联网。"""
    return invoke("image_reference", image_url, True)
