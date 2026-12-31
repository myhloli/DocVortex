"""HTML 图片适配。"""

from collections.abc import Mapping

from .._bridge import invoke


def embed_html_images(html: str, assets: Mapping[str, bytes]) -> str:
    """内嵌已持有的图片，不读取外部路径。"""
    return invoke("embed_images", html, list(assets.items()))
