"""PDF 自然语言归一化。"""

import json
from typing import Any

from .._bridge import invoke


def normalize_pdf_model_text(model_list: list[list[dict[str, Any]]]) -> None:
    """保留调用方持有的页和块对象，原位应用 SDK 的归一化结果。"""
    normalized = json.loads(invoke("normalize_pdf", json.dumps(model_list)))
    for page, incoming in zip(model_list, normalized, strict=True):
        for block, other in zip(page, incoming, strict=True):
            if "content" in other and block.get("content") != other["content"]:
                block["content"] = other["content"]
