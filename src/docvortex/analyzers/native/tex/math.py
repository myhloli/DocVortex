"""只投影同文件中含义明确的数学简写；分组、参数和命令边界均由 LatexWalker 读取。"""

from __future__ import annotations

import re
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from latex2mathml import commands
from latex2mathml.symbols_parser import convert_symbol
from pylatexenc.latexwalker import (
    LatexCharsNode,
    LatexCommentNode,
    LatexEnvironmentNode,
    LatexGroupNode,
    LatexMacroNode,
    LatexSpecialsNode,
    LatexWalker,
)
from pylatexenc.macrospec import LatexContextDb, MacroSpec, SpecialsSpec

from ....content.tex import portable_display
from .reader import PARSE_ERRORS

_MAX_DEPTH = 16
_MAX_FORMULA = 20_000
_MAX_WORK = 8 * 1024 * 1024
_MAX_CALLS = 256
_COMMAND = re.compile(r"\\([A-Za-z]+|\*)")
_TRAILING_COMMAND = re.compile(r"\\[A-Za-z]+$")
# ZiaMath 导入时会向 latex2mathml 动态追加 \arg，解析结果不应依赖先前的导出顺序。
_FUNCTIONS = frozenset(commands.FUNCTIONS) | frozenset(commands.LIMIT) | {r"\arg"}
_FONTS = {key[1:] for key in commands.LOCAL_FONTS if key.startswith(r"\math")} | {"boldsymbol"}
_PLAIN_TEXT = {"mbox", "hbox", "textsc"}
_TEXT = {"text", "textrm", "textnormal", "textup", "textbf", "textit", "textsf"} | _PLAIN_TEXT
_ARGUMENTS = {
    **{cmd[1:]: "{{" for cmd in commands.COMMANDS_WITH_TWO_PARAMETERS if cmd != r"\cfrac"},
    # mathop 生成的嵌套 mo 节点无法转为 Word 原生算子，遇到这种模板保留原式。
    **{
        cmd[1:]: "{"
        for cmd in commands.MATH_NON_FONT_COMMANDS
        if cmd in commands.COMMANDS_WITH_ONE_PARAMETER and cmd != r"\mathop"
    },
    "sqrt": "[{",
    "substack": "{",
    "phantom": "{",
    "boxed": "{",
    "xrightarrow": "[{",
    "xleftarrow": "[{",
    "hspace": "{",
    "smash": "[{",
}
_MATH_ENVS = {name[1:] for name in commands.MATRICES} | {
    "equation",
    "eqnarray",
    "alignat",
    "aligned",
    "gather",
    "gathered",
    "flalign",
    "multline",
}


class _Preserve(Exception):
    """该公式不属于可确认的静态子集，不提交任何局部改写。"""


class _Limit(Exception):
    """单式或文档的展开预算耗尽，停止当前替换。"""


@dataclass(slots=True)
class _Definition:
    """记录模板生效位置及固定参数个数，不在文档之间共享。"""

    start: int
    count: int
    body: str
    conflict: int | None = None


def _macro_name(arg: Any) -> str | None:
    """只接受一个控制词，兼容 newcommand 的带括号和裸命令两种形式。"""
    if isinstance(arg, LatexGroupNode) and len(arg.nodelist) == 1:
        arg = arg.nodelist[0]
    if isinstance(arg, LatexMacroNode) and (match := _COMMAND.fullmatch(arg.latex_verbatim().rstrip())):
        return match[1]
    return None


def _math_command(name: str) -> bool:
    """复用数学符号和函数词典，拒绝把未知指令从导言区带入导出结果。"""
    token = "\\" + name
    return (
        convert_symbol(token) is not None
        or token in _FUNCTIONS
        or token in commands.DIACRITICS
        or token in commands.STYLES
        or token in commands.BIG
        or token in commands.GLOBAL_FONTS
        or token in {commands.LIMITS, commands.MIDDLE}
        or (name.endswith(("l", "r", "m")) and token[:-1] in commands.BIG)
        or name in {"left", "right", "!", ",", ";", " ", "quad", "qquad", "det"}
    )


