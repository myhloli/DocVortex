"""只提取静态 PDF 字体度量和 CID 描述，不保存任何文档或版面结果。"""
from pathlib import Path
from importlib.resources import files
from importlib.metadata import distribution
import json
from fontTools.ttLib import TTFont
from docvortex.render._internal.pdf.styles import build_pdf_styles
from reportlab.pdfbase import _cidfontdata as cid,pdfmetrics as metrics
from reportlab.platypus.paragraph import ALL_CANNOT_START


def generate():
    """复制带许可证的 Unicode 回退字体，固定 WinAnsi 和中日韩字符宽度单位。"""
    root=Path(__file__).resolve().parents[1]
    dest=root/'resources/pdf'
    dest.mkdir(parents=True,exist_ok=True)
    package=distribution("reportlab")
    assert package.version=="5.2.0"
    license=next(package.locate_file(p) for p in package.files if str(p).endswith("/licenses/LICENSE"))
    (root/'licenses'/'reportlab-fonts.txt').write_bytes(license.read_bytes())
    font=files("ziafont")/'fonts/DejaVuSans.ttf'
    (dest/font.name).write_bytes(font.read_bytes())
    (root/'licenses'/'dejavu-sans.txt').write_text(TTFont(font)['name'].getDebugName(13))
    math=files("ziamath")/'fonts/STIXTwoMath-Regular.ttf'
    (dest/math.name).write_bytes(math.read_bytes())
    name=TTFont(math)['name']
    (root/'licenses'/'stix-two-math.txt').write_text(name.getDebugName(0)+'\n\n'+name.getDebugName(13)+'\n')
    build_pdf_styles()
    tables=[]
    for name in ("Helvetica","Helvetica-Bold","Helvetica-Oblique","Helvetica-BoldOblique","Courier","Courier-Bold","Courier-Oblique","Courier-BoldOblique","STSong-Light","HeiseiMin-W3","HYSMyeongJo-Medium","DocVortex-DejaVuSans"):
        font=metrics.getFont(name)
        ascent,descent=metrics.getAscentDescent(name)
        row=dict(name=name,ascent=ascent,descent=descent)
        if name in cid.CIDFontInfo:
            info=cid.CIDFontInfo[name]
            row.update(widths=font.unicodeWidths,descendant=info['DescendantFonts'][0],encoding=font.encodingName)
        elif hasattr(font,'widths'):
            row.update(win=font.widths)
        tables.append(row)
    out=dict(fonts=tables,cannot_start=ALL_CANNOT_START)
    (dest/'metrics.json').write_text(json.dumps(out,sort_keys=True,ensure_ascii=False,indent=1)+'\n')


if __name__=='__main__':
    generate()
