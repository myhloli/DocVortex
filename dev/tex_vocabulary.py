"""从固定参考版本提取数学命令的分类数据。产品不需要安装 Python 或动态查询符号表。"""
import importlib.metadata
import json
from pathlib import Path
import re
from docvortex.analyzers.native.tex import math as m
from latex2mathml import symbols_parser as sp,commands as c


def vocabulary():
    """只导出原版允许的命令名、参数签名与分类，不抄写替换规则或执行宏。"""
    names=set(sp.SYMBOLS)|set(m._FUNCTIONS)|set(c.DIACRITICS)|set(c.STYLES)|set(c.BIG)|set(c.GLOBAL_FONTS)|{c.LIMITS,c.MIDDLE}
    names|={s+t for s in c.BIG for t in 'lrm'}
    names|={"\\"+k for k in ('left','right','!',',',';',' ','quad','qquad','det')}
    commands={token[1:]for token in names if re.fullmatch(r"\\(?:[a-zA-Z]+|.)",token) and m._math_command(token[1:])}
    greek={name for name in commands if (symbol:=sp.convert_symbol("\\"+name)) and 880<=int(symbol,16)<=1023}
    return dict(version=importlib.metadata.version("latex2mathml"),commands=sorted(commands),greek=sorted(greek),
        accents=sorted(s[1:]for s in c.DIACRITICS),fonts=sorted(m._FONTS),text=sorted(m._TEXT),plain=sorted(m._PLAIN_TEXT),
        args=m._ARGUMENTS,environments=sorted(m._MATH_ENVS))



def render_symbols():
    """提取已安装写入器的命令名和带单字母参数的 Unicode 数学字形。"""
    names=set(sp.SYMBOLS)
    for key,value in vars(c).items():
        if not key.startswith('_'):
            if isinstance(value,str):
                names.add(value)
            elif isinstance(value,(dict,list,tuple,set)):
                names.update(s for s in value if isinstance(s,str))
    commands=sorted(name for name in names if re.fullmatch(r"\\[a-zA-Z]+",name))
    letters={name:chr(int(v,16)) for name,v in sp.SYMBOLS.items()
             if re.fullmatch(r"\\math[a-zA-Z]+\{[a-zA-Z]\}",name) and chr(int(v,16))!=name[-2]}
    return dict(commands=commands,letters=letters)


if __name__=="__main__":
    data=vocabulary()
    dest=Path(__file__).resolve().parents[1]/"resources/math/tex-vocabulary.json"
    dest.write_text(json.dumps(data,ensure_ascii=False,sort_keys=True,indent=1)+"\n")
    print(data["version"],len(data["commands"]),len(data["greek"]),dest.stat().st_size)
    dest.with_name("latex2mathml-commands.json").write_text(json.dumps(render_symbols(),ensure_ascii=False,sort_keys=True,indent=1)+"\n")
