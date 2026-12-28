"""读取协议 54 时由独立参考实现核实的非 PDF 结果，不执行历史算法。"""

import base64
from dataclasses import asdict
from functools import lru_cache
import gzip
import hashlib
from io import BytesIO
import json
from pathlib import Path

from PIL import Image


@lru_cache(maxsize=1)
def nonpdf_golden() -> dict:
    """每个进程只解压一次定值，保留各候选分数、坐标和失败位置。"""
    path = Path(__file__).parent / "fixtures" / "native_nonpdf_54.json.gz"
    return json.loads(gzip.decompress(path.read_bytes()))


def case_key(*args) -> str:
    """按输入内容索引同类定值，不依赖测试运行顺序和平台路径。"""
    return hashlib.sha256(json.dumps(args, separators=(",", ":")).encode()).hexdigest()


def public_evidence(result) -> dict:
    """核对两层结构、素材和诊断，排除包版本、工作簿时间及 PNG 压缩差异。"""
    model = result.model_json.model_dump(mode="json")
    middle = result.middle_json.model_dump(mode="json")
    for obj in (model, middle):
        metadata = obj["metadata"]
        del metadata["producer"]["version"]
        if metadata["file_suffix"] == "xlsx":
            for field in ("created_at", "modified_at"):
                metadata["document"].pop(field, None)
    model_json = json.dumps(model, sort_keys=True)
    assets = {}
    for key, data in result.assets.items():
        if key.endswith(".png"):
            # 不同平台的 zlib 输出可能不同，模型中的同一张内嵌图片也按像素核验。
            with Image.open(BytesIO(data), formats=("PNG",)) as image:
                header = f"{image.mode}:{image.size}:".encode()
                assets[key] = hashlib.sha256(header + image.convert("RGBA").tobytes()).hexdigest()
            model_json = model_json.replace(base64.b64encode(data).decode("ascii"), assets[key])
        else:
            assets[key] = hashlib.sha256(data).hexdigest()
    return {
        # 真实 OFD 的模型层内嵌数百 KB 图片，冻结摘要可避免再次存入测试包。
        "model_sha256": hashlib.sha256(model_json.encode()).hexdigest(),
        "middle": middle,
        "assets": assets,
        "diagnostics": [asdict(item) for item in result.diagnostics],
    }
