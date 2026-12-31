"""行边界与公式的原生操作。"""

from collections.abc import Sequence

from .._bridge import invoke


def is_hyphen_at_line_end(line: str) -> bool:
    """判断文本行是否以英文单词的跨行断词符结尾。

    只识别字母后紧跟行末 hyphen 的断词场景，不处理词内连字符或普通破折号。
    """
    return invoke("is_hyphen_at_line_end", line)


def resolve_text_line_boundary(
    previous_content: str,
    *,
    next_content: str,
) -> tuple[str, str]:
    """返回处理后的上一行内容和本次物理行边界分隔符。

    严格横跨边界的 URL 候选直接连接，但下一行自身为完整 URL 时保留空格。
    按当前可见边界判断空格，不检测整段语言。汉字和假名直接连接，韩文与
    西文保留词间空格；既定 URL 和英文断词规则优先，且只改写真实的行末断词符。
    """
    return invoke("resolve_text_line_boundary", previous_content, next_content)


def merge_text_line_contents(
    line_contents: Sequence[str],
) -> str:
    """按累计文本上下文折叠物理行，支持跨越三行以上的 URL 连续拼接。"""
    return invoke("merge_text_line_contents", [str(s).encode("utf-8", "ignore").decode() for s in line_contents])


def full_to_half_exclude_marks(text: str) -> str:
    """将全角英文字母和数字转换为半角形式，同时保留全角标点。"""
    return invoke("full_to_half_exclude_marks", text)


def full_to_half(text: str) -> str:
    """将全角 ASCII 字母、数字和标点统一转换为半角形式。"""
    return invoke("full_to_half", text)


def clean_isolated_formula(content: str) -> str:
    """移除行间公式外层的反斜杠方括号并清理首尾空白。"""
    return invoke("clean_isolated_formula", content)


def normalize_formula_tag_content(tag_content: str) -> str:
    """归一化公式编号文本，去掉全角字符和包裹括号后用于 \\tag{}。"""
    return invoke("normalize_formula_tag_content", tag_content)


def normalize_formula_content_for_tag(formula_content: str) -> str:
    """归一化待合并编号的公式正文，去掉模型可能携带的展示公式分隔符。"""
    return invoke("normalize_formula_content_for_tag", formula_content)


def build_tagged_formula_content(formula_content: str, tag_content: str) -> str | None:
    """将公式正文和编号文本合成为带 LaTeX tag 的纯公式内容。"""
    return invoke("build_tagged_formula_content", formula_content, tag_content)
