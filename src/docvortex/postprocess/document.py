"""分析模型到语义文档。"""

from .._bridge import invoke
from ..schema import MiddleJson, ModelJson


def model_json_to_middle_json(model_json: ModelJson) -> MiddleJson:
    """调用 Rust 的语义转换，不提前执行素材物化。"""
    return MiddleJson.from_json(invoke("to_middle", model_json.to_json(indent=None)))
