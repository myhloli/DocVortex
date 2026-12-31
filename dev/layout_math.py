"""从新增 PDF 调用重采矢量几何以及最终单元格列宽，用于定点核对上下标和分数的边界。"""
from pathlib import Path
import json
from loguru import logger
from reportlab.platypus import Table
from ziamath.tex import tex2mml
from docvortex.render._internal.pdf.formula import FormulaRenderer,mathml_source,checked_mathml
from docvortex.render import render_pdf,PdfLayout
from docvortex.schema import MiddleJson

OUT=Path(__file__).resolve().parents[1]/'output/exports/layout-cases'


def main():
    """直接由已捕获的原版公开入参提取公式度量，不向 Rust 提供布局值。"""
    logger.remove()
    rows={}
    cells=[]
    formula=FormulaRenderer.render
    draw=Table.draw
    def vector(self,latex,**kwargs):
        """按输入和字号去重，分开记录原始 MathML 和最终矢量外接框。"""
        result=formula(self,latex,**kwargs)
        xml=checked_mathml(tex2mml(mathml_source(latex),inline=kwargs['inline']))
        row=dict(latex=latex,**kwargs,xml=xml,**{k:getattr(result,k)for k in ('width','height','ascent','descent','axis_height','multiline')})
        rows[(latex,kwargs['inline'],kwargs['font_size'])]=row
        return result
    def table(self):
        """记录实际出现在最终画布的单元格宽度与行内图片的尺寸，不改变绘制对象。"""
        cells.append((i,self._colWidths,self._rowHeights))
        return draw(self)
    FormulaRenderer.render=vector
    Table.draw=table
    for i,row in enumerate(json.loads((OUT/'cases.json').read_bytes())):
        if 'drawing_failure' in row['suite']:continue
        params=row['params']
        render_pdf(MiddleJson.from_dict(params['middle_json']),layout=PdfLayout(params['layout']),document_title=params.get('document_title'))
    (OUT/'math.json').write_text(json.dumps(list(rows.values()),ensure_ascii=False,indent=1))
    (OUT/'tables.json').write_text(json.dumps(cells,indent=1))
    print(len(cells),'tables',len(rows),'distinct formula metrics')


if __name__=='__main__':
    main()
