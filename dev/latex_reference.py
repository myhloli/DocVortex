"""捕获 v0.11.2 的 LaTeX 渲染边界，另将导出所需的 WebP 和 PNG 成对保留。"""
import base64
import io
import json
import os
from pathlib import Path
import sys
import pytest
from PIL import Image
from docvortex.render import latex
from docvortex.schema import MiddleJson,PageInfo,TableBlock,TableBodyBlock,TextBlock,EquationBlock
from docvortex import render_artifact
from docvortex.assets import AssetStore

root=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(root/'dev'))
from render_cases import cases,errors,record,encode

dest=root/'output/exports'
meta={"file_suffix":"docx","producer":{"name":"test","version":"1"}}


def document(block):
    """创建保留原始页号的单块文档。"""
    return MiddleJson(metadata=meta,pages=[PageInfo(page_idx=5,blocks=[block])],is_full_document=False)


def table(markup,path=None):
    """同时覆盖带图的表格正文和纯文本回退场景。"""
    return TableBlock(type="table",index=0,content=[TableBodyBlock(type="table_body",index=0,content=markup,image_path=path)])


def webp_cases():
    """文件名冲突、折叠、透明像素、百分号编码和重复引用均需按实物核验。"""
    result=[]
    for name,existing in [('figure','figure.png'),('figure','figure.PNG'),('straße','strasse.PNG'),('测 试','采样.png')]:
        for mode,pixel in [('RGBA',(10,30,255,127)),('RGB',(55,90,160))]:
            buf=io.BytesIO()
            Image.new(mode,(5,7),pixel).save(buf,format="WEBP",lossless=True,method=0)
            path=f'images/{name}.WebP'
            markup=f'<table><tr><td><img src="{path}"><img src="./{path.replace(" ","%20")}"></td></tr></table>'
            mid=document(table(markup,path))
            store=AssetStore({path:buf.getvalue(),"images/"+existing:b"occupied","unused.webp":b"unreferenced"})
            artifact=render_artifact(mid,"latex",assets=store)
            result.append({"middle":mid,"assets":dict(store),"out":dict(artifact.assets),"text":artifact.content.decode()})
    (dest/'latex-webp.json').write_text(json.dumps(result,ensure_ascii=False,default=lambda x:base64.b64encode(x).decode() if isinstance(x,bytes) else encode(x)))


def generated():
    """验证行内样式排列、控制字符、公式环境、列宽和嵌套表格降级。"""
    for i in range(128):
        if i&96==96:continue
        styles=[s for n,s in enumerate(("bold","italic","underline","emphasis","strikethrough","superscript","subscript")) if i>>n&1]
        content=[dict(type='text',content='\\{}$&#_%~^\t\r\n中文\x00\x7f',styles=styles)]
        latex.render_latex(document(TextBlock(type="text",index=0,content=content)),document_title="a\rb")
    for tag in ("align","alignat*","equation","equation*","flalign","gather","multline","eqnarray","displaymath","cases","aligned","array"):
        for end in (tag,"equation"):
            latex.render_latex(document(EquationBlock(type="equation",index=0,content=r"\begin{"+tag+r"}a&=b\end {"+end+"}")))
    for size in (1,2,3,7,11,12,13,16,23,24,31,73,97,100):
        row="".join(f'<td>{j}</td>' for j in range(size))
        latex.render_latex(document(table(f"<table><tr>{row}</tr></table>")))
    text='<a href="mailto:test@example.org"><i><b>标题</b></i><img src="a.png"><eq>x</eq>末尾</a>'
    for i in range(6):
        text="<table><tr><th>"+text+"</th></tr></table>"
        latex.render_latex(document(table(text)),asset_base_path="C:\\")
    for base in ("","/","a////",r"C:\Users\图 文","a%b","a{b}","a\x7f"):
        latex.render_latex(document(table("","a.jpg")),asset_base_path=base)

    # 同时覆盖带星号环境、局部嵌套、空白和未知环境的原样降级。
    for name in ('equation','align','alignat','aligned','multline','multlined','gather','gathered','cases','smallmatrix','matrix','pmatrix','split','math','displaymath','flalign','array','subequations','eqnarray','empheq','unregistered'):
        for star in ('','*'):
            env=name+star
            for outer,inner in (('','x=y'),('  ','y&=x'),('\n','α_x+\\beta'),('',r'\label{eq:x}x=y'),(' ',r'\begin{matrix}a&b\end{matrix}')):
                source=outer+r'\begin{'+env+'}'+inner+r'\end{'+env+'}'+outer
                latex.render_latex(document(EquationBlock(type='equation',index=0,content=source)))


def main():
    """执行原测试以及单独的合成边界，隔离测试临时目录。"""
    dest.mkdir(exist_ok=True,parents=True)
    os.chdir(root/"output/oracle/source")
    record(latex,"render_latex")
    generated()
    webp_cases()
    tmp=dest/'latex-tests'
    tmp.mkdir(exist_ok=True)
    opts=['-q','-p','no:cacheprovider','tests/unittest/test_latex_render.py','tests/unittest/test_render_table_reflow.py','tests/test_export_image_names.py','tests/unittest/test_formula_exports.py','--basetemp='+str(tmp/'work')]
    code=pytest.main(opts)
    (dest/'latex-cases.json').write_text(json.dumps(list(cases.values()),ensure_ascii=False))
    (dest/'latex-errors.json').write_text(json.dumps(errors,ensure_ascii=False))
    print(len(cases),len(errors))
    sys.exit(code)


if __name__=="__main__":
    main()
