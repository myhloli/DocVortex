"""以固定种子组合 OpenDocument 富文本、表格、页面及嵌入 SVG，旧 SDK 只在验收端使用。"""
from io import BytesIO
from random import Random
import os
from pathlib import Path
import sys
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref
sys.path.insert(0,str(ref.ORIGINAL/'tests/unittest'))
from _odf_test_utils import build_odf_package

NAMESPACES={key:'urn:oasis:names:tc:opendocument:xmlns:'+key+':1.0' for key in 'text table draw office style presentation'.split()}
NAMESPACES.update(xlink='http://www.w3.org/1999/xlink',svg='urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0',fo='urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0')
PREFIX='<office:document-content '+' '.join(f'xmlns:{k}="{v}"' for k,v in NAMESPACES.items())+'''>
<office:automatic-styles>
<style:style style:name="Bold" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="Italic" style:family="text" style:parent-style-name="Bold"><style:text-properties fo:font-style="italic"/></style:style>
<text:list-style style:name="L"><text:list-level-style-number text:level="1" style:num-format="I" style:num-suffix="." text:start-value="3"/></text:list-style>
</office:automatic-styles><office:body>'''
INLINE=[
    ' 项目 ', ' &amp; &lt;一&gt; ', 'αβ','<text:s text:c="4"/>','<text:line-break/>','<text:tab/>',
    '<text:span text:style-name="Italic">i<text:span text:style-name="Bold">b</text:span></text:span>',
    '<text:a xlink:href="ftp://example.org">ftp</text:a>','<text:a xlink:href="https://example.org">外链</text:a>',
    '<text:a xlink:href="#intro">首段</text:a>','<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>解释</text:p></text:note-body></text:note>',
]
TYPES={'ods':'spreadsheet','odt':'text','odp':'presentation'}


def generate(seed,kind):
    """控制文件规模，保留表格跨度、重启列表和嵌套样式等交互。"""
    rng=Random(seed)
    def p():
        """随机生成一个带有显式空白的段落。"""
        return '<text:p>'+''.join(rng.choices(INLINE,k=rng.randint(1,7)))+'</text:p>'
    def frame(data,role):
        """产生有位置、可选标题语义的形状。"""
        return f'<draw:frame presentation:class="{role}" svg:x="{rng.randint(1,7)}mm" svg:y="{rng.randint(1,7)}mm"><draw:text-box>{data}</draw:text-box></draw:frame>'
    def graphic():
        """以不同宽高比测试画框对 SVG 的尺寸约束。"""
        return f'<draw:frame svg:width="{rng.uniform(.2,2):.3f}in" svg:height="{rng.uniform(.2,2):.3f}in"><draw:image xlink:href="img.svg"/></draw:frame>'
    def table(name,hidden):
        """生成含相邻重复列、空间间隔和跨列的表格。"""
        body=f'<table:table table:name="{name}" table:display="{str(not hidden).lower()}">'
        for _ in range(rng.randint(1,6)):
            body+=f'<table:table-row table:number-rows-repeated="{rng.randint(1,2)}">'
            for _ in range(rng.randint(1,5)):
                span=rng.randint(1,2)
                count=rng.randint(1,3) if span==1 else 1
                if rng.random()<.35:
                    body+=f'<table:table-cell table:number-columns-repeated="{count}"/>'
                else:
                    body+=f'<table:table-cell table:number-columns-repeated="{count}" table:number-columns-spanned="{span}">{p()}</table:table-cell>'
                    if span>1:
                        body+='<table:covered-table-cell/>'
            body+='</table:table-row>'
        return body+'</table:table>'
    if kind=='ods':
        story=''.join(table(f'S{i}',i==1) for i in range(rng.randint(1,4)))
    elif kind=='odt':
        story='<text:h text:outline-level="1"><text:bookmark text:name="intro"/>标题</text:h>'+p()+graphic()
        for _ in range(rng.randint(1,4)):
            items=''.join('<text:list-item>'+p()+p()+'</text:list-item>' for _ in range(rng.randint(1,4)))
            story+=f'<text:list text:style-name="L">{items}</text:list>'+p()
        story+=table('T',False)
    else:
        story=''
        for i in range(rng.randint(2,5)):
            vis='hidden' if i==1 else 'visible'
            story+=f'<draw:page presentation:visibility="{vis}">'+frame(p(),'outline')+frame(p(),'title')+'<draw:g svg:y="1cm">'+frame(p(),'outline')+'</draw:g>'
            story+='<presentation:notes>'+frame(p(),'notes')+'</presentation:notes></draw:page>'
    local=TYPES[kind]
    content=PREFIX+f'<office:{local}>{story}</office:{local}></office:body></office:document-content>'
    w,h=rng.uniform(3,45),rng.uniform(3,45)
    svg=f'<svg xmlns="http://www.w3.org/2000/svg" width="{w:.2f}" height="{h:.2f}"><rect width="18" height="23" fill="#0077bb"/></svg>'.encode()
    return build_odf_package(kind,content,extra_parts={'img.svg':svg})


def main():
    """对比三个模型的原始块、文档属性及后处理投影。"""
    assert ref.dv.__version__=='0.11.2'
    logger.remove()
    folder=ref.OUT/'office-odf'
    folder.mkdir(exist_ok=True)
    ref.observe(ref.api,'analyze')
    ref.observe(ref.api,'extract_metadata')
    for kind in TYPES:
        cls=getattr(ref.models,kind.capitalize()+'Model')
        ref.observe(cls,'predict',kind)
        for seed in range(128):
            os.environ['NATIVE_FIXTURE']=f'{kind}/grid-flow-{seed}'
            data=generate(seed,kind)
            cls().predict(BytesIO(data))
            if seed%4==0:
                ref.api.extract_metadata(data,file_suffix=kind)
                ref.api.analyze(data,file_suffix=kind)
    ref.save(folder)


if __name__=='__main__':
    main()