class MathMacros:
    """在单份文档内用库的参数规格读取调用，仅允许有界的数学模板替换。"""

    def __init__(self, preamble: list[Any], body: list[Any], warn: Callable[[str, str], None]) -> None:
        """收集顶层声明并单独建立公式上下文，不修改正文解析用的共享定义。"""
        self.warn = warn
        self.definitions: dict[str, _Definition] = {}
        self.packages: set[str] = set()
        self.remaining = _MAX_WORK
        self._collect(preamble + body)
        self.context = LatexContextDb()
        self.context.add_context_category(
            "local-math",
            macros=[
                *(MacroSpec(name, "{") for name in _TEXT),
                MacroSpec("operatorname", "*{"),
                MacroSpec("label", "{"),
                MacroSpec("ensuremath", "{"),
                *(MacroSpec(name, "{") for name in _FONTS),
                *(MacroSpec(name, spec) for name, spec in _ARGUMENTS.items()),
                *(MacroSpec(name, "{" * item.count) for name, item in self.definitions.items()),
            ],
            specials=[SpecialsSpec(f"#{i}") for i in range(1, 10)],
        )

    def _define(self, name: str, node: Any, count: int, body: str) -> None:
        """同名声明出现后不猜测覆盖关系，保留此前明确生效的调用。"""
        if name in self.definitions:
            item = self.definitions[name]
            if body and (item.count, item.body) == (count, body):
                return
            if item.conflict is None:
                item.conflict = node.pos
        else:
            # 指向字体命令本身的别名仍要从调用位置读取一个参数。
            if count == 0 and body.startswith("\\") and body[1:] in _FONTS:
                count, body = 1, body + "{#1}"
            self.definitions[name] = _Definition(node.pos + node.len, count, body)

    def _package(self, node: LatexMacroNode) -> None:
        """仅对明确加载且未配置选项的宏包启用少量已核验的固定写法。"""
        options, names = node.nodeargd.argnlist
        if not isinstance(names, LatexGroupNode) or names.len > 1024:
            return
        packages = {p.strip() for p in names.latex_verbatim()[1:-1].split(",")}
        self.packages.update(packages & {"physics", "siunitx", "ifthen"})
        if packages & {"physics", "siunitx"} and {"physics", "siunitx"} <= self.packages:
            # 两个包对 qty 的参数含义不同，不能仅凭调用外形判断。
            self.definitions["qty"] = _Definition(node.pos, 0, "", node.pos)
        if options:
            return
        if "bm" in packages:
            self._define("bm", node, 1, r"\boldsymbol{#1}")
        if "bbm" in packages:
            self._define("mathbbm", node, 1, r"\mathbb{#1}")
        if "dsfont" in packages:
            self._define("mathds", node, 1, r"\mathbb{#1}")
        if "mathtools" in packages:
            self.packages.add("mathtools")
            self._define("coloneqq", node, 0, ":=")
        if "physics" in packages:
            self._define("dv", node, 2, r"\frac{\mathrm{d}#1}{\mathrm{d}#2}")
            self._define("pdv", node, 2, r"\frac{\partial #1}{\partial #2}")
            self._define("abs", node, 1, r"\left|#1\right|")
            self._define("norm", node, 1, r"\left\lVert#1\right\rVert")

    def _plain_def(self, nodes: list[Any], i: int, direct: bool) -> None:
        """只认库已分好的命令和花括号组，二者之间仅允许连续的 #1、#2 等占位符。"""
        node, target = nodes[i : i + 2]
        name = _macro_name(target)
        if not name or not isinstance(target, LatexMacroNode):
            return
        # 正文保留形参字符节点，导言读取器跳过普通字符，统一用原始位置校验。
        j = i + 2
        if j < len(nodes) and isinstance(nodes[j], LatexCharsNode):
            j += 1
        if direct and node.macroname == "def" and j < len(nodes) and isinstance(nodes[j], LatexGroupNode):
            group = nodes[j]
            start = target.pos + target.len
            length = group.pos - start
            if (
                node.pos + node.len == target.pos
                and length <= 18
                and length % 2 == 0
                and "#1#2#3#4#5#6#7#8#9".startswith(node.parsing_state.s[start : group.pos])
            ):
                self._define(name, group, length // 2, group.latex_verbatim()[1:-1])
                return
        self._define(name, node, 0, "")

    def _collect(self, nodes: list[Any], *, direct: bool = True) -> None:
        """仅接受固定参数的显式定义，不解释条件、可选默认值和动态命令名。"""
        for i, node in enumerate(nodes):
            if isinstance(node, (LatexGroupNode, LatexEnvironmentNode)):
                self._collect(node.nodelist, direct=False)
            if not isinstance(node, LatexMacroNode) or node.nodeargd is None:
                continue
            kind = node.macroname
            args = node.nodeargd.argnlist
            # ifthen 的三个分组由库完整读取。仍按非顶层扫描两个分支，不求值、不启用分支中的定义。
            closed = (
                kind == "ifthenelse"
                and "ifthen" in self.packages
                and kind not in self.definitions
                and len(args) == 3
                and all(isinstance(g, LatexGroupNode) for g in args)
            )
            if (kind.startswith("if") and not closed) or kind in {"begingroup", "catcode"}:
                # 不模拟条件与显式分组的执行，后续声明只能使同名定义失效。
                direct = False
            elif kind in {"newcommand", "renewcommand", "providecommand"}:
                _, target, arity, default, replacement = args
                name = _macro_name(target)
                if not name:
                    continue
                count = arity.latex_verbatim()[1:-1] if arity else "0"
                if (
                    not direct
                    or kind == "providecommand"
                    or default
                    or not re.fullmatch("[0-9]", count)
                    or not isinstance(replacement, LatexGroupNode)
                ):
                    self._define(name, node, 0, "")
                else:
                    self._define(name, node, int(count), replacement.latex_verbatim()[1:-1])
            elif kind == "DeclareMathOperator":
                star, target, text = args
                name = _macro_name(target)
                if name:
                    operator = r"\operatorname" + ("*" if star else "") + text.latex_verbatim()
                    self._define(name, node, 0, operator if direct and isinstance(text, LatexGroupNode) else "")
            elif kind == "DeclareMathAlphabet" and len(args) == 5:
                name = _macro_name(args[0])
                if name and name not in _FONTS:
                    # 只认 LaTeX 标准 mathcal 的完整编码、字体族、字重和形状，不能由别名猜字体。
                    font = tuple(g.latex_verbatim() for g in args[1:])
                    body = r"\mathcal" if direct and font == ("{OMS}", "{cmsy}", "{m}", "{n}") else ""
                    self._define(name, node, 0, body)
            elif kind == "DeclarePairedDelimiter" and "mathtools" in self.packages:
                target, left, right = args
                name = _macro_name(target)
                if name and isinstance(left, LatexGroupNode) and isinstance(right, LatexGroupNode):
                    template = left.latex_verbatim()[1:-1] + "#1" + right.latex_verbatim()[1:-1]
                    self._define(name, node, 1, template if direct else "")
            elif kind in {"def", "let", "edef", "gdef", "xdef"} and i + 1 < len(nodes):
                self._plain_def(nodes, i, direct)
            elif direct and kind == "usepackage":
                self._package(node)
            # 包括声明的宏体在内，嵌套的重绑定只使旧定义失效，不执行或启用新定义。
            for group in args:
                if isinstance(group, LatexGroupNode):
                    self._collect(group.nodelist, direct=False)

    def normalize(self, latex: str, pos: int, *, display: bool) -> tuple[str, str | None]:
        """返回兼容式和需要恢复的展示环境，任一步不确定就整体保持原式。"""
        project = display and (r"\label" in latex or latex.startswith((r"\begin{eqnarray", r"\begin{multline")))
        if not project and not any(m[1] in self.definitions or m[1] in _PLAIN_TEXT for m in _COMMAND.finditer(latex)):
            return latex, None
        self.position = pos
        self.steps = 0
        try:
            result = self._render(self._parse(latex), (), ()).strip()
            if project:
                portable = portable_display(result)
                return (portable, result) if portable else (latex, None)
            return result or latex, None
        except (_Preserve, *PARSE_ERRORS):
            return latex, None
        except (_Limit, RecursionError):
            self.warn("tex_math_limit", "Math expansion limit reached; the original formula was retained.")
            return latex, None

    def _parse(self, source: str) -> list[Any]:
        """在分配语法树之前扣除文档预算，禁止短模板的指数级调用。"""
        self.steps += 1
        self.remaining -= len(source)
        if len(source) > _MAX_FORMULA or self.remaining < 0 or self.steps > _MAX_CALLS:
            raise _Limit
        if "^^" in source:
            raise _Preserve
        walker = LatexWalker(source, latex_context=self.context, tolerant_parsing=False)
        nodes, _, size = walker.get_latex_nodes()
        if size != len(source):
            raise _Preserve
        return nodes

    def _argument(self, node: Any, stack: tuple[str, ...], args: tuple[str, ...]) -> str:
        """只接受库已分好的分组、单个字母数字或未被重定义的希腊字母，不跨节点猜参数。"""
        if isinstance(node, LatexGroupNode):
            return self._render(node.nodelist, stack, args)
        if isinstance(node, LatexCharsNode) and re.fullmatch(r"[a-zA-Z0-9]", node.chars):
            return node.chars
        if isinstance(node, LatexMacroNode) and node.macroname not in self.definitions:
            symbol = convert_symbol("\\" + node.macroname)
            if symbol and 0x370 <= int(symbol, 16) <= 0x3FF:
                return "\\" + node.macroname
        raise _Preserve

    def _command(self, node: LatexMacroNode, stack: tuple[str, ...], args: tuple[str, ...], accent: bool) -> str:
        """保留数学命令的参数边界；仅在明确的数学分组内继续转换。"""
        name = node.macroname
        if name in self.definitions:
            value = self._expand(node, stack, args, accent)
        elif name == "ensuremath":
            group = node.nodeargd.argnlist[0]
            if not isinstance(group, LatexGroupNode):
                raise _Preserve
            return self._render(group.nodelist, stack, args)
        elif name == "operatorname" and node.nodeargd.argnlist[0] is not None:
            # MathML 转换器只对纯文本算子消费星号，否则会把星号排成乘号。
            group = node.nodeargd.argnlist[-1]
            if not isinstance(group, LatexGroupNode):
                raise _Preserve
            text = group.latex_verbatim()[1:-1].replace(r"\,", " ")
            if not re.fullmatch(r"[A-Za-z\s]+", text) or not text.strip():
                raise _Preserve
            value = rf"\operatorname*{{{text}}}"
        elif name in _FONTS or name in _ARGUMENTS or name == "operatorname":
            # 只替换各组内部，保留原来的括号、空格和 \frac12 等单字符参数。
            value = node.latex_verbatim()
            # operatorname 的星号控制上下标位置，只处理最后的算子名。
            groups = node.nodeargd.argnlist
            for group in reversed(groups[-1:] if name == "operatorname" else groups):
                if group is None or (isinstance(group, LatexCharsNode) and group.chars != "#" and name in _ARGUMENTS):
                    continue
                start = group.pos - node.pos
                if isinstance(group, LatexGroupNode):
                    inner = self._render(group.nodelist, stack, args)
                    value = value[: start + 1] + inner + value[start + group.len - 1 :]
                elif name in _FONTS:
                    # 无分组的字体模板只消费一个令牌，禁止将多个字符一起套用字体。
                    if isinstance(group, LatexSpecialsNode):
                        inner = self._render([group], stack, args)
                        if not re.fullmatch(r"[a-zA-Z0-9]", inner):
                            raise _Preserve
                    else:
                        inner = self._argument(group, stack, args)
                    value = "\\" + name + "{" + inner + "}"
                else:
                    raise _Preserve
        elif name in _TEXT:
            # 文本只接受边界明确的字面分组，不把文本中的同名数学宏当作变量。
            group = node.nodeargd.argnlist[-1]
            if not isinstance(group, LatexGroupNode) or not all(
                isinstance(n, LatexCharsNode) or (isinstance(n, LatexMacroNode) and n.macroname in {",", "quad", " ", "rm"})
                for n in group.nodelist
            ):
                raise _Preserve
            return r"\text" + group.latex_verbatim() if name in _PLAIN_TEXT else node.latex_verbatim()
        elif _math_command(name) or (not stack and name in {"\\", "label", "nonumber", "notag"}):
            return node.latex_verbatim()
        else:
            raise _Preserve
        # \hat\bx 中的 \bx 和 \widehat\mathrm{x} 中的字体对象各占一个重音参数。
        return "{" + value + "}" if accent else value

    def _render(self, nodes: list[Any], stack: tuple[str, ...], args: tuple[str, ...]) -> str:
        """逐节点拼接并限制输出，避免模板形参和相邻字母拼成另一个控制词。"""
        parts = []
        size = 0
        previous_macro = None
        for node in nodes:
            accent = previous_macro is not None and "\\" + previous_macro in commands.DIACRITICS
            if isinstance(node, LatexMacroNode):
                # 展开自定义算子后，部分导出器无法再识别紧随其后的显式 limits。
                if node.macroname == "limits" and previous_macro in self.definitions:
                    raise _Preserve
                value = self._command(node, stack, args, accent)
            # 重音与参数间的注释可能被渲染成正文，遇到这种写法保留整式。
            elif isinstance(node, LatexCommentNode) and not stack and not accent:
                value = node.latex_verbatim()
            elif isinstance(node, LatexSpecialsNode):
                # \hat#1 的实参可能展开成多个令牌，无法确认重音范围。
                if accent:
                    raise _Preserve
                index = int(node.specials_chars[1]) - 1
                if index >= len(args):
                    raise _Preserve
                value = args[index]
            elif isinstance(node, (LatexGroupNode, LatexEnvironmentNode)):
                if isinstance(node, LatexEnvironmentNode) and (stack or node.environmentname.rstrip("*") not in _MATH_ENVS):
                    raise _Preserve
                value = node.latex_verbatim()
                if node.nodelist:
                    first, last = node.nodelist[0], node.nodelist[-1]
                    inner = self._render(node.nodelist, stack, args)
                    value = value[: first.pos - node.pos] + inner + value[last.pos + last.len - node.pos :]
            elif isinstance(node, LatexCharsNode) and "#" not in node.chars and not (stack and "&" in node.chars):
                value = node.chars
            else:
                raise _Preserve
            # 普通注释不能隔断算子与 limits 的关系。
            if not isinstance(node, LatexCommentNode):
                previous_macro = getattr(node, "macroname", None)
            if not value:
                continue
            if value[:1].isalpha() and parts and _TRAILING_COMMAND.search(parts[-1]):
                value = " " + value
            size += len(value)
            if isinstance(node, LatexSpecialsNode):
                self.remaining -= len(value)
            if size > _MAX_FORMULA or self.remaining < 0:
                raise _Limit
            parts.append(value)
        return "".join(parts)

    def _expand(self, node: LatexMacroNode, stack: tuple[str, ...], args: tuple[str, ...], accent: bool) -> str:
        """只替换库已确定边界的花括号参数，区分调用嵌套与定义自身递归。"""
        name = node.macroname
        item = self.definitions[name]
        if self.position < item.start:
            raise _Preserve
        if item.conflict is not None and self.position >= item.conflict:
            self.warn("tex_math_conflict", "Conflicting macro definitions; the original formula was retained.")
            raise _Preserve
        if name in stack:
            self.warn("tex_math_recursive", "Recursive math macro; the original formula was retained.")
            raise _Preserve
        if len(stack) >= _MAX_DEPTH:
            raise _Limit
        groups = node.nodeargd.argnlist
        if not item.body or len(groups) != item.count:
            raise _Preserve
        if "physics" in self.packages and name in {"dv", "pdv"}:
            # 第二个分组是可选的，不能把单参数导数后相乘的变量读成分母。
            if not all(isinstance(g, LatexGroupNode) for g in groups):
                raise _Preserve
            if node.parsing_state.s[node.pos + node.len :].lstrip().startswith(("{", "(")):
                raise _Preserve
        values = tuple(self._argument(g, stack, args) for g in groups)
        # 部分浏览器会把双线体数字 1 显示成普通 1，不能抹去指示函数的区别。
        if name in {"mathbbm", "mathds"} and item.body == r"\mathbb{#1}" and not re.fullmatch("[A-Z]", values[0]):
            raise _Preserve
        template = self._parse(item.body)
        if accent and not (
            len(template) == 1 and (isinstance(template[0], LatexGroupNode) or getattr(template[0], "macroname", "") in _FONTS)
        ):
            raise _Preserve
        return self._render(template, (*stack, name), values)
