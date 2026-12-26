"""直接读取独立 LaTeX 文档，保留源码中的结构与数学表达式。"""

from .converter import convert_tex, read_tex_properties

__all__ = ["convert_tex", "read_tex_properties"]
