"""收集原文档和公式验收中的输入，分别记录独立转换链的本机结果及回退。"""
from collections import Counter
import inspect
from functools import wraps
import json
import os
from pathlib import Path
import sys
import pytest
from bs4 import BeautifulSoup
from lxml import etree
from docvortex.content import tex,mathml
from docvortex.render._internal.common import formula
from docvortex.render._internal.docx import math
from docvortex.render._internal.pdf.formula import FormulaRenderer

root=Path(__file__).resolve().parents[1]
dest=root/'output/exports'
formulas={}
tags=set()


def add(value,source):
    """按未加工的原式去重，保留所有调用来源。"""
    if isinstance(value,str) and value.strip():
        formulas.setdefault(value,set()).add(source)


def scan(node,source):
    """遍历公式块、行内公式和标签内公式。"""
    if isinstance(node,list):
        for x in node:scan(x,source)
    elif isinstance(node,dict):
        if node.get('type') in ('equation_inline','equation'):
            add(node['content'],source)
        elif isinstance(node.get('content'),str):
            if '<eq' in node["content"]:
                for eq in BeautifulSoup(node["content"],"html.parser").find_all("eq"):add(eq.get_text(),source)
        else:
            for v in node.values():scan(v,source)


def watch(module,name):
    """观察固定单测真正交给转换器的公式，单独保存标签测试。"""
    f=getattr(module,name)
    @wraps(f)
    def wrapper(*args,**kwargs):
        """透传实参和错误，只记录本次公式分支使用的输入。"""
        x=next(iter(inspect.signature(f).bind(*args,**kwargs).arguments.values()))
        if name=="split_formula_tag":tags.add(x)
        else:add(x,"unit")
        return f(*args,**kwargs)
    for other in list(sys.modules.values()):
        if getattr(other,'__name__','').startswith('docvortex') and getattr(other,name,None) is f:
            setattr(other,name,wrapper)


def get(f,*args,**kwargs):
    """记录完整 XML、可见文字、回读结果和异常类型。"""
    try:
        result=f(*args,**kwargs)
        if isinstance(result,str) and result.startswith("<math"):
            result=etree.fromstring(result.encode())
        if isinstance(result,etree._Element):
            return dict(xml=etree.tostring(result,encoding='unicode'),text=''.join(result.itertext()),read=mathml.mathml_to_latex(result) if result.tag.endswith('}math') else None)
        if hasattr(result,'multiline'):
            return dict(width=result.width,height=result.height,multiline=result.multiline)
        return result
    except Exception as exc:
        return dict(error=type(exc).__name__,message=str(exc))


def main():
    """按原版的三种输出路径比较接受条件，保留重复调用对应的完整文档清单。"""
    dest.mkdir(parents=True,exist_ok=True)
    for path in sorted((root/'output/oracle/reference').glob('*/bundle/middle.json')):
        scan(json.loads(path.read_bytes()),path.parents[1].name)
    for module,name in [(formula,'latex_to_mathml'),(math,'split_formula_tag'),(math,'latex_to_omml')]:
        watch(module,name)
    os.chdir(root/'output/oracle/source')
    rc=pytest.main(['-q','-p','no:cacheprovider','tests/unittest/test_docx_math.py','tests/unittest/test_formula_exports.py','tests/unittest/test_epub_render.py','tests/unittest/test_docx_render.py','tests/unittest/test_pdf_render.py','tests/unittest/test_pdf_render_diagnostics.py'])
    for env in ('equation','eqnarray*','multline','multline*','align','gather','matrix'):
        for body in (r'a+b\label{eq:1}',r'c\label{x}d\label{y}',r'x\\ y',r'x\notag\\ y'):
            add(r"\begin{"+env+"}"+body+r"\end{"+env+"}","extra")
    for s in [r'\label{x}',r'x\label{{a}}',r'\text{\label{a}}',r'\def\g{x}\g',r'\newenvironment{a}{}{}x',r'\dmodel{x}',r'\begin{equation}\label{a_b_c}x=y\end{equation}']:
        add(s,"extra")
    for raw in list(formulas):
        src,tag=math.split_formula_tag(raw)
        if tag is not None:
            add(src,"untagged")
            tags.add(raw)
    cases=[]
    renderer=FormulaRenderer()
    for raw,sources in list(formulas.items()):
        cases.append(dict(latex=raw,sources=sorted(sources),portable=get(tex.portable_display,raw),source=get(formula.mathml_source,raw),mathml=get(formula.latex_to_mathml,raw,display="block"),omml=get(math.latex_to_omml,raw,display=True),pdf=get(renderer.render,raw,inline=False,font_size=11)))
    data=dict(formulas=cases,tags=[[s,math.split_formula_tag(s)] for s in sorted(tags)])
    (dest/'formulas.json').write_text(json.dumps(data,ensure_ascii=False))
    print(len(cases),len(tags),{kind:Counter((row[kind] or {}).get("error") for row in cases) for kind in ('omml','mathml','pdf')})
    sys.exit(rc)


if __name__=='__main__':
    main()
