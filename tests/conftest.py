"""注册原生语义真值和图像夹具，并为 loadgroup 配置调度。"""

from io import BytesIO

import numpy as np
from PIL import Image
import pytest

from _xdist_scheduling import schedule_items
from native_analyzer_goldens import native_golden as native_golden


@pytest.fixture
def webp_source_pixels(monkeypatch: pytest.MonkeyPatch) -> dict[bytes, np.ndarray]:
    """按实际产物查回编码前的裁图，让图层测试保持原来的逐像素断言。"""
    from docvortex.foundation import image_encoding

    sources: dict[bytes, np.ndarray] = {}
    encode = image_encoding.image_to_bytes

    def capture(image: Image.Image, image_format: str = "JPEG") -> bytes:
        """独立核对 Q90 编码字节，保留原始 RGB 供遮挡和合成检查。"""
        data = encode(image, image_format)
        if image_format == "WEBP":
            with BytesIO() as expected:
                image.save(expected, format="WEBP", lossless=False, quality=90, method=0)
                assert data == expected.getvalue()
            sources[data] = np.array(image.convert("RGB"))
        return data

    monkeypatch.setattr(image_encoding, "image_to_bytes", capture)
    return sources


@pytest.hookimpl(tryfirst=True)
def pytest_collection_modifyitems(config: pytest.Config, items: list[pytest.Item]) -> None:
    """在 xdist 将分组写入 nodeid 前设置顺序，串行和默认 load 保留原有行为。"""
    if config.pluginmanager.hasplugin("xdist") and (
        config.getoption("dist") == "loadgroup" or config.getoption("loadgroup", default=False)
    ):
        schedule_items(items)
