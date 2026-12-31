"""生成基础数学字体的静态 Unicode、字形替换与运算符表。样例度量不进入产品。"""
from importlib.metadata import distribution
from pathlib import Path
from xml.etree import ElementTree as et
from ziamath import Math,config,operators,styles
from ziamath.tex import tex2mml
from docvortex.render._internal.pdf.formula import mathml_source,checked_mathml,_normalize_display_mathml
import json

ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'output/exports'


def tables():
    """复用 v0.11.2 数学字体与 MathML 运算符词典，不扫描用户文件或保存用例布局。"""
    for name in ('ziamath','ziafont'):
        pkg=distribution(name)
        license=next(pkg.locate_file(f) for f in pkg.files if str(f).endswith('/licenses/LICENSE.txt'))
        (ROOT/'licenses'/(name+'.txt')).write_bytes(license.read_bytes())
    font=Math('<math><mi>x</mi></math>',size=10.5).font
    glyphs=font.info.header.numglyphs
    data=dict(operators={},integrals=list(sorted(operators.integrals)),leftfences=list(operators.leftfences),min_size=font.basesize*config.minsizefraction)
    for (name,form),params in operators.operators.items():
        data['operators'].setdefault(name,{})[form]=params
    data['script']={i:j for i in range(glyphs) if i!=(j:=font.gsub.sub([i],font.features)[0])}
    alphabet=[chr(c) for a,b in [r for r,_ in styles.subtables] for c in range(a,b+1)]+list(styles.OFFSET_EXCEPTIONS)
    data['italic']={c:styles.styledchr(c,styles.MathVariant(italic=True)) for c in alphabet if styles.auto_italic(c)}
    data['variants']={}
    for name in ('bold','bold-italic','script','double','fraktur','sans','mono'):
        style=styles.parse_variant(name,styles.MathVariant())
        data['variants'][name]={c:y for c in alphabet if (y:=styles.styledchr(c,style))!=c}
    (ROOT/'resources/pdf/math.json').write_text(json.dumps(data,ensure_ascii=False,sort_keys=True,separators=(',',':'))+'\n')
    print(len(data['operators']),glyphs,len(data['script']),len(data['italic']))


def capture():
    """将已记录的独立行内和展示公式按输入去重，只用于试排和回读验证。"""
    cases={}
    for p in sorted((OUT/'trace').glob('*.default.json')):
        for row in json.loads(p.read_text())['math']:
            k=(row['latex'],row['inline'],row['font_size'])
            if k in cases:
                continue
            xml=checked_mathml(tex2mml(mathml_source(k[0]),inline=k[1]))
            elem=et.fromstring(xml)
            if not k[1]:
                _normalize_display_mathml(elem)
            row.update(mathml=xml,file=p.name)
            cases[k]=row
    (OUT/'pdf-math.json').write_text(json.dumps(list(cases.values()),ensure_ascii=False,indent=1))
    print(len(cases))


if __name__=='__main__':
    import sys
    if "--tables" in sys.argv:
        tables()
    capture()
